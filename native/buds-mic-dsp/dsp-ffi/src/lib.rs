//! Panic-safe C ABI (`[LibraryImport]`) and Android JNI entrypoint crate for `buds_mic_dsp`.
//!
//! Architecture invariant (`PLAN.md` §2):
//! - PCM audio MUST NOT cross the C# FFI boundary during live streaming (Rust owns WASAPI
//!   threads in Phase 3; Android Shizuku `UserService` loads `libbuds_mic_dsp.so` via JNI in Phase 4).
//! - C# only manages lifecycle handles, pushes blittable parameter structs, and polls 30 Hz telemetry.
//! - Every `extern "C"` entrypoint is wrapped in `std::panic::catch_unwind` and checks null pointers.

use core::mem::size_of;
use core::panic::AssertUnwindSafe;
use core::slice;
use std::panic::catch_unwind;

use dsp_core::biquad::EqBandParams;
use dsp_core::dynamics::NoiseGateParams;
use dsp_core::{DspParams, DspPipeline, DspTelemetry, EnhancerTier, SPECTRUM_BINS};

/// Monotonic ABI version verified by `.NET 11 [LibraryImport]` callers at startup.
pub const BUDS_DSP_ABI_VERSION: u32 = 1;

pub const BUDS_DSP_OK: i32 = 0;
pub const BUDS_DSP_ERR_NULL_PTR: i32 = -1;
pub const BUDS_DSP_ERR_ABI_MISMATCH: i32 = -2;
pub const BUDS_DSP_ERR_INVALID_ARG: i32 = -3;
pub const BUDS_DSP_ERR_MODEL_LOAD: i32 = -4;
pub const BUDS_DSP_ERR_PANIC: i32 = -99;

/// C-compatible mirror of one parametric mic EQ band (`16 bytes`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudsDspEqBandC {
    pub freq_hz: f32,
    pub q: f32,
    pub gain_db: f32,
    pub enabled: u8,
    pub _pad: [u8; 3],
}

/// C-compatible mirror of hysteresis RMS/VAD noise gate parameters (`24 bytes`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudsDspGateParamsC {
    pub enabled: u8,
    pub _pad: [u8; 3],
    pub open_threshold_db: f32,
    pub close_threshold_db: f32,
    pub hold_ms: f32,
    pub release_ms: f32,
    pub floor_db: f32,
}

/// C-compatible mirror of real-time Mic Studio control parameters (`124 bytes`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudsDspParamsC {
    pub abi_version: u32,
    pub bypass: u8,
    pub monitor_residual: u8,
    pub hpf_enabled: u8,
    pub eq_enabled: u8,
    pub suppression_strength: f32,
    pub makeup_gain_db: f32,
    pub gate: BudsDspGateParamsC,
    pub eq_bands: [BudsDspEqBandC; 5],
    pub tier: u32,
}

/// C-compatible 30 Hz telemetry snapshot polled by UI clients (`296 bytes`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudsDspTelemetryC {
    pub abi_version: u32,
    pub input_sample_rate_hz: u32,
    pub output_sample_rate_hz: u32,
    pub latency_samples: u32,
    pub active_tier: u32,
    pub gtcrn_model_loaded: u8,
    pub _pad: [u8; 3],
    pub input_peak_dbfs: f32,
    pub output_peak_dbfs: f32,
    pub noise_reduction_db: f32,
    pub vad_probability: f32,
    pub pre_fft_db: [f32; SPECTRUM_BINS],
    pub post_fft_db: [f32; SPECTRUM_BINS],
}

// Compile-time ABI layout guards mirrored by NUnit `Unsafe.SizeOf` checks in C#.
const _: () = assert!(size_of::<BudsDspEqBandC>() == 16);
const _: () = assert!(size_of::<BudsDspGateParamsC>() == 24);
const _: () = assert!(size_of::<BudsDspParamsC>() == 124);
const _: () = assert!(size_of::<BudsDspTelemetryC>() == 296);

impl From<BudsDspEqBandC> for EqBandParams {
    fn from(v: BudsDspEqBandC) -> Self {
        Self {
            freq_hz: v.freq_hz,
            q: v.q,
            gain_db: v.gain_db,
            enabled: v.enabled != 0,
        }
    }
}

