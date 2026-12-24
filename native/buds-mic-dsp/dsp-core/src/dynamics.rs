//! Post-enhancement dynamics: Hysteresis RMS/VAD Noise Gate and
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
