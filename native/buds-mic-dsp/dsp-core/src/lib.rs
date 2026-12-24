//! Shared real-time microphone DSP core for Galaxy Buds Studio.
//!
//! Signal chain order (`PLAN.md` §3 Plane B — strictly zero heap allocations and zero locks
//! inside `DspPipeline::process()`):
//! 1. 120 Hz 2nd-order Butterworth High-Pass Filter (`Q = 0.7071`, Direct Form I)
//! 2. Polyphase Windowed-Sinc FIR Resampler In (dynamic 8/16/32/48 kHz -> enhancer rate)
//! 3. Tiered Neural Speech Enhancer:
//!    - Tier 1 (`Rnnoise`): Pure-Rust `nnnoiseless` (48 kHz, 10 ms hop, built-in VAD)
//!    - Tier 2 (`Gtcrn`): Streaming GTCRN ONNX via `ort` (16 kHz, 32 ms window / 16 ms hop)
//!    - Tier 3 (`DeepFilterNet3Ll`): Optional desktop slot (graceful fallback until loaded)
//! 4. Exact 0–100% Suppression Strength Slider Math + Sample-Exact Phase-Aligned Wet/Dry Mix
//!    + Monitor Residual Mode (`r[n] = x[n - D_total] - y_final[n]`)
//! 5. Polyphase Resampler Out -> Hysteresis RMS/VAD Noise Gate -> 5-Band Parametric Mic EQ
//!    -> Makeup Gain & `-1 dBFS` Safety Limiter (instant attack, 100 ms release)
//! 6. 30 Hz Telemetry Snapshot (pre/post 32-band FFT, VAD-gated NR-dB, 1.5 s peak-hold dBFS)

#![forbid(unsafe_code)]

pub mod biquad;
pub mod dynamics;
pub mod gtcrn;
pub mod resampler;
pub mod rnnoise;
pub mod slider;
pub mod telemetry;

use std::path::Path;

use biquad::{Biquad, EqBandParams, FiveBandMicEq};
use dynamics::{HysteresisNoiseGate, NoiseGateParams, SafetyLimiter};
use gtcrn::{GtcrnEnhancer, GtcrnLoadError, GTCRN_HOP_SIZE, GTCRN_SAMPLE_RATE};
use resampler::PolyphaseResampler;
use rnnoise::RnnoiseEnhancer;
use slider::{post_filter_beta, ComfortNoiseFloor, DelayLine, GainFloorSmoother};
use telemetry::TelemetryAnalyzer;

pub use biquad::EqBandKind;
pub use telemetry::{DspTelemetry, SPECTRUM_BINS};

/// Neural speech enhancement tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum EnhancerTier {
    /// Tier 1 (Default — Low Latency): Pure-Rust RNNoise (`nnnoiseless`, 48 kHz, 10 ms hop).
    Rnnoise = 0,
    /// Tier 2 (HFP 16 kHz & Mobile Quality): Streaming GTCRN ONNX (16 kHz, 16 ms hop).
    Gtcrn = 1,
    /// Tier 3 (Optional Desktop LE Audio Studio): DeepFilterNet3_ll zero-lookahead (48 kHz).
    DeepFilterNet3Ll = 2,
}

impl EnhancerTier {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Gtcrn,
            2 => Self::DeepFilterNet3Ll,
            _ => Self::Rnnoise,
        }
    }

    pub fn internal_sample_rate(self) -> u32 {
        match self {
            Self::Gtcrn => GTCRN_SAMPLE_RATE,
            Self::Rnnoise | Self::DeepFilterNet3Ll => RnnoiseEnhancer::SAMPLE_RATE,
        }
    }
}

