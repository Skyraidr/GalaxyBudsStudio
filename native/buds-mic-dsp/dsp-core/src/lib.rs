//! Shared real-time microphone DSP core for Galaxy Buds Studio.
//!
//! Signal chain order (`PLAN.md` §3 Plane B — strictly zero heap allocations and zero locks
//! inside `DspPipeline::process()`):
//! 1. 120 Hz 2nd-order Butterworth High-Pass Filter (`Q = 0.7071`, Direct Form I)
//! 2. Polyphase Windowed-Sinc FIR Resampler In (dynamic 8/16/32/48 kHz -> enhancer rate)
//! 3. Tiered Neural Speech Enhancer:
//!    - Tier 1 (`Rnnoise`): Pure-Rust `nnnoiseless` (48 kHz, 10 ms hop, built-in VAD)
//!    - Tier 2 (`Gtcrn`): Streaming GTCRN ONNX via `ort` (16 kHz, 32 ms window / 16 ms hop)
//!    - Tier 3 (`DeepFilterNet3Ll`): Optional desktop slot (`feature = "dfn3"`, external weights)
//! 4. Exact 0–100% Suppression Strength Slider Math (never double-applying `g_min`):
//!    - STFT mask tiers (`Gtcrn`): per-bin spectral gain clamping (`G_clamped`), `0.6` temporal decay,
//!      and progressive post-filter (`beta(s)`) applied once in `SpectralGainShaper`.
//!    - Time-domain tier (`Rnnoise` / `nnnoiseless`): sample-exact phase-aligned wet/dry mix
//!      `y_final[n] = (1 - g_min[n]) * y_enh[n] + g_min[n] * x[n - D_total]` applied once.
//!    - Monitor Residual Mode: `r[n] = x[n - D_total] - y_final[n]`
//! 5. Polyphase Resampler Out -> Hysteresis RMS/VAD Noise Gate -> 5-Band Parametric Mic EQ
//!    -> Makeup Gain & `-1 dBFS` Safety Limiter (instant attack, 100 ms release)
//! 6. 30 Hz Telemetry Snapshot (pre/post 32-band FFT, VAD-gated NR-dB, 1.5 s peak-hold dBFS)

#![forbid(unsafe_code)]

pub mod biquad;
pub mod dfn3;
pub mod dynamics;
pub mod gtcrn;
pub mod resampler;
pub mod rnnoise;
pub mod slider;
pub mod telemetry;

use std::path::Path;

use biquad::{Biquad, EqBandParams, FiveBandMicEq};
use dfn3::Dfn3Enhancer;
use dynamics::{BroadcastVocalProcessor, HysteresisNoiseGate, NoiseGateParams, SafetyLimiter};
use gtcrn::{GtcrnEnhancer, GTCRN_HOP_SIZE, GTCRN_SAMPLE_RATE};
use resampler::PolyphaseResampler;
use rnnoise::RnnoiseEnhancer;
use slider::{post_filter_beta, ComfortNoiseFloor, DelayLine, GainFloorSmoother};
use telemetry::TelemetryAnalyzer;

pub use biquad::EqBandKind;
pub use telemetry::{DspTelemetry, SPECTRUM_BINS};

/// Neural speech enhancement engine tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum EngineTier {
    /// Tier 1 (Default — Low Latency): Pure-Rust RNNoise (`nnnoiseless`, 48 kHz, 10 ms hop).
    Rnnoise = 0,
    /// Tier 2 (HFP 16 kHz & Mobile Quality): Streaming GTCRN ONNX (16 kHz, 16 ms hop).
    Gtcrn = 1,
    /// Tier 3 (Optional Desktop LE Audio Studio): DeepFilterNet3_ll zero-lookahead (48 kHz).
    DeepFilterNet3Ll = 2,
}

/// Backwards-compatible alias for `EngineTier`.
pub type EnhancerTier = EngineTier;

impl EngineTier {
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

/// Non-fatal pipeline configuration / model-load status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum PipelineStatus {
    /// Requested tier and model are active.
    Ok = 0,
    /// Requested external neural model (GTCRN / DeepFilterNet3_ll) or dynamic runtime was
    /// unavailable; pipeline cleanly fell back to Tier 1 RNNoise so noise cancellation stays active.
    FallbackToRnnoise = 1,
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
    /// Enable 0 ms Broadcast Vocal Compressor + Gentle Split-Band De-Esser.
    pub vocal_compressor_enabled: bool,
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
            vocal_compressor_enabled: false,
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
    requested_tier: EngineTier,
    active_tier: EngineTier,
    last_status: PipelineStatus,
    last_load_error: Option<String>,
    hop_size: usize,
    algo_delay_enh_samples: usize,

