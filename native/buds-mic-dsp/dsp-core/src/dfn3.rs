//! Tier 3 Neural Speech Enhancer interface stub: DeepFilterNet3_ll zero-lookahead (48 kHz, 10 ms hop).
//!
//! No model weights are vendored or bundled in this repository (`PLAN.md` §2 & §3).
//! Users opt in at runtime by supplying an external model path after an explicit license prompt.
//! Until the optional `dfn3` runtime backend and external weights are loaded, `DspPipeline`
//! returns `PipelineStatus::FallbackToRnnoise` and executes Tier 1 RNNoise.

use std::path::{Path, PathBuf};

pub const DFN3_SAMPLE_RATE: u32 = 48_000;
pub const DFN3_HOP_SIZE: usize = 480; // 10.0 ms at 48 kHz (zero-lookahead)

/// Error returned when loading an external DeepFilterNet3_ll model fails or `dfn3` is disabled.
#[derive(Debug, Clone)]
pub struct Dfn3LoadError {
    pub message: String,
}

impl core::fmt::Display for Dfn3LoadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Dfn3LoadError {}

/// External model-path loader stub for Tier 3 (`EngineTier::DeepFilterNet3Ll`).
#[derive(Debug, Default)]
pub struct Dfn3Enhancer {
    model_path: Option<PathBuf>,
    model_loaded: bool,
}

impl Dfn3Enhancer {
    pub const ALGO_DELAY_SAMPLES: usize = DFN3_HOP_SIZE;

    pub fn new() -> Self {
        Self {
            model_path: None,
            model_loaded: false,
        }
    }

    #[inline]
    pub fn is_model_loaded(&self) -> bool {
        self.model_loaded
    }

    #[inline]
    pub fn model_path(&self) -> Option<&Path> {
        self.model_path.as_deref()
    }

    pub fn reset(&mut self) {
        // No streaming state allocated yet in the stub.
    }

    /// Validates and attempts to load external DeepFilterNet3_ll weights from `path`.
    /// Must only be called off real-time audio threads.
    #[cfg(feature = "dfn3")]
    pub fn load_model_from_file<P: AsRef<Path>>(&mut self, path: P) -> Result<(), Dfn3LoadError> {
        let path_ref = path.as_ref();
        if !path_ref.exists() {
            self.model_loaded = false;
            return Err(Dfn3LoadError {
                message: format!(
                    "DeepFilterNet3_ll model weights not found: {}",
                    path_ref.display()
                ),
            });
        }
        self.model_path = Some(path_ref.to_path_buf());
        self.model_loaded = false;
        Err(Dfn3LoadError {
            message: format!(
                "DeepFilterNet3_ll runtime backend is not yet linked for '{}'; falling back to Tier 1 RNNoise.",
                path_ref.display()
            ),
        })
    }

    #[cfg(not(feature = "dfn3"))]
    pub fn load_model_from_file<P: AsRef<Path>>(&mut self, _path: P) -> Result<(), Dfn3LoadError> {
        self.model_loaded = false;
        Err(Dfn3LoadError {
            message: "DeepFilterNet3_ll support was disabled at compile time (feature `dfn3` off)."
                .into(),
        })
    }
}