impl From<BudsDspGateParamsC> for NoiseGateParams {
    fn from(v: BudsDspGateParamsC) -> Self {
        Self {
            enabled: v.enabled != 0,
            open_threshold_db: v.open_threshold_db,
            close_threshold_db: v.close_threshold_db,
            hold_ms: v.hold_ms,
            release_ms: v.release_ms,
            floor_db: v.floor_db,
        }
    }
}

impl From<BudsDspParamsC> for DspParams {
    fn from(v: BudsDspParamsC) -> Self {
        Self {
            bypass: v.bypass != 0,
            suppression_strength: v.suppression_strength.clamp(0.0, 1.0),
            monitor_residual: v.monitor_residual != 0,
            hpf_enabled: v.hpf_enabled != 0,
            gate: v.gate.into(),
            eq_enabled: v.eq_enabled != 0,
            eq_bands: [
                v.eq_bands[0].into(),
                v.eq_bands[1].into(),
                v.eq_bands[2].into(),
                v.eq_bands[3].into(),
                v.eq_bands[4].into(),
            ],
            makeup_gain_db: v.makeup_gain_db.clamp(-12.0, 24.0),
        }
    }
}

impl From<DspTelemetry> for BudsDspTelemetryC {
    fn from(t: DspTelemetry) -> Self {
        Self {
            abi_version: BUDS_DSP_ABI_VERSION,
            input_sample_rate_hz: t.input_sample_rate_hz,
            output_sample_rate_hz: t.output_sample_rate_hz,
            latency_samples: t.latency_samples,
            active_tier: t.active_tier,
            gtcrn_model_loaded: if t.gtcrn_model_loaded { 1 } else { 0 },
            _pad: [0; 3],
            input_peak_dbfs: t.input_peak_dbfs,
            output_peak_dbfs: t.output_peak_dbfs,
            noise_reduction_db: t.noise_reduction_db,
            vad_probability: t.vad_probability,
            pre_fft_db: t.pre_fft_db,
            post_fft_db: t.post_fft_db,
        }
    }
}

/// Opaque native handle owned by `.NET` `SafeHandle` or JNI callers.
pub struct BudsDspHandle {
    pipeline: DspPipeline,
}

fn is_supported_rate(sr: u32) -> bool {
    matches!(sr, 8_000 | 16_000 | 32_000 | 48_000)
}

/// Returns the native library ABI version for startup compatibility checks.
#[unsafe(no_mangle)]
pub extern "C" fn buds_dsp_abi_version() -> u32 {
    BUDS_DSP_ABI_VERSION
}

/// Allocates a new `DspPipeline` handle. Returns null if sample rates are unsupported or a panic occurs.
#[unsafe(no_mangle)]
pub extern "C" fn buds_dsp_create(
    input_sample_rate_hz: u32,
    output_sample_rate_hz: u32,
    tier: u32,
) -> *mut BudsDspHandle {
    let result = catch_unwind(|| {
        if !is_supported_rate(input_sample_rate_hz) || !is_supported_rate(output_sample_rate_hz) {
            return core::ptr::null_mut();
        }
        let pipeline = DspPipeline::with_config(
            input_sample_rate_hz,
            output_sample_rate_hz,
            EnhancerTier::from_u32(tier),
        );
        Box::into_raw(Box::new(BudsDspHandle { pipeline }))
    });
    result.unwrap_or(core::ptr::null_mut())
}

/// Frees a `BudsDspHandle` created by `buds_dsp_create`. Safe to call with null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_destroy(handle: *mut BudsDspHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller transfers unique ownership of handle from `buds_dsp_create`.
        drop(unsafe { Box::from_raw(handle) });
    }));
}