/// Real-time parameter snapshot updated atomically from the control plane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DspParams {
    /// Master bypass (when true, bypasses neural enhancement while preserving exact delay alignment).
    pub bypass: bool,
    /// Suppression strength `s` in `[0.0, 1.0]`.
    pub suppression_strength: f32,
    /// When true, outputs `r[n] = x[n - D_total] - y_final[n]` (Monitor Residual Mode).
    pub monitor_residual: bool,
    /// Enable 120 Hz Butterworth HPF (default true).
    pub hpf_enabled: bool,
    /// Post-enhancement hysteresis RMS/VAD noise gate.
    pub gate: NoiseGateParams,
    /// Enable 5-band parametric mic EQ.
    pub eq_enabled: bool,
    /// 5-band parametric mic EQ bands (Low-Shelf, 3x Peaking, High-Shelf).
    pub eq_bands: [EqBandParams; 5],
    /// Makeup gain in dB (`-12.0 ..= 24.0`), followed by `-1 dBFS` safety limiter.
    pub makeup_gain_db: f32,
}

impl Default for DspParams {
    fn default() -> Self {
        Self {
            bypass: false,
            suppression_strength: 0.5,
            monitor_residual: false,
            hpf_enabled: true,
            gate: NoiseGateParams::default(),
            eq_enabled: false,
            eq_bands: FiveBandMicEq::DEFAULT_BANDS,
            makeup_gain_db: 0.0,
        }
    }
}

/// Maximum single-call input block processed internally without chunking overflow.
/// Larger slices passed to `process()` are transparently looped in `MAX_CHUNK_IN` sub-blocks
/// using the pre-allocated scratch buffers so `process()` NEVER allocates.
const MAX_CHUNK_IN: usize = 512;
/// Worst-case upsampling ratio is 8 kHz -> 48 kHz (6x).
const MAX_RESAMP_BUF: usize = MAX_CHUNK_IN * 6 + 64;
const MAX_HOP: usize = 480; // max(Rnnoise::FRAME_SIZE=480, GTCRN_HOP_SIZE=256)

enum ActiveEnhancer {
    Rnnoise(RnnoiseEnhancer),
    Gtcrn(GtcrnEnhancer),
}

/// Full zero-allocation real-time microphone DSP pipeline.
pub struct DspPipeline {
    input_sample_rate: u32,
    internal_sample_rate: u32,
    output_sample_rate: u32,
    tier: EnhancerTier,
    hop_size: usize,
    algo_delay_enh_samples: usize,

    params: DspParams,
    hpf: Biquad,
    resampler_in: PolyphaseResampler,
    resampler_out: PolyphaseResampler,
    dry_resampler_out: PolyphaseResampler,
    enhancer: ActiveEnhancer,
    dry_delay: DelayLine,
    g_min_smoother: GainFloorSmoother,
    comfort_noise: ComfortNoiseFloor,
    gate: HysteresisNoiseGate,
    mic_eq: FiveBandMicEq,
    limiter: SafetyLimiter,
    telemetry: TelemetryAnalyzer,

    // Pre-allocated real-time scratch buffers (ZERO heap allocations in process()).
    hpf_scratch: [f32; MAX_CHUNK_IN],
    resamp_in_scratch: Vec<f32>,
    enh_in_fifo: [f32; MAX_HOP],
    enh_in_len: usize,
    rnnoise_in: [f32; RnnoiseEnhancer::FRAME_SIZE],
    rnnoise_out: [f32; RnnoiseEnhancer::FRAME_SIZE],
    gtcrn_in: [f32; GTCRN_HOP_SIZE],
    gtcrn_out: [f32; GTCRN_HOP_SIZE],
    mixed_enh_scratch: [f32; MAX_HOP],
    dry_enh_scratch: [f32; MAX_HOP],
    post_out_scratch: Vec<f32>,
    dry_out_scratch: Vec<f32>,
    last_vad: f32,
    /// Frame-level temporal gain smoothing state for RNNoise path (`0.6` decay).
    rnnoise_env_gain: f32,
}

