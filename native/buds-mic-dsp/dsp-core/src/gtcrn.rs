//! Tier 2 Neural Speech Enhancer: GTCRN (MIT, 16 kHz, 32 ms window / 16 ms hop, 48.2K params)
//! backed by `ort` (ONNX Runtime) configured with:
//! - `ORT_SEQUENTIAL` (`with_parallel_execution(false)`)
//! - `intra_op = 1`, `inter_op = 1`
//! - spin-wait disabled (`with_intra_op_spinning(false)`, `with_inter_op_spinning(false)`)
//!
//! All STFT/iSTFT and recurrent cache buffers (`conv_cache`, `tra_cache`, `inter_cache`)
//! are pre-allocated at initialization.
//!
//! Production pipelines NEVER silently pass through STFT identity (0% NC): when ONNX weights or
//! the dynamic `onnxruntime` library are unavailable, `DspPipeline` returns
//! `PipelineStatus::FallbackToRnnoise` and executes Tier 1 RNNoise. STFT identity mode is
//! strictly opt-in via `GtcrnEnhancer::new_for_stft_identity_test()` for unit/comb-filter tests.

use core::f32::consts::PI;
#[cfg(feature = "onnx-gtcrn")]
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::Arc;
use rustfft::{num_complex::Complex, Fft, FftPlanner};

use crate::slider::SpectralGainShaper;

pub const GTCRN_SAMPLE_RATE: u32 = 16_000;
pub const GTCRN_FFT_SIZE: usize = 512; // 32 ms at 16 kHz
pub const GTCRN_HOP_SIZE: usize = 256; // 16 ms at 16 kHz
pub const GTCRN_FREQ_BINS: usize = GTCRN_FFT_SIZE / 2 + 1; // 257

#[cfg(feature = "onnx-gtcrn")]
const CONV_CACHE_SHAPE: [usize; 5] = [2, 1, 16, 16, 33];
const CONV_CACHE_LEN: usize = 2 * 1 * 16 * 16 * 33; // 16_896
#[cfg(feature = "onnx-gtcrn")]
const TRA_CACHE_SHAPE: [usize; 5] = [2, 3, 1, 1, 16];
const TRA_CACHE_LEN: usize = 2 * 3 * 1 * 1 * 16; // 96
#[cfg(feature = "onnx-gtcrn")]
const INTER_CACHE_SHAPE: [usize; 4] = [2, 1, 33, 16];
const INTER_CACHE_LEN: usize = 2 * 1 * 33 * 16; // 1_056
#[cfg(feature = "onnx-gtcrn")]
const MIX_SHAPE: [usize; 4] = [1, GTCRN_FREQ_BINS, 1, 2];

/// Error returned when loading a GTCRN ONNX model fails.
#[derive(Debug, Clone)]
pub struct GtcrnLoadError {
    pub message: String,
}

impl core::fmt::Display for GtcrnLoadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GtcrnLoadError {}

/// Non-silent error returned by `GtcrnEnhancer::process_hop` if called without a loaded ONNX
/// model outside unit-test STFT identity mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GtcrnProcessError {
    ModelNotLoaded,
    InferenceFailed,
}

/// 16 kHz streaming GTCRN enhancer with 512-pt sqrt-Hann STFT/iSTFT and pre-allocated state.
pub struct GtcrnEnhancer {
    fft_fwd: Arc<dyn Fft<f32>>,
    fft_inv: Arc<dyn Fft<f32>>,
    window: [f32; GTCRN_FFT_SIZE],
    analysis_buf: [f32; GTCRN_FFT_SIZE],
    ola_buf: [f32; GTCRN_HOP_SIZE],
    fft_buf: [Complex<f32>; GTCRN_FFT_SIZE],
    fft_scratch: Vec<Complex<f32>>,
    mix_ri: [f32; GTCRN_FREQ_BINS * 2],
    enh_ri: [f32; GTCRN_FREQ_BINS * 2],

