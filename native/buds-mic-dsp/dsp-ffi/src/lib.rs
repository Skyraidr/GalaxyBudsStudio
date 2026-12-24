//! C ABI (`[LibraryImport]`) and Android JNI entrypoint crate for `buds_mic_dsp`.
//!
//! Phase 1 stub: exposes ABI version check and control parameter struct layout only.
//! PCM audio MUST NOT cross the C# FFI boundary.

use dsp_core::DspParams;

/// Monotonic ABI version verified by .NET `[LibraryImport]` callers at startup.
pub const BUDS_DSP_ABI_VERSION: u32 = 1;

/// C-compatible mirror of real-time Mic Studio control parameters.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudsDspParamsC {
    pub abi_version: u32,
    pub suppression_strength: f32,
    pub monitor_residual: u8,
    pub _reserved: [u8; 3],
}

impl From<BudsDspParamsC> for DspParams {
    fn from(value: BudsDspParamsC) -> Self {
        Self {
            suppression_strength: value.suppression_strength.clamp(0.0, 1.0),
            monitor_residual: value.monitor_residual != 0,
        }
    }
}

/// Returns the native library ABI version for startup compatibility checks.
#[unsafe(no_mangle)]
pub extern "C" fn buds_dsp_abi_version() -> u32 {
    BUDS_DSP_ABI_VERSION
}
