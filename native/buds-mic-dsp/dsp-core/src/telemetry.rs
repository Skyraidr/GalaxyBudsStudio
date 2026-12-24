//! Zero-allocation 30 Hz telemetry meter & dual pre/post FFT spectrum analyzer.
//!
//! Computes:
//! - 32 log-spaced pre-DSP and post-DSP spectrum bins in dBFS (`[-96.0, 0.0]`)
//! - 1.5 s peak-hold input & output dBFS
//! - VAD-gated noise reduction (NR-dB)

use core::f32::consts::PI;
use std::sync::Arc;
use rustfft::{num_complex::Complex, Fft, FftPlanner};

pub const SPECTRUM_BINS: usize = 32;
const FFT_SIZE: usize = 512;

/// Snapshot polled by UI clients at ~30 Hz (zero heap allocations).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DspTelemetry {
    pub input_peak_dbfs: f32,
    pub output_peak_dbfs: f32,
    pub noise_reduction_db: f32,
    pub vad_probability: f32,
    pub input_sample_rate_hz: u32,
    pub output_sample_rate_hz: u32,
    pub latency_samples: u32,
    pub active_tier: u32,
    pub gtcrn_model_loaded: bool,
    pub pre_fft_db: [f32; SPECTRUM_BINS],
    pub post_fft_db: [f32; SPECTRUM_BINS],
}

impl Default for DspTelemetry {
    fn default() -> Self {
        Self {
            input_peak_dbfs: -96.0,
            output_peak_dbfs: -96.0,
            noise_reduction_db: 0.0,
            vad_probability: 0.0,
            input_sample_rate_hz: 48_000,
            output_sample_rate_hz: 48_000,
            latency_samples: 0,
            active_tier: 0,
            gtcrn_model_loaded: false,
            pre_fft_db: [-96.0; SPECTRUM_BINS],
            post_fft_db: [-96.0; SPECTRUM_BINS],
        }
    }
}

pub struct TelemetryAnalyzer {
    sample_rate: f32,
    fft: Arc<dyn Fft<f32>>,
    window: [f32; FFT_SIZE],
    fft_buf: [Complex<f32>; FFT_SIZE],
    fft_scratch: Vec<Complex<f32>>,
    pre_ring: [f32; FFT_SIZE],
    post_ring: [f32; FFT_SIZE],
    ring_pos: usize,
    samples_since_fft: usize,
    fft_interval: usize,
    /// Pre-computed `(start_bin, end_bin)` for 32 log-spaced bands in `1..FFT_SIZE/2`.
    band_edges: [(usize, usize); SPECTRUM_BINS],

    // 1.5 s peak-hold trackers
    peak_hold_samples: usize,
    in_peak_lin: f32,
    in_peak_hold_countdown: usize,
    out_peak_lin: f32,
    out_peak_hold_countdown: usize,
    peak_decay_coeff: f32,

    // VAD-gated NR-dB accumulators
    nr_db_smoothed: f32,
    pre_energy_acc: f32,
    post_energy_acc: f32,
    energy_count: usize,

    snapshot: DspTelemetry,
}