impl DspPipeline {
    /// Creates a new pipeline using default Tier 1 (RNNoise) at `sample_rate_hz` -> `48_000` Hz.
    pub fn new(sample_rate_hz: u32) -> Self {
        Self::with_config(sample_rate_hz, 48_000, EnhancerTier::Rnnoise)
    }

    /// Creates a pipeline for any `(input_sample_rate, output_sample_rate, tier)` combination.
    /// All memory allocations occur exclusively here.
    pub fn with_config(
        input_sample_rate: u32,
        output_sample_rate: u32,
        tier: EnhancerTier,
    ) -> Self {
        let internal_sample_rate = tier.internal_sample_rate();
        let (enhancer, hop_size, algo_delay_enh_samples) = match tier {
            EnhancerTier::Gtcrn => (
                ActiveEnhancer::Gtcrn(GtcrnEnhancer::new()),
                GTCRN_HOP_SIZE,
                GtcrnEnhancer::ALGO_DELAY_SAMPLES,
            ),
            EnhancerTier::Rnnoise | EnhancerTier::DeepFilterNet3Ll => (
                ActiveEnhancer::Rnnoise(RnnoiseEnhancer::new()),
                RnnoiseEnhancer::FRAME_SIZE,
                RnnoiseEnhancer::ALGO_DELAY_SAMPLES,
            ),
        };

        let params = DspParams::default();
        let hpf = Biquad::butterworth_hpf(input_sample_rate as f32, 120.0);
        let resampler_in = PolyphaseResampler::new(input_sample_rate, internal_sample_rate);
        let resampler_out = PolyphaseResampler::new(internal_sample_rate, output_sample_rate);
        let dry_resampler_out = PolyphaseResampler::new(internal_sample_rate, output_sample_rate);
        let dry_delay = DelayLine::new(algo_delay_enh_samples);
        let g_min_smoother =
            GainFloorSmoother::new(internal_sample_rate as f32, params.suppression_strength);
        let comfort_noise = ComfortNoiseFloor::new();
        let gate = HysteresisNoiseGate::new(output_sample_rate as f32);
        let mic_eq = FiveBandMicEq::new(output_sample_rate as f32);
        let limiter = SafetyLimiter::new(output_sample_rate as f32);
        let mut telemetry = TelemetryAnalyzer::new(output_sample_rate);

        let total_latency_out = Self::compute_total_latency_out(
            &resampler_in,
            algo_delay_enh_samples,
            &resampler_out,
            internal_sample_rate,
            output_sample_rate,
        );
        telemetry.set_metadata(
            input_sample_rate,
            output_sample_rate,
            total_latency_out as u32,
            tier as u32,
            false,
        );

        let max_post_out = resampler_out.max_output_len(MAX_HOP) + 16;

        Self {
            input_sample_rate,
            internal_sample_rate,
            output_sample_rate,
            tier,
            hop_size,
            algo_delay_enh_samples,
            params,
            hpf,
            resampler_in,
            resampler_out,
            dry_resampler_out,
            enhancer,
            dry_delay,
            g_min_smoother,
            comfort_noise,
            gate,
            mic_eq,
            limiter,
            telemetry,
            hpf_scratch: [0.0; MAX_CHUNK_IN],
            resamp_in_scratch: vec![0.0; MAX_RESAMP_BUF],
            enh_in_fifo: [0.0; MAX_HOP],
            enh_in_len: 0,
            rnnoise_in: [0.0; RnnoiseEnhancer::FRAME_SIZE],
            rnnoise_out: [0.0; RnnoiseEnhancer::FRAME_SIZE],
            gtcrn_in: [0.0; GTCRN_HOP_SIZE],
            gtcrn_out: [0.0; GTCRN_HOP_SIZE],
            mixed_enh_scratch: [0.0; MAX_HOP],
            dry_enh_scratch: [0.0; MAX_HOP],
            post_out_scratch: vec![0.0; max_post_out],
            dry_out_scratch: vec![0.0; max_post_out],
            last_vad: 0.0,
            rnnoise_env_gain: 1.0,
        }
    }

