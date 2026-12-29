//! Post-enhancement dynamics: Hysteresis RMS/VAD Noise Gate,
//! 0 ms Broadcast Vocal Compressor + Gentle Split-Band De-Esser, and
//! Makeup Gain + `-1 dBFS` Safety Limiter (instant attack, 100 ms release).
//!
//! Strictly zero heap allocations and zero locks in `process_sample`.

/// Configuration for the hysteresis RMS/VAD noise gate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoiseGateParams {
    pub enabled: bool,
    /// Level (dBFS) above which the gate opens (e.g., -42.0 dBFS).
    pub open_threshold_db: f32,
    /// Level (dBFS) below which the gate closes (e.g., -48.0 dBFS, clamped <= open).
    pub close_threshold_db: f32,
    /// Hold time (ms) before release begins after signal drops below close threshold.
    pub hold_ms: f32,
    /// Release time (ms) to fade down to floor.
    pub release_ms: f32,
    /// Maximum gate attenuation in dB (e.g., -30.0 dB or -60.0 dB).
    pub floor_db: f32,
}

impl Default for NoiseGateParams {
    fn default() -> Self {
        Self {
            enabled: false,
            open_threshold_db: -42.0,
            close_threshold_db: -48.0,
            hold_ms: 80.0,
            release_ms: 120.0,
            floor_db: -40.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HysteresisNoiseGate {
    sample_rate: f32,
    params: NoiseGateParams,
    rms_sq: f32,
    rms_alpha: f32,
    is_open: bool,
    hold_counter: usize,
    gain: f32,
}

impl HysteresisNoiseGate {
    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(1_000.0);
        // 10 ms RMS detector time constant.
        let rms_alpha = 1.0 - (-1.0 / (0.010 * fs)).exp();
        Self {
            sample_rate: fs,
            params: NoiseGateParams::default(),
            rms_sq: 0.0,
            rms_alpha,
            is_open: false,
            hold_counter: 0,
            gain: 1.0,
        }
    }

    pub fn set_params(&mut self, mut params: NoiseGateParams) {
        if params.close_threshold_db > params.open_threshold_db {
            params.close_threshold_db = params.open_threshold_db;
        }
        params.hold_ms = params.hold_ms.clamp(0.0, 1000.0);
        params.release_ms = params.release_ms.clamp(5.0, 2000.0);
        params.floor_db = params.floor_db.clamp(-80.0, 0.0);
        self.params = params;
    }

    pub fn reset(&mut self) {
        self.rms_sq = 0.0;
        self.is_open = false;
        self.hold_counter = 0;
        self.gain = 1.0;
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32, vad_prob: f32) -> f32 {
        self.rms_sq += self.rms_alpha * (x * x - self.rms_sq);
        if !self.params.enabled {
            self.gain = 1.0;
            return x;
        }

        let rms_db = 10.0 * (self.rms_sq + 1e-12).log10();
        let speech_detected = vad_prob >= 0.55;

        if rms_db >= self.params.open_threshold_db || (speech_detected && rms_db >= self.params.close_threshold_db) {
            self.is_open = true;
            self.hold_counter = ((self.params.hold_ms * 0.001) * self.sample_rate) as usize;
        } else if rms_db < self.params.close_threshold_db && !speech_detected {
            if self.hold_counter > 0 {
                self.hold_counter -= 1;
            } else {
                self.is_open = false;
            }
        }

        let floor_lin = 10.0_f32.powf(self.params.floor_db / 20.0);
        let target_gain = if self.is_open { 1.0 } else { floor_lin };
        // 3 ms attack, configurable release.
        let tau_s = if target_gain > self.gain {
            0.003
        } else {
            (self.params.release_ms * 0.001).max(0.005)
        };
        let coeff = 1.0 - (-1.0 / (tau_s * self.sample_rate)).exp();
        self.gain += coeff * (target_gain - self.gain);
        x * self.gain
    }
}

/// Makeup Gain & `-1 dBFS` Safety Limiter (instant attack, 100 ms release).
#[derive(Debug, Clone)]
pub struct SafetyLimiter {
    /// Linear ceiling corresponding to `-1.0 dBFS` (`10^(-1/20) ≈ 0.8912509`).
    ceiling: f32,
    release_coeff: f32,
    makeup_gain_lin: f32,
    gain_reduction: f32,
    clipped_samples: u64,
}

impl SafetyLimiter {
    pub const CEILING_DBFS: f32 = -1.0;
    pub const CEILING_LINEAR: f32 = 0.891_250_9;

    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(1_000.0);
        // 100 ms exponential release per PLAN.md §3.5.
        let release_coeff = (-1.0 / (0.100 * fs)).exp();
        Self {
            ceiling: Self::CEILING_LINEAR,
            release_coeff,
            makeup_gain_lin: 1.0,
            gain_reduction: 1.0,
            clipped_samples: 0,
        }
    }

    pub fn set_makeup_gain_db(&mut self, gain_db: f32) {
        let clamped = gain_db.clamp(-12.0, 24.0);
        self.makeup_gain_lin = 10.0_f32.powf(clamped / 20.0);
    }

    pub fn reset(&mut self) {
        self.gain_reduction = 1.0;
        self.clipped_samples = 0;
    }

    pub fn clipped_samples(&self) -> u64 {
        self.clipped_samples
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let boosted = x * self.makeup_gain_lin;
        let abs_val = boosted.abs();

        // Instant attack when exceeding -1 dBFS ceiling, 100 ms exponential release otherwise.
        let required_gain = if abs_val > self.ceiling {
            self.clipped_samples = self.clipped_samples.wrapping_add(1);
            self.ceiling / abs_val
        } else {
            1.0
        };

        if required_gain < self.gain_reduction {
            self.gain_reduction = required_gain;
        } else {
            self.gain_reduction =
                1.0 - self.release_coeff * (1.0 - self.gain_reduction);
        }

        (boosted * self.gain_reduction).clamp(-self.ceiling, self.ceiling)
    }
}

/// 0 ms Broadcast Vocal Processor:
/// 1. Gentle Split-Band De-Esser (~6.5 kHz 1st-order HPF sidechain; tames harsh sibilance up to -4.5 dB
///    without dulling vocal warmth or adding latency).
/// 2. Soft-Knee Broadcast Vocal Compressor (`threshold = -22 dBFS`, `ratio = 2.8:1`, `knee = 6 dB`,
///    `attack = 6 ms`, `release = 85 ms`, auto-makeup `+2.5 dB`).
///
/// Strictly zero heap allocations, zero locks, and exact 0-sample algorithmic delay.
#[derive(Debug, Clone)]
pub struct BroadcastVocalProcessor {
    sample_rate: f32,
    enabled: bool,