/// Pushes a blittable parameter struct into the pipeline (zero heap allocations).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_set_params(
    handle: *mut BudsDspHandle,
    params: *const BudsDspParamsC,
) -> i32 {
    if handle.is_null() || params.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Both pointers verified non-null; caller guarantees valid lifetime for call duration.
        let h = unsafe { &mut *handle };
        let p = unsafe { *params };
        if p.abi_version != BUDS_DSP_ABI_VERSION {
            return BUDS_DSP_ERR_ABI_MISMATCH;
        }
        h.pipeline.set_params(p.into());
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Polls the latest 30 Hz telemetry snapshot into caller-allocated `out_telemetry`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_get_telemetry(
    handle: *const BudsDspHandle,
    out_telemetry: *mut BudsDspTelemetryC,
) -> i32 {
    if handle.is_null() || out_telemetry.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Both pointers verified non-null.
        let h = unsafe { &*handle };
        let snap: BudsDspTelemetryC = h.pipeline.telemetry().into();
        unsafe {
            *out_telemetry = snap;
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Returns the exact integer end-to-end latency in output samples, or 0 if handle is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_get_latency_samples(handle: *const BudsDspHandle) -> u32 {
    if handle.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null handle.
        let h = unsafe { &*handle };
        h.pipeline.latency_samples() as u32
    }))
    .unwrap_or(0)
}

/// Resets filter, resampler, STFT overlap, and delay-line state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_reset(handle: *mut BudsDspHandle) -> i32 {
    if handle.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null handle.
        let h = unsafe { &mut *handle };
        h.pipeline.reset();
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Loads a GTCRN ONNX model file from a UTF-8 path (call off real-time audio threads).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_load_gtcrn_model(
    handle: *mut BudsDspHandle,
    path_utf8: *const u8,
    path_len: usize,
) -> i32 {
    if handle.is_null() || path_utf8.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    if path_len == 0 || path_len > 4096 {
        return BUDS_DSP_ERR_INVALID_ARG;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null pointer and bounded length validated above.
        let bytes = unsafe { slice::from_raw_parts(path_utf8, path_len) };
        let Ok(path_str) = core::str::from_utf8(bytes) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let h = unsafe { &mut *handle };
        match h.pipeline.load_gtcrn_model(path_str) {
            Ok(()) => BUDS_DSP_OK,
            Err(_) => BUDS_DSP_ERR_MODEL_LOAD,
        }
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Offline-only processing entrypoint for automated FFI verification tests and Tier-0 file export.
/// Live Windows/Android streaming MUST keep PCM inside native audio threads (never across C# FFI).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_process_offline_f32(
    handle: *mut BudsDspHandle,
    input: *const f32,
    input_len: usize,
    output: *mut f32,
    output_cap: usize,
    out_written: *mut usize,
) -> i32 {
    if handle.is_null() || input.is_null() || output.is_null() || out_written.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null pointers; caller provides valid buffer capacities.
        let h = unsafe { &mut *handle };
        let in_slice = unsafe { slice::from_raw_parts(input, input_len) };
        let out_slice = unsafe { slice::from_raw_parts_mut(output, output_cap) };
        let written = h.pipeline.process(in_slice, out_slice);
        unsafe {
            *out_written = written;
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_lifecycle_and_null_guards_behave_safely() {
        assert_eq!(buds_dsp_abi_version(), 1);
        unsafe {
            assert_eq!(buds_dsp_set_params(core::ptr::null_mut(), core::ptr::null()), BUDS_DSP_ERR_NULL_PTR);
            assert_eq!(buds_dsp_get_latency_samples(core::ptr::null()), 0);
            buds_dsp_destroy(core::ptr::null_mut());

            let h = buds_dsp_create(48_000, 48_000, 0);
            assert!(!h.is_null());
            let lat = buds_dsp_get_latency_samples(h);
            assert_eq!(lat, 480);

            let mut tel = BudsDspTelemetryC {
                abi_version: 0,
                input_sample_rate_hz: 0,
                output_sample_rate_hz: 0,
                latency_samples: 0,
                active_tier: 0,
                gtcrn_model_loaded: 0,
                _pad: [0; 3],
                input_peak_dbfs: 0.0,
                output_peak_dbfs: 0.0,
                noise_reduction_db: 0.0,
                vad_probability: 0.0,
                pre_fft_db: [0.0; SPECTRUM_BINS],
                post_fft_db: [0.0; SPECTRUM_BINS],
            };
            assert_eq!(buds_dsp_get_telemetry(h, &mut tel), BUDS_DSP_OK);
            assert_eq!(tel.abi_version, BUDS_DSP_ABI_VERSION);
            assert_eq!(tel.latency_samples, 480);

            buds_dsp_destroy(h);
        }
    }
}
