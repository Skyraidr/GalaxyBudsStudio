//! Exact 0–100% Suppression Strength Slider mathematics per `PLAN.md` §3.4.
//!
//! - `atten_lim_db(s) = 60.0 * s^1.5`
//! - `g_min(s) = 10^(-atten_lim_db(s) / 20.0)`
//! - 1-pole exponential smoothing on `g_min` (`tau ≈ 10 ms`) to prevent zipper noise
//! - Spectral gain clamping & temporal decay:
//!   `G_clamped(k, t) = max(G_raw(k, t), g_min)`
//!   `G_smooth(k, t) = max(G_clamped(k, t), 0.6 * G_smooth(k, t-1))`
//! - Progressive post-filter engagement:
//!   `beta(s) = 0.0` for `s < 0.6`, `0.02 * (s - 0.6) / 0.4` for `s >= 0.6`
//! - Subtle comfort noise floor (~20 dB below estimated room noise, capped at `-80 dBFS`)
//! - Sample-exact phase-aligned wet/dry mix & Monitor Residual Mode.

/// Computes perceptual attenuation limit in dB: `atten_lim_db(s) = 60.0 * s^1.5`.
#[inline]
pub fn atten_lim_db(strength: f32) -> f32 {
    let s = strength.clamp(0.0, 1.0);
    60.0 * s.powf(1.5)
}

/// Computes linear gain floor: `g_min(s) = 10^(-atten_lim_db(s) / 20.0)`.
#[inline]
pub fn gain_floor(strength: f32) -> f32 {
    10.0_f32.powf(-atten_lim_db(strength) / 20.0)
}

/// Computes progressive post-filter factor `beta(s)`:
/// `0.0` for `s < 0.6`; `0.02 * (s - 0.6) / 0.4` for `s >= 0.6`.
#[inline]
pub fn post_filter_beta(strength: f32) -> f32 {
    let s = strength.clamp(0.0, 1.0);
    if s < 0.6 {
        0.0
    } else {
        0.02 * (s - 0.6) / 0.4
    }
}

/// 1-pole exponential parameter smoother (`tau ≈ 10 ms`) for zipper-free slider sweeps.
#[derive(Debug, Clone, Copy)]
pub struct GainFloorSmoother {
    current: f32,
    target: f32,
    alpha: f32,
}

impl GainFloorSmoother {
    pub fn new(sample_rate: f32, initial_strength: f32) -> Self {
        let tau_s = 0.010_f32;
        let alpha = 1.0 - (-1.0 / (tau_s * sample_rate.max(1_000.0))).exp();
        let initial = gain_floor(initial_strength);
        Self {
            current: initial,
            target: initial,
            alpha,
        }
    }

    #[inline]
    pub fn set_strength(&mut self, strength: f32) {
        self.target = gain_floor(strength);
    }

    /// Snaps immediately (used only during reset/initialization).
    #[inline]
    pub fn snap_to_strength(&mut self, strength: f32) {
        let g = gain_floor(strength);
        self.current = g;
        self.target = g;
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        self.current += self.alpha * (self.target - self.current);
        self.current
    }
}

/// Per-bin spectral gain clamping, `0.6` temporal decay, and progressive post-filter
/// (`beta(s)`) used on STFT-domain neural enhancers (e.g. GTCRN).
#[derive(Debug, Clone)]
pub struct SpectralGainShaper {
    g_smooth: Vec<f32>,
}

impl SpectralGainShaper {
    pub fn new(num_bins: usize) -> Self {
        Self {
            g_smooth: vec![1.0_f32; num_bins],
        }
    }

    pub fn reset(&mut self) {
        self.g_smooth.fill(1.0);
    }