    fn compute_total_latency_out(
        resamp_in: &PolyphaseResampler,
        algo_delay_enh: usize,
        resamp_out: &PolyphaseResampler,
        enh_sr: u32,
        out_sr: u32,
    ) -> usize {
        // Delay in enhancer-rate samples before Resampler Out:
        let delay_before_out = resamp_in.delay_out_samples() + algo_delay_enh;
        // Convert to output-rate samples (exact integer for all 8/16/32/48 kHz ratios).
        let scaled = (delay_before_out as u64 * out_sr as u64) / (enh_sr as u64);
        scaled as usize + resamp_out.delay_out_samples()
    }

    #[inline]
    pub fn input_sample_rate(&self) -> u32 {
        self.input_sample_rate
    }

    #[inline]
    pub fn internal_sample_rate(&self) -> u32 {
        self.internal_sample_rate
    }

    #[inline]
    pub fn output_sample_rate(&self) -> u32 {
        self.output_sample_rate
    }

    #[inline]
    pub fn tier(&self) -> EnhancerTier {
        self.tier
    }

    #[inline]
    pub fn hop_size(&self) -> usize {
        self.hop_size
    }

    /// Exact algorithmic end-to-end latency in output samples:
    /// `D_total = D_resamp_in + D_stft + D_lookahead + D_resamp_out`.
    #[inline]
    pub fn latency_samples(&self) -> usize {
        Self::compute_total_latency_out(
            &self.resampler_in,
            self.algo_delay_enh_samples,
            &self.resampler_out,
            self.internal_sample_rate,
            self.output_sample_rate,
        )
    }

    /// Exact algorithmic end-to-end software latency in milliseconds.
    #[inline]
    pub fn latency_ms(&self) -> f32 {
        (self.latency_samples() as f32 * 1000.0) / (self.output_sample_rate as f32)
    }

    /// Exact integer dry-alignment delay in enhancer-rate samples (`D_stft + D_lookahead`).
    #[inline]
    pub fn enhancer_delay_samples(&self) -> usize {
        self.algo_delay_enh_samples
    }

    /// Loads a GTCRN ONNX model file when running on `EnhancerTier::Gtcrn` (off audio thread).
    pub fn load_gtcrn_model<P: AsRef<Path>>(&mut self, path: P) -> Result<(), GtcrnLoadError> {
        match &mut self.enhancer {
            ActiveEnhancer::Gtcrn(g) => {
                let res = g.load_model_from_file(path);
                let loaded = g.is_model_loaded();
                self.telemetry.set_metadata(
                    self.input_sample_rate,
                    self.output_sample_rate,
                    self.latency_samples() as u32,
                    self.tier as u32,
                    loaded,
                );
                res
            }
            ActiveEnhancer::Rnnoise(_) => Err(GtcrnLoadError {
                message: "Cannot load GTCRN model while pipeline tier is not Gtcrn.".into(),
            }),
        }
    }

    /// Updates real-time control parameters without any heap allocation.
    pub fn set_params(&mut self, mut params: DspParams) {
        params.suppression_strength = params.suppression_strength.clamp(0.0, 1.0);
        params.makeup_gain_db = params.makeup_gain_db.clamp(-12.0, 24.0);
        self.params = params;
        self.g_min_smoother
            .set_strength(if params.bypass { 0.0 } else { params.suppression_strength });
        self.gate.set_params(params.gate);
        self.mic_eq.update(params.eq_enabled, &params.eq_bands);
        self.limiter.set_makeup_gain_db(params.makeup_gain_db);
    }

    /// Snaps parameter smoothers immediately (useful for unit tests and fresh resets).
    pub fn snap_params(&mut self, params: DspParams) {
        self.set_params(params);
        self.g_min_smoother
            .snap_to_strength(if self.params.bypass {
                0.0
            } else {
                self.params.suppression_strength
            });
    }

    #[inline]
    pub fn params(&self) -> DspParams {
        self.params
    }