    // Streaming ONNX recurrent state caches (pre-allocated)
    conv_cache: Vec<f32>,
    tra_cache: Vec<f32>,
    inter_cache: Vec<f32>,

    gain_shaper: SpectralGainShaper,
    last_vad: f32,
    test_identity_mode: bool,

    #[cfg(feature = "onnx-gtcrn")]
    env: Option<ort::environment::Environment>,
    #[cfg(feature = "onnx-gtcrn")]
    session: Option<ort::session::Session>,
}

impl Default for GtcrnEnhancer {
    fn default() -> Self {
        Self::new()
    }
}

impl GtcrnEnhancer {
    /// Exact overlap-add algorithmic delay of 512-pt / 256-hop STFT+iSTFT (`256` samples = 16.0 ms).
    pub const ALGO_DELAY_SAMPLES: usize = GTCRN_HOP_SIZE;

    /// Constructs a production GTCRN enhancer (`test_identity_mode = false`).
    /// Must have an ONNX model loaded via `load_model_from_file()` before `process_hop()` succeeds.
    pub fn new() -> Self {
        Self::new_internal(false)
    }

    /// Constructs a GTCRN enhancer in STFT identity passthrough mode strictly for unit tests
    /// verifying STFT/iSTFT perfect reconstruction, zero allocations, and comb-filter phase alignment.
    pub fn new_for_stft_identity_test() -> Self {
        Self::new_internal(true)
    }

    fn new_internal(test_identity_mode: bool) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft_fwd = planner.plan_fft_forward(GTCRN_FFT_SIZE);
        let fft_inv = planner.plan_fft_inverse(GTCRN_FFT_SIZE);
        let scratch_len = fft_fwd
            .get_inplace_scratch_len()
            .max(fft_inv.get_inplace_scratch_len());

        // Periodic sqrt-Hann window satisfies exact COLA at 50% overlap (hop = 256).
        let mut window = [0.0_f32; GTCRN_FFT_SIZE];
        for (i, w) in window.iter_mut().enumerate() {
            let hann = 0.5 * (1.0 - (2.0 * PI * i as f32 / GTCRN_FFT_SIZE as f32).cos());
            *w = hann.sqrt();
        }