    /// Applies `G_clamped`, `G_smooth`, and progressive post-filter `beta(s)` in-place
    /// between noisy complex spectrum `mix` (`[re, im]` pairs) and enhanced spectrum `enh`.
    /// Zero heap allocations.
    pub fn shape_complex_spectrum(
        &mut self,
        mix_ri: &[f32],
        enh_ri: &mut [f32],
        g_min: f32,
        beta: f32,
    ) {
        let num_bins = self.g_smooth.len().min(mix_ri.len() / 2).min(enh_ri.len() / 2);
        const EPS: f32 = 1e-10;
        for k in 0..num_bins {
            let mx_r = mix_ri[2 * k];
            let mx_i = mix_ri[2 * k + 1];
            let en_r = enh_ri[2 * k];
            let en_i = enh_ri[2 * k + 1];

            let mix_mag = (mx_r * mx_r + mx_i * mx_i).sqrt();
            let enh_mag = (en_r * en_r + en_i * en_i).sqrt();
            let g_raw = if mix_mag > EPS {
                (enh_mag / mix_mag).clamp(0.0, 1.0)
            } else {
                1.0
            };

            let g_clamped = g_raw.max(g_min);
            let mut g_s = g_clamped.max(0.6 * self.g_smooth[k]);
            self.g_smooth[k] = g_s;

            // Progressive post-filter (gentle suppression emphasis on low-SNR bins when s >= 0.6).
            if beta > 0.0 && g_s < 0.999 {
                let pf = ((1.0 + beta) * g_s / (1.0 + beta * g_s * g_s)).clamp(g_min, 1.0);
                // Slightly sharpen attenuation below 0.5 while preserving high-SNR speech bins.
                let weight = (1.0 - g_s).clamp(0.0, 1.0);
                g_s = (g_s * (1.0 - weight * beta * 5.0)).clamp(g_min, pf);
            }

            if enh_mag > EPS {
                let scale = (g_s * mix_mag) / enh_mag;
                enh_ri[2 * k] = en_r * scale;
                enh_ri[2 * k + 1] = en_i * scale;
            } else {
                enh_ri[2 * k] = mx_r * g_s;
                enh_ri[2 * k + 1] = mx_i * g_s;
            }
        }
    }
}

/// Subtle comfort noise floor (~20 dB below estimated room noise, capped at `-80 dBFS`).
/// Uses a deterministic, zero-allocation xorshift32 PRNG.
#[derive(Debug, Clone, Copy)]
pub struct ComfortNoiseFloor {
    rng_state: u32,
    noise_rms_est: f32,
}

impl Default for ComfortNoiseFloor {
    fn default() -> Self {
        Self::new()
    }
}

impl ComfortNoiseFloor {
    /// `-80 dBFS` linear RMS cap (`10^(-80/20) = 1e-4`).
    pub const MAX_COMFORT_RMS: f32 = 1e-4;

    pub const fn new() -> Self {
        Self {
            rng_state: 0x6D2B_79F5,
            noise_rms_est: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.noise_rms_est = 0.0;
    }

    /// Updates room noise floor estimate on low-VAD frames.
    #[inline]
    pub fn update_noise_estimate(&mut self, frame_rms: f32, vad_prob: f32) {
        if vad_prob < 0.25 {
            if self.noise_rms_est == 0.0 {
                self.noise_rms_est = frame_rms;
            } else {
                self.noise_rms_est = 0.95 * self.noise_rms_est + 0.05 * frame_rms;
            }
        }
    }

    /// Generates one subtle comfort-noise sample (~20 dB below room noise, capped at `-80 dBFS`).
    /// Scaled by `strength` so at `s = 0.0` (dry bypass) zero comfort noise is added.
    #[inline]
    pub fn next_sample(&mut self, strength: f32) -> f32 {
        let s = strength.clamp(0.0, 1.0);
        if s <= 1e-4 || self.noise_rms_est <= 1e-7 {
            return 0.0;
        }
        // -20 dB relative to room noise = 0.1 * noise_rms_est, capped at -80 dBFS.
        let target_rms = (self.noise_rms_est * 0.1).min(Self::MAX_COMFORT_RMS) * s;
        // Xorshift32 -> uniform [-1, 1] has RMS 1/sqrt(3), multiply by sqrt(3) for target RMS.
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        let u = (x as f32) * (2.0 / u32::MAX as f32) - 1.0;
        u * (target_rms * 1.732_050_8)
    }
}

/// Fixed-capacity ring-buffer FIFO delay line for exact integer sample dry alignment.
/// Zero heap allocations after `new()`.
#[derive(Debug, Clone)]
pub struct DelayLine {
    buf: Vec<f32>,
    write_pos: usize,
    delay_samples: usize,
}

impl DelayLine {
    pub fn new(delay_samples: usize) -> Self {
        let cap = delay_samples.max(1);
        Self {
            buf: vec![0.0_f32; cap],
            write_pos: 0,
            delay_samples,
        }
    }

    #[inline]
    pub fn delay_samples(&self) -> usize {
        self.delay_samples
    }

    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write_pos = 0;
    }

    /// Pushes `x[n]` and returns `x[n - delay_samples]`.
    #[inline]
    pub fn push_pop(&mut self, x: f32) -> f32 {
        if self.delay_samples == 0 {
            return x;
        }
        let out = self.buf[self.write_pos];
        self.buf[self.write_pos] = x;
        self.write_pos += 1;
        if self.write_pos >= self.delay_samples {
            self.write_pos = 0;
        }
        out
    }
}