    /// Returns the latest 30 Hz telemetry snapshot (zero heap allocations).
    #[inline]
    pub fn telemetry(&self) -> DspTelemetry {
        self.telemetry.snapshot()
    }

    /// Resets all filter, resampler, STFT overlap, and delay states (off-callback on BT hot-swap).
    pub fn reset(&mut self) {
        self.hpf.reset();
        self.resampler_in.reset();
        self.resampler_out.reset();
        self.dry_resampler_out.reset();
        match &mut self.enhancer {
            ActiveEnhancer::Rnnoise(r) => r.reset(),
            ActiveEnhancer::Gtcrn(g) => g.reset(),
        }
        self.dry_delay.reset();
        self.g_min_smoother
            .snap_to_strength(if self.params.bypass {
                0.0
            } else {
                self.params.suppression_strength
            });
        self.comfort_noise.reset();
        self.gate.reset();
        self.mic_eq.reset();
        self.limiter.reset();
        self.telemetry.reset();
        self.enh_in_len = 0;
        self.last_vad = 0.0;
        self.rnnoise_env_gain = 1.0;
    }

    /// Processes `input` samples (at `input_sample_rate`) and writes processed samples
    /// (at `output_sample_rate`) into `output`.
    ///
    /// Returns the exact number of output samples written.
    ///
    /// **INVARIANT:** Strictly zero heap allocations and zero locks.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        let mut total_written = 0;
        let mut offset = 0;

        while offset < input.len() {
            let chunk_len = (input.len() - offset).min(MAX_CHUNK_IN);
            let in_slice = &input[offset..offset + chunk_len];
            offset += chunk_len;

            // Stage 1: 120 Hz 2nd-order Butterworth HPF at input rate.
            if self.params.hpf_enabled {
                for i in 0..chunk_len {
                    self.hpf_scratch[i] = self.hpf.process_sample(in_slice[i]);
                }
            } else {
                self.hpf_scratch[..chunk_len].copy_from_slice(in_slice);
            }

            // Stage 2: Polyphase Windowed-Sinc FIR Resampler In (`input_sr -> internal_sr`).
            let n_enh = self
                .resampler_in
                .process(&self.hpf_scratch[..chunk_len], &mut self.resamp_in_scratch);

            // Stage 3 + 4 + 5: Feed enhancer hop-by-hop using pre-allocated FIFO.
            let mut enh_pos = 0;
            while enh_pos < n_enh {
                let space = self.hop_size - self.enh_in_len;
                let copy_n = (n_enh - enh_pos).min(space);
                self.enh_in_fifo[self.enh_in_len..self.enh_in_len + copy_n]
                    .copy_from_slice(&self.resamp_in_scratch[enh_pos..enh_pos + copy_n]);
                self.enh_in_len += copy_n;
                enh_pos += copy_n;

                if self.enh_in_len == self.hop_size {
                    self.enh_in_len = 0;
                    let produced = self.process_one_enhancer_hop();
                    let remaining = output.len().saturating_sub(total_written);
                    let to_copy = produced.min(remaining);
                    output[total_written..total_written + to_copy]
                        .copy_from_slice(&self.post_out_scratch[..to_copy]);
                    total_written += to_copy;
                }
            }
        }