    params: DspParams,
    hpf: Biquad,
    resampler_in: PolyphaseResampler,
    resampler_out: PolyphaseResampler,
    dry_resampler_out: PolyphaseResampler,
    enhancer: ActiveEnhancer,
    dfn3_stub: Dfn3Enhancer,
    dry_delay: DelayLine,
    g_min_smoother: GainFloorSmoother,
    comfort_noise: ComfortNoiseFloor,
    gate: HysteresisNoiseGate,
    mic_eq: FiveBandMicEq,
    vocal_processor: BroadcastVocalProcessor,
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
}

impl DspPipeline {
    /// Creates a new pipeline using default Tier 1 (RNNoise) at `sample_rate_hz` -> `48_000` Hz.
    pub fn new(sample_rate_hz: u32) -> Self {
        Self::with_config(sample_rate_hz, 48_000, EngineTier::Rnnoise)
    }

    /// Creates a pipeline for any `(input_sample_rate, output_sample_rate, tier)` combination.
    ///
    /// If `tier` requires external weights not yet loaded (`Gtcrn` or `DeepFilterNet3Ll`), the
    /// pipeline activates Tier 1 RNNoise immediately (never silent 0% NC STFT identity) and sets
    /// `last_status() == PipelineStatus::FallbackToRnnoise` until weights are loaded.
    /// All memory allocations occur exclusively here or in off-thread `reconfigure` / `load_*`.
    pub fn with_config(
        input_sample_rate: u32,
        output_sample_rate: u32,
        tier: EngineTier,
    ) -> Self {
        Self::with_config_status(input_sample_rate, output_sample_rate, tier).0
    }

    /// Same as `with_config`, also returning the explicit `PipelineStatus`.
    pub fn with_config_status(
        input_sample_rate: u32,
        output_sample_rate: u32,
        tier: EngineTier,
    ) -> (Self, PipelineStatus) {
        let (active_tier, status) = match tier {
            EngineTier::Rnnoise => (EngineTier::Rnnoise, PipelineStatus::Ok),
            // External neural tiers require loaded weights + runtime before activation;
            // fall back cleanly to Tier 1 RNNoise so noise cancellation is never silently 0%.
            EngineTier::Gtcrn | EngineTier::DeepFilterNet3Ll => {
                (EngineTier::Rnnoise, PipelineStatus::FallbackToRnnoise)
            }
        };

        let pipeline = Self::build_internal(
            input_sample_rate,
            output_sample_rate,
            tier,
            active_tier,
            status,
            ActiveEnhancer::Rnnoise(RnnoiseEnhancer::new()),
            DspParams::default(),
            Dfn3Enhancer::new(),
        );
        (pipeline, status)
    }

    /// Unit-test-only constructor mounting `GtcrnEnhancer` in STFT identity passthrough mode
    /// (`16 kHz`, 512-pt / 256-hop) to verify exact STFT/iSTFT delay, zero allocations, and
    /// zero comb-filtering without bundling ONNX weights. Never used in production paths.
    pub fn with_gtcrn_stft_identity_for_test(
        input_sample_rate: u32,
        output_sample_rate: u32,
    ) -> Self {
        Self::build_internal(
            input_sample_rate,
            output_sample_rate,
            EngineTier::Gtcrn,
            EngineTier::Gtcrn,
            PipelineStatus::Ok,
            ActiveEnhancer::Gtcrn(GtcrnEnhancer::new_for_stft_identity_test()),
            DspParams::default(),
            Dfn3Enhancer::new(),
        )
    }