        Self {
            fft_fwd,
            fft_inv,
            window,
            analysis_buf: [0.0; GTCRN_FFT_SIZE],
            ola_buf: [0.0; GTCRN_HOP_SIZE],
            fft_buf: [Complex::new(0.0, 0.0); GTCRN_FFT_SIZE],
            fft_scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            mix_ri: [0.0; GTCRN_FREQ_BINS * 2],
            enh_ri: [0.0; GTCRN_FREQ_BINS * 2],
            conv_cache: vec![0.0_f32; CONV_CACHE_LEN],
            tra_cache: vec![0.0_f32; TRA_CACHE_LEN],
            inter_cache: vec![0.0_f32; INTER_CACHE_LEN],
            gain_shaper: SpectralGainShaper::new(GTCRN_FREQ_BINS),
            last_vad: 0.0,
            test_identity_mode,
            #[cfg(feature = "onnx-gtcrn")]
            env: None,
            #[cfg(feature = "onnx-gtcrn")]
            session: None,
        }
    }

    #[inline]
    pub fn is_model_loaded(&self) -> bool {
        #[cfg(feature = "onnx-gtcrn")]
        {
            self.session.is_some()
        }
        #[cfg(not(feature = "onnx-gtcrn"))]
        {
            false
        }
    }

    #[inline]
    pub fn is_test_identity_mode(&self) -> bool {
        self.test_identity_mode
    }

    pub fn reset(&mut self) {
        self.analysis_buf.fill(0.0);
        self.ola_buf.fill(0.0);
        self.mix_ri.fill(0.0);
        self.enh_ri.fill(0.0);
        self.conv_cache.fill(0.0);
        self.tra_cache.fill(0.0);
        self.inter_cache.fill(0.0);
        self.gain_shaper.reset();
        self.last_vad = 0.0;
    }

    /// Loads `gtcrn_simple.onnx` from disk (must only be called off the audio thread).
    /// Configures ONNX Runtime strictly per `PLAN.md`:
    /// `ORT_SEQUENTIAL`, `intra_op = 1`, `inter_op = 1`, spin-wait disabled.
    ///
    /// Returns `Err(GtcrnLoadError)` cleanly if either the `.onnx` weights file OR the
    /// dynamic `onnxruntime` shared library is unavailable.
    #[cfg(feature = "onnx-gtcrn")]
    pub fn load_model_from_file<P: AsRef<Path>>(&mut self, path: P) -> Result<(), GtcrnLoadError> {
        use ort::session::{builder::GraphOptimizationLevel, Session};

        let path_ref = path.as_ref();
        if !path_ref.exists() {
            return Err(GtcrnLoadError {
                message: format!("GTCRN ONNX model not found: {}", path_ref.display()),
            });
        }

        // Guard dynamic ONNX Runtime initialization against both Result::Err and loader panics
        // when `onnxruntime.dll` / `libonnxruntime.so` is not present on the host system.
        let load_res = catch_unwind(AssertUnwindSafe(|| -> Result<_, GtcrnLoadError> {
            let env = Self::init_ort_environment()?;

            let session = Session::builder(&env)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to create ONNX SessionBuilder: {e}"),
                })?
                .with_optimization_level(GraphOptimizationLevel::All)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to set optimization level: {e}"),
                })?
                .with_parallel_execution(false)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to set ORT_SEQUENTIAL: {e}"),
                })?
                .with_intra_threads(1)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to set intra_op=1: {e}"),
                })?
                .with_inter_threads(1)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to set inter_op=1: {e}"),
                })?
                .with_intra_op_spinning(false)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to disable intra_op spinning: {e}"),
                })?
                .with_inter_op_spinning(false)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to disable inter_op spinning: {e}"),
                })?
                .commit_from_file(path_ref)
                .map_err(|e| GtcrnLoadError {
                    message: format!("Failed to load GTCRN model '{}': {e}", path_ref.display()),
                })?;

            Ok((env, session))
        }));

        let (env, session) = match load_res {
            Ok(Ok(pair)) => pair,
            Ok(Err(err)) => return Err(err),
            Err(_) => {
                return Err(GtcrnLoadError {
                    message: "Dynamic ONNX Runtime library is unavailable on this host.".into(),
                });
            }
        };

        self.env = Some(env);
        self.session = Some(session);
        self.reset();
        Ok(())
    }

    /// Resolves and initializes the dynamic ONNX Runtime shared library cleanly across
    /// Windows (`onnxruntime.dll` next to executable / NuGet `runtimes/win-*/native/`)
    /// and Android (`libonnxruntime.so` preloaded by `NativeBudsDsp.kt`).
    #[cfg(feature = "onnx-gtcrn")]
    fn init_ort_environment() -> Result<ort::environment::Environment, GtcrnLoadError> {
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();

        if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
            if !env_path.trim().is_empty() {
                candidates.push(std::path::PathBuf::from(env_path));
            }
        }

        #[cfg(target_os = "windows")]
        {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    candidates.push(dir.join("onnxruntime.dll"));
                    candidates.push(dir.join("runtimes").join("win-x64").join("native").join("onnxruntime.dll"));
                    candidates.push(dir.join("runtimes").join("win-arm64").join("native").join("onnxruntime.dll"));
                }
            }
            if let Ok(cwd) = std::env::current_dir() {
                candidates.push(cwd.join("onnxruntime.dll"));
                candidates.push(cwd.join("runtimes").join("win-x64").join("native").join("onnxruntime.dll"));
            }
        }

        #[cfg(target_os = "android")]
        {
            // Android's linker resolves `libonnxruntime.so` from the APK's native lib dir
            // (and immediately hits the already-loaded library after `System.loadLibrary("onnxruntime")`).
            candidates.push(std::path::PathBuf::from("libonnxruntime.so"));
        }

        for candidate in candidates {
            #[cfg(not(target_os = "android"))]
            if !candidate.exists() {
                continue;
            }
            if let Ok(builder) = ort::init_from(&candidate) {
                if let Ok(env) = builder.with_name("buds_mic_dsp_gtcrn").build() {
                    return Ok(env);
                }
            }
        }

        ort::init()
            .with_name("buds_mic_dsp_gtcrn")
            .build()
            .map_err(|e| GtcrnLoadError {
                message: format!("Failed to initialize ONNX Runtime environment: {e}"),
            })
    }

    #[cfg(not(feature = "onnx-gtcrn"))]
    pub fn load_model_from_file<P: AsRef<Path>>(&mut self, _path: P) -> Result<(), GtcrnLoadError> {
        Err(GtcrnLoadError {
            message:
                "GTCRN ONNX support was disabled at compile time (feature `onnx-gtcrn` off)."
                    .into(),
        })
    }

    /// Processes exactly one 256-sample (16 ms) hop at 16 kHz into `output`.
    /// Applies per-bin spectral gain clamping (`g_min`), temporal decay (`0.6`),
    /// and progressive post-filter (`beta`) directly in the STFT domain.
    ///
    /// Returns `Err(GtcrnProcessError::ModelNotLoaded)` when called without a loaded ONNX model
    /// outside unit-test STFT identity mode.
    pub fn process_hop(
        &mut self,
        input: &[f32; GTCRN_HOP_SIZE],
        output: &mut [f32; GTCRN_HOP_SIZE],
        g_min: f32,
        beta: f32,
    ) -> Result<f32, GtcrnProcessError> {
        if !self.is_model_loaded() && !self.test_identity_mode {
            return Err(GtcrnProcessError::ModelNotLoaded);
        }

        // Shift analysis buffer left by one hop and append new 256 samples.
        self.analysis_buf.copy_within(GTCRN_HOP_SIZE..GTCRN_FFT_SIZE, 0);
        self.analysis_buf[GTCRN_HOP_SIZE..GTCRN_FFT_SIZE].copy_from_slice(input);

        // Apply sqrt-Hann analysis window and run forward 512-pt FFT.
        for i in 0..GTCRN_FFT_SIZE {
            self.fft_buf[i] = Complex::new(self.analysis_buf[i] * self.window[i], 0.0);
        }
        self.fft_fwd
            .process_with_scratch(&mut self.fft_buf, &mut self.fft_scratch);

        // Pack 257 complex bins as [re, im] pairs.
        for k in 0..GTCRN_FREQ_BINS {
            self.mix_ri[2 * k] = self.fft_buf[k].re;
            self.mix_ri[2 * k + 1] = self.fft_buf[k].im;
        }

        // Run GTCRN ONNX inference if a model is loaded; STFT identity is strictly for unit-test mode.
        let inferred = self.run_onnx_if_loaded();
        if inferred {
            self.gain_shaper
                .shape_complex_spectrum(&self.mix_ri, &mut self.enh_ri, g_min, beta);
        } else if self.test_identity_mode {
            self.enh_ri.copy_from_slice(&self.mix_ri);
        } else {
            return Err(GtcrnProcessError::InferenceFailed);
        }

        // Estimate VAD probability from speech-band energy ratio (300 Hz .. 3400 Hz -> bins 10..109).
        let mut speech_in_pwr = 0.0_f32;
        let mut speech_enh_pwr = 0.0_f32;
        for k in 10..109 {
            let mr = self.mix_ri[2 * k];
            let mi = self.mix_ri[2 * k + 1];
            let er = self.enh_ri[2 * k];
            let ei = self.enh_ri[2 * k + 1];
            speech_in_pwr += mr * mr + mi * mi;
            speech_enh_pwr += er * er + ei * ei;
        }
        self.last_vad = if inferred && speech_in_pwr > 1e-6 {
            (speech_enh_pwr / speech_in_pwr).sqrt().clamp(0.0, 1.0)
        } else if speech_in_pwr > 1e-3 {
            1.0
        } else {
            0.0
        };

        // Reconstruct Hermitian-symmetric 512-pt spectrum and run inverse FFT.
        self.fft_buf[0] = Complex::new(self.enh_ri[0], 0.0);
        self.fft_buf[GTCRN_HOP_SIZE] = Complex::new(self.enh_ri[2 * GTCRN_HOP_SIZE], 0.0);
        for k in 1..GTCRN_HOP_SIZE {
            let c = Complex::new(self.enh_ri[2 * k], self.enh_ri[2 * k + 1]);
            self.fft_buf[k] = c;
            self.fft_buf[GTCRN_FFT_SIZE - k] = c.conj();
        }
        self.fft_inv
            .process_with_scratch(&mut self.fft_buf, &mut self.fft_scratch);

        // Apply sqrt-Hann synthesis window, 1/N scaling, and 50% overlap-add.
        let inv_n = 1.0 / (GTCRN_FFT_SIZE as f32);
        for i in 0..GTCRN_HOP_SIZE {
            let syn = self.fft_buf[i].re * inv_n * self.window[i];
            output[i] = self.ola_buf[i] + syn;
            self.ola_buf[i] =
                self.fft_buf[i + GTCRN_HOP_SIZE].re * inv_n * self.window[i + GTCRN_HOP_SIZE];
        }

        Ok(self.last_vad)
    }

    #[cfg(feature = "onnx-gtcrn")]
    fn run_onnx_if_loaded(&mut self) -> bool {
        use ort::value::TensorRef;

        let Some(session) = self.session.as_mut() else {
            return false;
        };

        let Ok(mix_t) = TensorRef::from_array_view((MIX_SHAPE, self.mix_ri.as_slice())) else {
            return false;
        };
        let Ok(conv_t) = TensorRef::from_array_view((CONV_CACHE_SHAPE, self.conv_cache.as_slice())) else {
            return false;
        };
        let Ok(tra_t) = TensorRef::from_array_view((TRA_CACHE_SHAPE, self.tra_cache.as_slice())) else {
            return false;
        };
        let Ok(inter_t) = TensorRef::from_array_view((INTER_CACHE_SHAPE, self.inter_cache.as_slice())) else {
            return false;
        };

        let Ok(outputs) = session.run(ort::inputs![
            "mix" => mix_t,
            "conv_cache" => conv_t,
            "tra_cache" => tra_t,
            "inter_cache" => inter_t,
        ]) else {
            return false;
        };

        if let Ok((_, enh_slice)) = outputs["enh"].try_extract_tensor::<f32>() {
            if enh_slice.len() == self.enh_ri.len() {
                self.enh_ri.copy_from_slice(enh_slice);
            }
        }
        if let Ok((_, c_slice)) = outputs["conv_cache_out"].try_extract_tensor::<f32>() {
            if c_slice.len() == self.conv_cache.len() {
                self.conv_cache.copy_from_slice(c_slice);
            }
        }
        if let Ok((_, t_slice)) = outputs["tra_cache_out"].try_extract_tensor::<f32>() {
            if t_slice.len() == self.tra_cache.len() {
                self.tra_cache.copy_from_slice(t_slice);
            }
        }
        if let Ok((_, i_slice)) = outputs["inter_cache_out"].try_extract_tensor::<f32>() {
            if i_slice.len() == self.inter_cache.len() {
                self.inter_cache.copy_from_slice(i_slice);
            }
        }
        true
    }

    #[cfg(not(feature = "onnx-gtcrn"))]
    fn run_onnx_if_loaded(&mut self) -> bool {
        false
    }

    #[inline]
    pub fn last_vad(&self) -> f32 {
        self.last_vad
    }
}