    // Stage A: Split-band gentle de-esser (~6.5 kHz)
    deess_active: bool,
    hpf_alpha: f32,
    hpf_prev_x: f32,
    hpf_prev_y: f32,
    sib_env: f32,
    sib_attack: f32,
    sib_release: f32,
    body_env: f32,
    body_alpha: f32,

    // Stage B: Soft-knee broadcast vocal compressor
    comp_env: f32,
    comp_attack: f32,
    comp_release: f32,
    makeup_lin: f32,
}

impl BroadcastVocalProcessor {
    const COMP_THRESHOLD_DB: f32 = -22.0;
    const COMP_RATIO: f32 = 2.8;
    const COMP_KNEE_DB: f32 = 6.0;
    const COMP_MAKEUP_DB: f32 = 2.5;

    const DEESS_THRESHOLD_DB: f32 = -26.0;
    const DEESS_RATIO: f32 = 2.5;
    const DEESS_MAX_REDUCTION_DB: f32 = 4.5;

    pub fn new(sample_rate: f32) -> Self {
        let fs = sample_rate.max(1_000.0);
        // Only activate 6.5 kHz sibilance detector when sample rate supports sibilant band (>= 16 kHz).
        let deess_active = fs >= 15_000.0;
        let fc = 6_500.0_f32.min(0.38 * fs);
        let rc = 1.0 / (2.0 * core::f32::consts::PI * fc);
        let dt = 1.0 / fs;
        let hpf_alpha = rc / (rc + dt);

        let sib_attack = 1.0 - (-1.0 / (0.002 * fs)).exp();
        let sib_release = 1.0 - (-1.0 / (0.035 * fs)).exp();
        let body_alpha = 1.0 - (-1.0 / (0.012 * fs)).exp();

        let comp_attack = 1.0 - (-1.0 / (0.006 * fs)).exp();
        let comp_release = 1.0 - (-1.0 / (0.085 * fs)).exp();
        let makeup_lin = 10.0_f32.powf(Self::COMP_MAKEUP_DB / 20.0);

        Self {
            sample_rate: fs,
            enabled: false,
            deess_active,
            hpf_alpha,
            hpf_prev_x: 0.0,
            hpf_prev_y: 0.0,
            sib_env: 0.0,
            sib_attack,
            sib_release,
            body_env: 0.0,
            body_alpha,
            comp_env: 0.0,
            comp_attack,
            comp_release,
            makeup_lin,
        }
    }