        total_written
    }

    fn process_one_enhancer_hop(&mut self) -> usize {
        let hop = self.hop_size;
        let effective_strength = if self.params.bypass {
            0.0
        } else {
            self.params.suppression_strength
        };
        let beta = post_filter_beta(effective_strength);

        // Align dry reference by exact enhancer algorithmic delay `D_stft + D_lookahead`.
        let mut dry_sq_sum = 0.0_f32;
        for i in 0..hop {
            let d = self.dry_delay.push_pop(self.enh_in_fifo[i]);
            self.dry_enh_scratch[i] = d;
            dry_sq_sum += d * d;
        }
        let dry_rms = (dry_sq_sum / hop as f32).sqrt();

        // Run Tier 1 (RNNoise) or Tier 2 (GTCRN) on pre-allocated buffers.
        let (vad, is_rnnoise) = match &mut self.enhancer {
            ActiveEnhancer::Rnnoise(rnn) => {
                self.rnnoise_in.copy_from_slice(&self.enh_in_fifo[..RnnoiseEnhancer::FRAME_SIZE]);
                let vad = rnn.process_frame(&self.rnnoise_in, &mut self.rnnoise_out);
                (vad, true)
            }
            ActiveEnhancer::Gtcrn(gtcrn) => {
                self.gtcrn_in.copy_from_slice(&self.enh_in_fifo[..GTCRN_HOP_SIZE]);
                let g_min_now = self.g_min_smoother.current();
                let vad = gtcrn.process_hop(&self.gtcrn_in, &mut self.gtcrn_out, g_min_now, beta);
                (vad, false)
            }
        };
        self.last_vad = vad;
        self.comfort_noise.update_noise_estimate(dry_rms, vad);

        // Compute RNNoise frame-level temporal gain floor (`0.6` decay) & progressive post-filter.
        let mut rnn_post_scale = 1.0_f32;
        if is_rnnoise && !self.params.bypass {
            let mut enh_sq_sum = 0.0_f32;
            for i in 0..hop {
                let s = self.rnnoise_out[i];
                enh_sq_sum += s * s;
            }
            let enh_rms = (enh_sq_sum / hop as f32).sqrt();
            let g_raw = if dry_rms > 1e-7 {
                (enh_rms / dry_rms).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let g_floor = self.g_min_smoother.current();
            let g_clamped = g_raw.max(g_floor);
            let g_smooth = g_clamped.max(0.6 * self.rnnoise_env_gain);
            self.rnnoise_env_gain = g_smooth;

            // Progressive post-filter engagement for s >= 0.6 on low-VAD noise frames.
            if beta > 0.0 && vad < 0.35 && g_raw < 0.5 {
                rnn_post_scale = (1.0 - beta * 10.0 * (1.0 - vad)).clamp(0.75, 1.0);
            }
        }

        // Exact sample-aligned wet/dry mix & optional Monitor Residual Mode.
        let monitor_residual = self.params.monitor_residual;
        for i in 0..hop {
            let g_min = self.g_min_smoother.next_sample();
            let x_dry = self.dry_enh_scratch[i];
            let y_enh = if is_rnnoise {
                self.rnnoise_out[i] * rnn_post_scale
            } else {
                self.gtcrn_out[i]
            };

            let mut y_final = (1.0 - g_min) * y_enh + g_min * x_dry;
            if !monitor_residual && effective_strength > 1e-4 {
                y_final += self.comfort_noise.next_sample(effective_strength);
            }

            self.mixed_enh_scratch[i] = if monitor_residual {
                x_dry - y_final
            } else {
                y_final
            };
        }

        // Stage 5a: Polyphase Resampler Out (`internal_sr -> output_sr`).
        let n_out = self
            .resampler_out
            .process(&self.mixed_enh_scratch[..hop], &mut self.post_out_scratch);
        let n_dry_out = self
            .dry_resampler_out
            .process(&self.dry_enh_scratch[..hop], &mut self.dry_out_scratch);
        let count = n_out.min(n_dry_out);

        // Stage 5b: Noise Gate -> 5-Band Mic EQ -> Makeup Gain & -1 dBFS Safety Limiter
        // + Stage 6: Telemetry Analyzer.
        for i in 0..count {
            let mut s = self.post_out_scratch[i];
            if !monitor_residual {
                s = self.gate.process_sample(s, vad);
                s = self.mic_eq.process_sample(s);
                s = self.limiter.process_sample(s);
            }
            self.post_out_scratch[i] = s;
            self.telemetry.push_sample(self.dry_out_scratch[i], s, vad);
        }

        count
    }
}
