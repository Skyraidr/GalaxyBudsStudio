//! Direct Form I 2nd-order biquad filters for the 120 Hz Butterworth HPF and
//! 5-band parametric microphone EQ.
//!
//! Strictly zero heap allocations and zero locks in `process_sample`.

use core::f32::consts::PI;

/// 2nd-order Direct Form I biquad filter.
#[derive(Debug, Clone, Copy)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        Self::identity()
    }
}

impl Biquad {
    pub const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }

    /// 2nd-order Butterworth high-pass filter (`Q = 1 / sqrt(2) ≈ 0.7071`).
    pub fn butterworth_hpf(sample_rate: f32, cutoff_hz: f32) -> Self {
        let mut bq = Self::identity();
        bq.set_butterworth_hpf(sample_rate, cutoff_hz);
        bq
    }

    pub fn set_butterworth_hpf(&mut self, sample_rate: f32, cutoff_hz: f32) {
        let fs = sample_rate.max(1_000.0);
        let fc = cutoff_hz.clamp(10.0, fs * 0.45);
        let q = core::f32::consts::FRAC_1_SQRT_2; // 0.70710678
        let w0 = 2.0 * PI * fc / fs;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_peaking_eq(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 1e-4 {
            self.set_identity_coeffs();
            return;
        }
        let fs = sample_rate.max(1_000.0);
        let fc = freq_hz.clamp(20.0, fs * 0.45);
        let q = q.clamp(0.2, 12.0);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / fs;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_low_shelf(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 1e-4 {
            self.set_identity_coeffs();
            return;
        }
        let fs = sample_rate.max(1_000.0);
        let fc = freq_hz.clamp(20.0, fs * 0.45);
        let q = q.clamp(0.2, 12.0);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / fs;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_high_shelf(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 1e-4 {
            self.set_identity_coeffs();
            return;
        }
        let fs = sample_rate.max(1_000.0);
        let fc = freq_hz.clamp(20.0, fs * 0.45);
        let q = q.clamp(0.2, 12.0);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / fs;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    #[inline]
    fn set_identity_coeffs(&mut self) {
        self.b0 = 1.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
        self.a1 = 0.0;
        self.a2 = 0.0;
    }

    #[inline]
    fn set_normalized(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv_a0 = 1.0 / a0;
        self.b0 = b0 * inv_a0;
        self.b1 = b1 * inv_a0;
        self.b2 = b2 * inv_a0;
        self.a1 = a1 * inv_a0;
        self.a2 = a2 * inv_a0;
    }

    /// Direct Form I difference equation (zero heap allocations).
    #[inline]
    pub fn process_sample(&mut self, x0: f32) -> f32 {
        let y0 = self.b0 * x0 + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x0;
        self.y2 = self.y1;
        // Flush denormals to zero to avoid x86/ARM subnormal stalls.
        self.y1 = if y0.abs() < 1e-30 { 0.0 } else { y0 };
        self.y1
    }
}

/// Filter shape for a parametric mic EQ band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum EqBandKind {
    LowShelf = 0,
    Peaking = 1,
    HighShelf = 2,
}

/// Parameters for one band of the 5-band parametric mic EQ.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqBandParams {
    pub freq_hz: f32,
    pub q: f32,
    pub gain_db: f32,
    pub enabled: bool,
}

/// 5-band parametric microphone EQ: Low-Shelf, 3x Peaking, High-Shelf.
#[derive(Debug, Clone)]
pub struct FiveBandMicEq {
    sample_rate: f32,
    bands: [Biquad; 5],
    last_params: [EqBandParams; 5],
    enabled: bool,
}

impl FiveBandMicEq {
    pub const DEFAULT_BANDS: [EqBandParams; 5] = [
        EqBandParams { freq_hz: 100.0, q: 0.707, gain_db: 0.0, enabled: true },
        EqBandParams { freq_hz: 300.0, q: 1.0, gain_db: 0.0, enabled: true },
        EqBandParams { freq_hz: 1000.0, q: 1.0, gain_db: 0.0, enabled: true },
        EqBandParams { freq_hz: 3000.0, q: 1.0, gain_db: 0.0, enabled: true },
        EqBandParams { freq_hz: 8000.0, q: 0.707, gain_db: 0.0, enabled: true },
    ];

    pub fn new(sample_rate: f32) -> Self {
        let mut eq = Self {
            sample_rate,
            bands: [Biquad::identity(); 5],
            last_params: Self::DEFAULT_BANDS,
            enabled: false,
        };
        eq.recompute_all();
        eq
    }

    pub fn reset(&mut self) {
        for b in &mut self.bands {
            b.reset();
        }
    }

    pub fn update(&mut self, enabled: bool, params: &[EqBandParams; 5]) {
        self.enabled = enabled;
        for i in 0..5 {
            if self.last_params[i] != params[i] {
                self.last_params[i] = params[i];
                self.recompute_band(i);
            }
        }
    }

    fn recompute_all(&mut self) {
        for i in 0..5 {
            self.recompute_band(i);
        }
    }

    fn recompute_band(&mut self, idx: usize) {
        let p = self.last_params[idx];
        let gain = if p.enabled {
            p.gain_db.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        match idx {
            0 => self.bands[idx].set_low_shelf(self.sample_rate, p.freq_hz, p.q, gain),
            4 => self.bands[idx].set_high_shelf(self.sample_rate, p.freq_hz, p.q, gain),
            _ => self.bands[idx].set_peaking_eq(self.sample_rate, p.freq_hz, p.q, gain),
        }
    }

    #[inline]
    pub fn process_sample(&mut self, mut x: f32) -> f32 {
        if !self.enabled {
            return x;
        }
        for band in &mut self.bands {
            x = band.process_sample(x);
        }
        x
    }
}