    #[inline]
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            if !enabled {
                self.reset();
            }
        }
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[inline]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn reset(&mut self) {
        self.hpf_prev_x = 0.0;
        self.hpf_prev_y = 0.0;
        self.sib_env = 0.0;
        self.body_env = 0.0;
        self.comp_env = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        if !self.enabled {
            return x;
        }

        // Stage A: 0 ms Soft-Knee Broadcast Vocal Compressor (runs BEFORE de-esser so compression
        // doesn't undo sibilance reduction and so lifted sibilants are tamed cleanly).
        let abs_in = x.abs();
        let comp_coeff = if abs_in > self.comp_env {
            self.comp_attack
        } else {
            self.comp_release
        };
        self.comp_env += comp_coeff * (abs_in - self.comp_env);

        let level_db = 20.0 * (self.comp_env + 1e-7).log10();
        let half_knee = Self::COMP_KNEE_DB * 0.5;
        let diff = level_db - Self::COMP_THRESHOLD_DB;
        let inv_ratio_delta = 1.0 - 1.0 / Self::COMP_RATIO;

        let comp_gr_db = if diff <= -half_knee {
            0.0
        } else if diff < half_knee {
            let knee_pos = diff + half_knee;
            inv_ratio_delta * (knee_pos * knee_pos) / (2.0 * Self::COMP_KNEE_DB)
        } else {
            diff * inv_ratio_delta
        };

        let comp_gain = if comp_gr_db > 0.0 {
            10.0_f32.powf(-comp_gr_db / 20.0)
        } else {
            1.0
        };

        let compressed = x * comp_gain * self.makeup_lin;

        // Stage B: Gentle Split-Band De-Esser (~6.5 kHz)
        // Exact complementary split: `low + high == compressed` when gain == 1.0 (zero coloration).
        if self.deess_active {
            let high = self.hpf_alpha * (self.hpf_prev_y + compressed - self.hpf_prev_x);
            self.hpf_prev_x = compressed;
            self.hpf_prev_y = high;
            let low = compressed - high;

            let abs_high = high.abs();
            let sib_coeff = if abs_high > self.sib_env {
                self.sib_attack
            } else {
                self.sib_release
            };
            self.sib_env += sib_coeff * (abs_high - self.sib_env);

            let abs_low = low.abs();
            self.body_env += self.body_alpha * (abs_low - self.body_env);

            let sib_db = 20.0 * (self.sib_env + 1e-7).log10();
            let over_db = sib_db - Self::DEESS_THRESHOLD_DB;

            // Engage selectively when sibilance is hot relative to vocal body (avoids dulling warm speech)
            let is_sibilant_dominant = self.sib_env > self.body_env * 0.35;
            let reduction_db = if over_db > 0.0 && is_sibilant_dominant {
                (over_db * (1.0 - 1.0 / Self::DEESS_RATIO)).min(Self::DEESS_MAX_REDUCTION_DB)
            } else {
                0.0
            };

            let deess_gain = if reduction_db > 0.0 {
                10.0_f32.powf(-reduction_db / 20.0)
            } else {
                1.0
            };
            low + high * deess_gain
        } else {
            compressed
        }
    }
}