    /// Constructs a pre-allocated pipeline from an already-loaded `GtcrnEnhancer` (built off the
    /// real-time audio thread so live engines can swap pipelines atomically with zero RT allocations).
    pub fn from_loaded_gtcrn(
        input_sample_rate: u32,
        output_sample_rate: u32,
        gtcrn: GtcrnEnhancer,
        params: DspParams,
    ) -> Result<Self, GtcrnEnhancer> {
        if !gtcrn.is_model_loaded() {
            return Err(gtcrn);
        }
        Ok(Self::build_internal(
            input_sample_rate,
            output_sample_rate,
            EngineTier::Gtcrn,
            EngineTier::Gtcrn,
            PipelineStatus::Ok,
            ActiveEnhancer::Gtcrn(gtcrn),
            params,
            Dfn3Enhancer::new(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_internal(
        input_sample_rate: u32,
        output_sample_rate: u32,
        requested_tier: EngineTier,
        active_tier: EngineTier,
        last_status: PipelineStatus,
        enhancer: ActiveEnhancer,
        params: DspParams,
        dfn3_stub: Dfn3Enhancer,
    ) -> Self {
        let (internal_sample_rate, hop_size, algo_delay_enh_samples, gtcrn_loaded) = match &enhancer
        {
            ActiveEnhancer::Gtcrn(g) => (
                GTCRN_SAMPLE_RATE,
                GTCRN_HOP_SIZE,
                GtcrnEnhancer::ALGO_DELAY_SAMPLES,
                g.is_model_loaded(),
            ),
            ActiveEnhancer::Rnnoise(_) => (
                RnnoiseEnhancer::SAMPLE_RATE,
                RnnoiseEnhancer::FRAME_SIZE,
                RnnoiseEnhancer::ALGO_DELAY_SAMPLES,
                false,
            ),
        };

        let hpf = Biquad::butterworth_hpf(input_sample_rate as f32, 120.0);
        let resampler_in = PolyphaseResampler::new(input_sample_rate, internal_sample_rate);
        let resampler_out = PolyphaseResampler::new(internal_sample_rate, output_sample_rate);
        let dry_resampler_out = PolyphaseResampler::new(internal_sample_rate, output_sample_rate);
        let dry_delay = DelayLine::new(algo_delay_enh_samples);
        let g_min_smoother = GainFloorSmoother::new(
            internal_sample_rate as f32,
            if params.bypass {
                0.0
            } else {
                params.suppression_strength
            },
        );
        let comfort_noise = ComfortNoiseFloor::new();
        let mut gate = HysteresisNoiseGate::new(output_sample_rate as f32);
        gate.set_params(params.gate);
        let mut mic_eq = FiveBandMicEq::new(output_sample_rate as f32);
        mic_eq.update(params.eq_enabled, &params.eq_bands);
        let mut vocal_processor = BroadcastVocalProcessor::new(output_sample_rate as f32);
        vocal_processor.set_enabled(params.vocal_compressor_enabled);
        let mut limiter = SafetyLimiter::new(output_sample_rate as f32);
        limiter.set_makeup_gain_db(params.makeup_gain_db);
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
            active_tier as u32,
            gtcrn_loaded,
        );

        let max_post_out = resampler_out.max_output_len(MAX_HOP) + 16;

        Self {
            input_sample_rate,
            internal_sample_rate,
            output_sample_rate,
            requested_tier,
            active_tier,
            last_status,
            last_load_error: None,
            hop_size,
            algo_delay_enh_samples,
            params,
            hpf,
            resampler_in,
            resampler_out,
            dry_resampler_out,
            enhancer,
            dfn3_stub,
            dry_delay,
            g_min_smoother,
            comfort_noise,
            gate,
            mic_eq,
            vocal_processor,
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

    /// Reconfigures the pipeline for a new capture sample rate and engine tier (called off-callback
    /// during Bluetooth HFP 16 kHz <-> LE Audio 32/48 kHz hot-swap or user tier switches).
    ///
    /// Clears all STFT, resampler, biquad, and delay-line overlap states cleanly without leaking
    /// old buffers, preserving current `DspParams` (and any already-loaded GTCRN ONNX session when
    /// remaining on `EngineTier::Gtcrn`).
    pub fn reconfigure(
        &mut self,
        sample_rate_hz: u32,
        engine_tier: EngineTier,
    ) -> PipelineStatus {
        self.reconfigure_io(sample_rate_hz, self.output_sample_rate, engine_tier)
    }

    /// Reconfigures both input/output sample rates and engine tier, clearing all overlap state.
    pub fn reconfigure_io(
        &mut self,
        input_sample_rate: u32,
        output_sample_rate: u32,
        engine_tier: EngineTier,
    ) -> PipelineStatus {
        let preserved_params = self.params;
        let preserved_dfn3 = core::mem::take(&mut self.dfn3_stub);

        // Reuse an already-loaded GTCRN session if staying on Gtcrn; otherwise drop cleanly via RAII.
        let prev_enhancer = core::mem::replace(
            &mut self.enhancer,
            ActiveEnhancer::Rnnoise(RnnoiseEnhancer::new()),
        );

        let (active_tier, status, next_enhancer) = match engine_tier {
            EngineTier::Rnnoise => {
                let rnn = match prev_enhancer {
                    ActiveEnhancer::Rnnoise(mut r) => {
                        r.reset();
                        r
                    }
                    ActiveEnhancer::Gtcrn(_) => RnnoiseEnhancer::new(),
                };
                (
                    EngineTier::Rnnoise,
                    PipelineStatus::Ok,
                    ActiveEnhancer::Rnnoise(rnn),
                )
            }
            EngineTier::Gtcrn => match prev_enhancer {
                ActiveEnhancer::Gtcrn(mut g) if g.is_model_loaded() => {
                    g.reset();
                    (
                        EngineTier::Gtcrn,
                        PipelineStatus::Ok,
                        ActiveEnhancer::Gtcrn(g),
                    )
                }
                _ => (
                    EngineTier::Rnnoise,
                    PipelineStatus::FallbackToRnnoise,
                    ActiveEnhancer::Rnnoise(RnnoiseEnhancer::new()),
                ),
            },
            EngineTier::DeepFilterNet3Ll => (
                EngineTier::Rnnoise,
                PipelineStatus::FallbackToRnnoise,
                ActiveEnhancer::Rnnoise(RnnoiseEnhancer::new()),
            ),
        };

        *self = Self::build_internal(
            input_sample_rate,
            output_sample_rate,
            engine_tier,
            active_tier,
            status,
            next_enhancer,
            preserved_params,
            preserved_dfn3,
        );
        status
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

    /// Returns the currently executing neural engine tier (may be `Rnnoise` if a requested
    /// external model tier fell back).
    #[inline]
    pub fn tier(&self) -> EngineTier {
        self.active_tier
    }

    /// Returns the user-requested engine tier before any missing-model fallback.
    #[inline]
    pub fn requested_tier(&self) -> EngineTier {
        self.requested_tier
    }

    /// Returns the latest non-fatal pipeline configuration / model-load status.
    #[inline]
    pub fn last_status(&self) -> PipelineStatus {
        self.last_status
    }

    /// Returns the diagnostic message from the most recent failed external model load, if any.
    #[inline]
    pub fn last_load_error(&self) -> Option<&str> {
        self.last_load_error.as_deref()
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

    /// Loads an external GTCRN `.onnx` model file off the real-time audio thread.
    ///
    /// - On success: activates Tier 2 GTCRN (16 kHz, 16 ms hop), clears overlap state, and returns
    ///   `PipelineStatus::Ok`.
    /// - On failure (missing `.onnx` weights, unavailable dynamic `onnxruntime`, or invalid graph):
    ///   records `last_load_error()`, falls back cleanly to Tier 1 RNNoise so noise suppression
    ///   remains active, and returns explicit non-fatal `PipelineStatus::FallbackToRnnoise`.
    pub fn load_gtcrn_model<P: AsRef<Path>>(&mut self, path: P) -> PipelineStatus {
        let mut candidate = GtcrnEnhancer::new();
        match candidate.load_model_from_file(path) {
            Ok(()) => {
                let preserved_params = self.params;
                let preserved_dfn3 = core::mem::take(&mut self.dfn3_stub);
                *self = Self::build_internal(
                    self.input_sample_rate,
                    self.output_sample_rate,
                    EngineTier::Gtcrn,
                    EngineTier::Gtcrn,
                    PipelineStatus::Ok,
                    ActiveEnhancer::Gtcrn(candidate),
                    preserved_params,
                    preserved_dfn3,
                );
                PipelineStatus::Ok
            }
            Err(err) => {
                let msg = err.message;
                let _ = self.reconfigure_io(
                    self.input_sample_rate,
                    self.output_sample_rate,
                    EngineTier::Rnnoise,
                );
                self.requested_tier = EngineTier::Gtcrn;
                self.last_status = PipelineStatus::FallbackToRnnoise;
                self.last_load_error = Some(msg);
                PipelineStatus::FallbackToRnnoise
            }
        }
    }

    /// External model-path loader hook for Tier 3 (`EngineTier::DeepFilterNet3Ll`, gated by
    /// `feature = "dfn3"`). Never bundles weights; falls back cleanly to Tier 1 RNNoise with
    /// `PipelineStatus::FallbackToRnnoise` when `dfn3` or external weights are unavailable.
    pub fn load_dfn3_model<P: AsRef<Path>>(&mut self, path: P) -> PipelineStatus {
        match self.dfn3_stub.load_model_from_file(path) {
            Ok(()) => {
                self.requested_tier = EngineTier::DeepFilterNet3Ll;
                self.last_load_error = None;
                PipelineStatus::Ok
            }
            Err(err) => {
                let msg = err.message;
                let _ = self.reconfigure_io(
                    self.input_sample_rate,
                    self.output_sample_rate,
                    EngineTier::Rnnoise,
                );
                self.requested_tier = EngineTier::DeepFilterNet3Ll;
                self.last_status = PipelineStatus::FallbackToRnnoise;
                self.last_load_error = Some(msg);
                PipelineStatus::FallbackToRnnoise
            }
        }
    }

    /// Updates real-time control parameters without any heap allocation.
    pub fn set_params(&mut self, mut params: DspParams) {
        params.suppression_strength = params.suppression_strength.clamp(0.0, 1.0);
        params.makeup_gain_db = params.makeup_gain_db.clamp(-12.0, 24.0);
        self.params = params;
        self.g_min_smoother.set_strength(if params.bypass {
            0.0
        } else {
            params.suppression_strength
        });
        self.gate.set_params(params.gate);
        self.mic_eq.update(params.eq_enabled, &params.eq_bands);
        self.vocal_processor
            .set_enabled(params.vocal_compressor_enabled);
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
        self.dfn3_stub.reset();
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
        self.vocal_processor.reset();
        self.limiter.reset();
        self.telemetry.reset();
        self.enh_in_len = 0;
        self.last_vad = 0.0;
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
        //
        // CRITICAL: Never double-apply `g_min`:
        // - Live GTCRN (STFT mask tier): applies `g_min`, `0.6` temporal decay, and `beta(s)`
        //   strictly once inside `SpectralGainShaper` -> `apply_time_domain_wet_dry = false`.
        // - RNNoise (`nnnoiseless`, time-domain output) and GTCRN STFT-identity test mode:
        //   `SpectralGainShaper` does NOT run -> applies `g_min` strictly once via exact
        //   phase-aligned time-domain wet/dry mix (`apply_time_domain_wet_dry = true`).
        let (vad, is_rnnoise, apply_time_domain_wet_dry) = match &mut self.enhancer {
            ActiveEnhancer::Rnnoise(rnn) => {
                self.rnnoise_in
                    .copy_from_slice(&self.enh_in_fifo[..RnnoiseEnhancer::FRAME_SIZE]);
                let vad = rnn.process_frame(&self.rnnoise_in, &mut self.rnnoise_out);
                (vad, true, true)
            }
            ActiveEnhancer::Gtcrn(gtcrn) => {
                self.gtcrn_in
                    .copy_from_slice(&self.enh_in_fifo[..GTCRN_HOP_SIZE]);
                let g_min_now = self.g_min_smoother.current();
                let is_test_identity = gtcrn.is_test_identity_mode() && !gtcrn.is_model_loaded();
                let vad = match gtcrn.process_hop(
                    &self.gtcrn_in,
                    &mut self.gtcrn_out,
                    g_min_now,
                    beta,
                ) {
                    Ok(v) => v,
                    Err(_) => {
                        // Defensive guard: never reachable in production because `DspPipeline`
                        // falls back to RNNoise whenever no GTCRN model is loaded.
                        self.gtcrn_out
                            .copy_from_slice(&self.dry_enh_scratch[..GTCRN_HOP_SIZE]);
                        0.0
                    }
                };
                (vad, false, is_test_identity)
            }
        };
        self.last_vad = vad;
        self.comfort_noise.update_noise_estimate(dry_rms, vad);

        // Exact sample-aligned wet/dry mix (RNNoise) or direct shaped STFT output (GTCRN)
        // + optional Monitor Residual Mode (`r[n] = x[n - D_total] - y_final[n]`).
        let monitor_residual = self.params.monitor_residual;
        let bypass = self.params.bypass;
        for i in 0..hop {
            let g_min = self.g_min_smoother.next_sample();
            let x_dry = self.dry_enh_scratch[i];
            let y_enh = if is_rnnoise {
                self.rnnoise_out[i]
            } else {
                self.gtcrn_out[i]
            };

            let mut y_final = if bypass {
                x_dry
            } else if apply_time_domain_wet_dry {
                (1.0 - g_min) * y_enh + g_min * x_dry
            } else {
                // Live GTCRN already enforced `g_min` per STFT bin in `SpectralGainShaper`.
                y_enh
            };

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

        // Stage 5b: Noise Gate -> 5-Band Mic EQ -> Broadcast Vocal Compressor/De-Esser
        // -> Makeup Gain & -1 dBFS Safety Limiter + Stage 6: Telemetry Analyzer.
        for i in 0..count {
            let mut s = self.post_out_scratch[i];
            if !monitor_residual {
                s = self.gate.process_sample(s, vad);
                s = self.mic_eq.process_sample(s);
                s = self.vocal_processor.process_sample(s);
                s = self.limiter.process_sample(s);
            }
            self.post_out_scratch[i] = s;
            self.telemetry.push_sample(self.dry_out_scratch[i], s, vad);
        }

        count
    }
}