impl TelemetryAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let fs = (sample_rate.max(8_000)) as f32;
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let scratch_len = fft.get_inplace_scratch_len();

        let mut window = [0.0_f32; FFT_SIZE];
        for i in 0..FFT_SIZE {
            window[i] = 0.5 * (1.0 - (2.0 * PI * i as f32 / FFT_SIZE as f32).cos());
        }

        // Map 32 log-spaced frequency bands from ~80 Hz up to Nyquist.
        let nyquist = fs * 0.5;
        let f_min = 80.0_f32.min(nyquist * 0.1);
        let f_max = nyquist.max(f_min * 2.0);
        let ratio = (f_max / f_min).powf(1.0 / SPECTRUM_BINS as f32);
        let half_bins = FFT_SIZE / 2;
        let mut band_edges = [(1usize, 2usize); SPECTRUM_BINS];
        for i in 0..SPECTRUM_BINS {
            let f0 = f_min * ratio.powi(i as i32);
            let f1 = f_min * ratio.powi((i + 1) as i32);
            let b0 = ((f0 / fs) * FFT_SIZE as f32).floor().clamp(1.0, (half_bins - 1) as f32) as usize;
            let b1 = ((f1 / fs) * FFT_SIZE as f32).ceil().clamp((b0 + 1) as f32, half_bins as f32) as usize;
            band_edges[i] = (b0, b1);
        }

        // ~30 Hz update cadence (`fs / 30` samples).
        let fft_interval = ((fs / 30.0).round() as usize).max(256);
        let peak_hold_samples = (1.5 * fs) as usize;
        // 300 ms release decay after the 1.5 s hold expires.
        let peak_decay_coeff = (-1.0 / (0.300 * fs)).exp();

        let mut snapshot = DspTelemetry::default();
        snapshot.output_sample_rate_hz = sample_rate;

        Self {
            sample_rate: fs,
            fft,
            window,
            fft_buf: [Complex::new(0.0, 0.0); FFT_SIZE],
            fft_scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            pre_ring: [0.0; FFT_SIZE],
            post_ring: [0.0; FFT_SIZE],
            ring_pos: 0,
            samples_since_fft: 0,
            fft_interval,
            band_edges,
            peak_hold_samples,
            in_peak_lin: 0.0,
            in_peak_hold_countdown: 0,
            out_peak_lin: 0.0,
            out_peak_hold_countdown: 0,
            peak_decay_coeff,
            nr_db_smoothed: 0.0,
            pre_energy_acc: 0.0,
            post_energy_acc: 0.0,
            energy_count: 0,
            snapshot,
        }
    }

    pub fn reset(&mut self) {
        self.pre_ring.fill(0.0);
        self.post_ring.fill(0.0);
        self.ring_pos = 0;
        self.samples_since_fft = 0;
        self.in_peak_lin = 0.0;
        self.in_peak_hold_countdown = 0;
        self.out_peak_lin = 0.0;
        self.out_peak_hold_countdown = 0;
        self.nr_db_smoothed = 0.0;
        self.pre_energy_acc = 0.0;
        self.post_energy_acc = 0.0;
        self.energy_count = 0;
        self.snapshot.input_peak_dbfs = -96.0;
        self.snapshot.output_peak_dbfs = -96.0;
        self.snapshot.noise_reduction_db = 0.0;
        self.snapshot.vad_probability = 0.0;
        self.snapshot.pre_fft_db.fill(-96.0);
        self.snapshot.post_fft_db.fill(-96.0);
    }

    pub fn set_metadata(
        &mut self,
        input_sr: u32,
        output_sr: u32,
        latency_samples: u32,
        active_tier: u32,
        gtcrn_model_loaded: bool,
    ) {
        self.snapshot.input_sample_rate_hz = input_sr;
        self.snapshot.output_sample_rate_hz = output_sr;
        self.snapshot.latency_samples = latency_samples;
        self.snapshot.active_tier = active_tier;
        self.snapshot.gtcrn_model_loaded = gtcrn_model_loaded;
    }

    /// Feeds one time-aligned `(pre, post)` sample pair into the analyzer (zero allocations).
    #[inline]
    pub fn push_sample(&mut self, pre: f32, post: f32, vad_prob: f32) {
        self.pre_ring[self.ring_pos] = pre;
        self.post_ring[self.ring_pos] = post;
        self.ring_pos = (self.ring_pos + 1) & (FFT_SIZE - 1);

        // 1.5 s peak-hold input
        let abs_in = pre.abs();
        if abs_in >= self.in_peak_lin {
            self.in_peak_lin = abs_in;
            self.in_peak_hold_countdown = self.peak_hold_samples;
        } else if self.in_peak_hold_countdown > 0 {
            self.in_peak_hold_countdown -= 1;
        } else {
            self.in_peak_lin *= self.peak_decay_coeff;
        }

        // 1.5 s peak-hold output
        let abs_out = post.abs();
        if abs_out >= self.out_peak_lin {
            self.out_peak_lin = abs_out;
            self.out_peak_hold_countdown = self.peak_hold_samples;
        } else if self.out_peak_hold_countdown > 0 {
            self.out_peak_hold_countdown -= 1;
        } else {
            self.out_peak_lin *= self.peak_decay_coeff;
        }

        self.pre_energy_acc += pre * pre;
        self.post_energy_acc += post * post;
        self.energy_count += 1;

        self.samples_since_fft += 1;
        if self.samples_since_fft >= self.fft_interval {
            self.samples_since_fft = 0;
            self.update_snapshot(vad_prob);
        }
    }

    fn update_snapshot(&mut self, vad_prob: f32) {
        self.snapshot.input_peak_dbfs = lin_to_dbfs(self.in_peak_lin);
        self.snapshot.output_peak_dbfs = lin_to_dbfs(self.out_peak_lin);
        self.snapshot.vad_probability = vad_prob;

        if self.energy_count > 0 {
            let pre_rms_sq = self.pre_energy_acc / self.energy_count as f32;
            let post_rms_sq = self.post_energy_acc / self.energy_count as f32;
            // Measure noise reduction dB weighted toward non-speech/mixed frames to avoid
            // inflating NR-dB on pure silence.
            let instant_nr = if pre_rms_sq > 1e-10 && vad_prob < 0.85 {
                (10.0 * ((pre_rms_sq + 1e-12) / (post_rms_sq + 1e-12)).log10()).clamp(0.0, 60.0)
            } else if pre_rms_sq > 1e-10 {
                (10.0 * ((pre_rms_sq + 1e-12) / (post_rms_sq + 1e-12)).log10()).clamp(0.0, 60.0) * 0.25
            } else {
                0.0
            };
            self.nr_db_smoothed = 0.75 * self.nr_db_smoothed + 0.25 * instant_nr;
            self.snapshot.noise_reduction_db = self.nr_db_smoothed;
            self.pre_energy_acc = 0.0;
            self.post_energy_acc = 0.0;
            self.energy_count = 0;
        }

        // Compute pre and post 32-band spectra into pre-allocated buffers.
        let mut pre_bins = [-96.0_f32; SPECTRUM_BINS];
        let mut post_bins = [-96.0_f32; SPECTRUM_BINS];
        self.compute_spectrum(&self.pre_ring.clone(), &mut pre_bins);
        self.compute_spectrum(&self.post_ring.clone(), &mut post_bins);
        self.snapshot.pre_fft_db = pre_bins;
        self.snapshot.post_fft_db = post_bins;
    }

    fn compute_spectrum(&mut self, ring: &[f32; FFT_SIZE], out_db: &mut [f32; SPECTRUM_BINS]) {
        for i in 0..FFT_SIZE {
            let sample = ring[(self.ring_pos + i) & (FFT_SIZE - 1)];
            self.fft_buf[i] = Complex::new(sample * self.window[i], 0.0);
        }
        self.fft.process_with_scratch(&mut self.fft_buf, &mut self.fft_scratch);

        // Hann coherent gain compensation (`2 / (FFT_SIZE * 0.5) = 4 / FFT_SIZE`).
        let norm = 4.0 / (FFT_SIZE as f32);
        let norm_sq = norm * norm;
        for (band_idx, &(b0, b1)) in self.band_edges.iter().enumerate() {
            let mut max_pwr = 0.0_f32;
            for k in b0..b1 {
                let c = self.fft_buf[k];
                let pwr = (c.re * c.re + c.im * c.im) * norm_sq;
                if pwr > max_pwr {
                    max_pwr = pwr;
                }
            }
            out_db[band_idx] = if max_pwr > 1e-10 {
                (10.0 * max_pwr.log10()).clamp(-96.0, 0.0)
            } else {
                -96.0
            };
        }
    }

    #[inline]
    pub fn snapshot(&self) -> DspTelemetry {
        let mut s = self.snapshot;
        // Always reflect latest instantaneous peaks even before first 33ms FFT window completes.
        s.input_peak_dbfs = lin_to_dbfs(self.in_peak_lin);
        s.output_peak_dbfs = lin_to_dbfs(self.out_peak_lin);
        s
    }

    #[inline]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
}

#[inline]
fn lin_to_dbfs(lin: f32) -> f32 {
    if lin <= 1e-5 {
        -96.0
    } else {
        (20.0 * lin.log10()).clamp(-96.0, 0.0)
    }
}
