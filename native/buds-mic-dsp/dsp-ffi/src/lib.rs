//! Panic-safe C ABI (`[LibraryImport]`) and Android JNI entrypoint crate for `buds_mic_dsp`.
//!
//! Architecture invariants (`PLAN.md` §2):
//! - PCM audio MUST NOT cross the C# FFI boundary during live streaming (Rust owns WASAPI
//!   threads in Phase 3; Android Shizuku `UserService` loads `libbuds_mic_dsp.so` via JNI in Phase 4).
//! - C# only manages lifecycle handles, pushes blittable parameter structs, and polls 30 Hz telemetry.
//! - `buds_dsp_set_params` and `buds_dsp_get_telemetry` use lock-free triple buffers so calling them
//!   from the UI thread can NEVER block a real-time audio thread running `process()`.
//! - Every `extern "C"` entrypoint is wrapped in `std::panic::catch_unwind` and checks null pointers.

mod triple_buf;
#[cfg(all(windows, feature = "win-wasapi"))]
pub mod wasapi_ffi;

use core::cell::UnsafeCell;
use core::mem::size_of;
use core::panic::AssertUnwindSafe;
use core::slice;
use core::sync::atomic::{AtomicU32, Ordering};
use std::panic::catch_unwind;

use dsp_core::biquad::EqBandParams;
use dsp_core::dynamics::NoiseGateParams;
use dsp_core::{DspParams, DspPipeline, DspTelemetry, EngineTier, PipelineStatus, SPECTRUM_BINS};
use triple_buf::{RtToUiTripleBuffer, UiToRtTripleBuffer};

/// Monotonic ABI version verified by `.NET 11 [LibraryImport]` callers at startup.
pub const BUDS_DSP_ABI_VERSION: u32 = 2;

/// Non-fatal status codes (`>= 0`).
pub const BUDS_DSP_OK: i32 = 0;
/// Requested external neural tier (GTCRN / DeepFilterNet3_ll) or dynamic runtime was unavailable;
/// pipeline cleanly fell back to Tier 1 RNNoise so noise suppression remains active.
pub const BUDS_DSP_FALLBACK_RNNOISE: i32 = 1;

/// Fatal error status codes (`< 0`).
pub const BUDS_DSP_ERR_NULL_PTR: i32 = -1;
pub const BUDS_DSP_ERR_ABI_MISMATCH: i32 = -2;
pub const BUDS_DSP_ERR_INVALID_ARG: i32 = -3;
pub const BUDS_DSP_ERR_MODEL_LOAD: i32 = -4;
pub const BUDS_DSP_ERR_PANIC: i32 = -99;

const I16_CHUNK_IN: usize = 512;
const I16_CHUNK_OUT_CAP: usize = I16_CHUNK_IN * 6 + 64;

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

/// Opaque native handle owned by `.NET` `SafeHandle` or Android Shizuku JNI callers.
///
/// Concurrency contract:
/// - `buds_dsp_set_params`, `buds_dsp_get_telemetry`, and `buds_dsp_get_latency_samples` are
///   safe to call concurrently from the UI thread while the single audio thread runs
///   `buds_dsp_process_i16` / `buds_dsp_process_offline_f32` (wait-free triple-buffer handoff).
/// - `buds_dsp_reconfigure`, `buds_dsp_reset`, `buds_dsp_load_gtcrn_model`, `buds_dsp_load_dfn3_model`,
///   and `buds_dsp_destroy` are lifecycle operations invoked off the active audio callback.
pub struct BudsDspHandle {
    pipeline: UnsafeCell<DspPipeline>,
    i16_in_scratch: UnsafeCell<[f32; I16_CHUNK_IN]>,
    i16_out_scratch: UnsafeCell<[f32; I16_CHUNK_OUT_CAP]>,
    params_buf: UiToRtTripleBuffer<DspParams>,
    telemetry_buf: RtToUiTripleBuffer<DspTelemetry>,
    latency_samples: AtomicU32,
}

// SAFETY: UI threads only ever touch `params_buf`, `telemetry_buf`, and `latency_samples`, all of
// which are internally synchronized (`Sync`). `pipeline` and `i16_*_scratch` are accessed solely
// by the single audio/lifecycle thread per the FFI contract.
unsafe impl Sync for BudsDspHandle {}
unsafe impl Send for BudsDspHandle {}

impl BudsDspHandle {
    #[inline]
    fn status_to_ffi(status: PipelineStatus) -> i32 {
        match status {
            PipelineStatus::Ok => BUDS_DSP_OK,
            PipelineStatus::FallbackToRnnoise => BUDS_DSP_FALLBACK_RNNOISE,
        }
    }

    #[inline]
    unsafe fn drain_pending_params_rt(&self, pipeline: &mut DspPipeline) {
        if let Some(new_params) = unsafe { self.params_buf.try_read_rt() } {
            pipeline.set_params(new_params);
        }
    }

    #[inline]
    unsafe fn publish_state_rt(&self, pipeline: &DspPipeline) {
        self.latency_samples
            .store(pipeline.latency_samples() as u32, Ordering::Release);
        unsafe {
            self.telemetry_buf.write_rt(pipeline.telemetry());
        }
    }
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
            EngineTier::from_u32(tier),
        );
        let init_params = pipeline.params();
        let init_tel = pipeline.telemetry();
        let init_lat = pipeline.latency_samples() as u32;
        Box::into_raw(Box::new(BudsDspHandle {
            pipeline: UnsafeCell::new(pipeline),
            i16_in_scratch: UnsafeCell::new([0.0; I16_CHUNK_IN]),
            i16_out_scratch: UnsafeCell::new([0.0; I16_CHUNK_OUT_CAP]),
            params_buf: UiToRtTripleBuffer::new(init_params),
            telemetry_buf: RtToUiTripleBuffer::new(init_tel),
            latency_samples: AtomicU32::new(init_lat),
        }))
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

/// Reconfigures capture sample rate and engine tier (off-callback on BT HFP <-> LE Audio hot-swap).
/// Clears all STFT/resampler/delay overlap state without leaking.
/// Returns `BUDS_DSP_OK` (`0`) or `BUDS_DSP_FALLBACK_RNNOISE` (`1`) if external weights are absent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_reconfigure(
    handle: *mut BudsDspHandle,
    input_sample_rate_hz: u32,
    engine_tier: u32,
) -> i32 {
    if handle.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    if !is_supported_rate(input_sample_rate_hz) {
        return BUDS_DSP_ERR_INVALID_ARG;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null handle; lifecycle call invoked off-stream.
        let h = unsafe { &*handle };
        let pipeline = unsafe { &mut *h.pipeline.get() };
        unsafe { h.drain_pending_params_rt(pipeline) };
        let status = pipeline.reconfigure(input_sample_rate_hz, EngineTier::from_u32(engine_tier));
        unsafe { h.publish_state_rt(pipeline) };
        BudsDspHandle::status_to_ffi(status)
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Pushes a blittable parameter struct via lock-free triple buffer (never blocks the audio thread).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_set_params(
    handle: *const BudsDspHandle,
    params: *const BudsDspParamsC,
) -> i32 {
    if handle.is_null() || params.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Both pointers verified non-null; `params_buf` is lock-free relative to audio RT.
        let h = unsafe { &*handle };
        let p = unsafe { *params };
        if p.abi_version != BUDS_DSP_ABI_VERSION {
            return BUDS_DSP_ERR_ABI_MISMATCH;
        }
        h.params_buf.write_ui(p.into());
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Polls the latest 30 Hz telemetry snapshot via lock-free triple buffer (never blocks audio thread).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_get_telemetry(
    handle: *const BudsDspHandle,
    out_telemetry: *mut BudsDspTelemetryC,
) -> i32 {
    if handle.is_null() || out_telemetry.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Both pointers verified non-null; `telemetry_buf` is lock-free relative to audio RT.
        let h = unsafe { &*handle };
        let snap: BudsDspTelemetryC = h.telemetry_buf.read_ui().into();
        unsafe {
            *out_telemetry = snap;
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Returns the exact integer end-to-end latency in output samples (lock-free atomic load).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_get_latency_samples(handle: *const BudsDspHandle) -> u32 {
    if handle.is_null() {
        return 0;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null handle; single atomic load.
        let h = unsafe { &*handle };
        h.latency_samples.load(Ordering::Acquire)
    }))
    .unwrap_or(0)
}

/// Resets filter, resampler, STFT overlap, and delay-line state (off-callback).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_reset(handle: *mut BudsDspHandle) -> i32 {
    if handle.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null handle; off-stream lifecycle call.
        let h = unsafe { &*handle };
        let pipeline = unsafe { &mut *h.pipeline.get() };
        unsafe { h.drain_pending_params_rt(pipeline) };
        pipeline.reset();
        unsafe { h.publish_state_rt(pipeline) };
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Loads an external GTCRN `.onnx` model file from a UTF-8 path (call off real-time audio threads).
/// Returns `BUDS_DSP_OK` (`0`) on success, or explicit non-fatal `BUDS_DSP_FALLBACK_RNNOISE` (`1`)
/// after falling back cleanly to Tier 1 RNNoise if the weights or dynamic `onnxruntime` are missing.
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
        let h = unsafe { &*handle };
        let pipeline = unsafe { &mut *h.pipeline.get() };
        unsafe { h.drain_pending_params_rt(pipeline) };
        let status = pipeline.load_gtcrn_model(path_str);
        unsafe { h.publish_state_rt(pipeline) };
        BudsDspHandle::status_to_ffi(status)
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// External model-path loader hook for Tier 3 (`EngineTier::DeepFilterNet3Ll`, gated by `dfn3`).
/// Never bundles weights; returns `BUDS_DSP_FALLBACK_RNNOISE` (`1`) when unavailable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_load_dfn3_model(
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
        let h = unsafe { &*handle };
        let pipeline = unsafe { &mut *h.pipeline.get() };
        unsafe { h.drain_pending_params_rt(pipeline) };
        let status = pipeline.load_dfn3_model(path_str);
        unsafe { h.publish_state_rt(pipeline) };
        BudsDspHandle::status_to_ffi(status)
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Zero-allocation `i16` PCM processing entrypoint (Android `ENCODING_PCM_16BIT` Shizuku
/// `UserService` JNI path and offline FFI verification).
/// Pulls pending UI params and publishes telemetry wait-free via triple buffers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_dsp_process_i16(
    handle: *mut BudsDspHandle,
    input: *const i16,
    input_len: usize,
    output: *mut i16,
    output_cap: usize,
    out_written: *mut usize,
) -> i32 {
    if handle.is_null() || input.is_null() || output.is_null() || out_written.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Non-null pointers; called exclusively by the single audio/processing thread.
        let h = unsafe { &*handle };
        let pipeline = unsafe { &mut *h.pipeline.get() };
        let in_scratch = unsafe { &mut *h.i16_in_scratch.get() };
        let out_scratch = unsafe { &mut *h.i16_out_scratch.get() };

        unsafe { h.drain_pending_params_rt(pipeline) };

        let in_slice = unsafe { slice::from_raw_parts(input, input_len) };
        let out_slice = unsafe { slice::from_raw_parts_mut(output, output_cap) };

        const INV_I16: f32 = 1.0 / 32768.0;
        let mut total_written = 0usize;
        let mut offset = 0usize;

        while offset < in_slice.len() {
            let chunk = (in_slice.len() - offset).min(I16_CHUNK_IN);
            for i in 0..chunk {
                in_scratch[i] = (in_slice[offset + i] as f32) * INV_I16;
            }
            offset += chunk;

            let produced = pipeline.process(&in_scratch[..chunk], out_scratch);
            let remaining = out_slice.len().saturating_sub(total_written);
            let to_copy = produced.min(remaining);
            for i in 0..to_copy {
                let clamped = out_scratch[i].clamp(-1.0, 1.0);
                out_slice[total_written + i] = (clamped * 32767.0).round() as i16;
            }
            total_written += to_copy;
        }

        unsafe {
            *out_written = total_written;
            h.publish_state_rt(pipeline);
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Offline-only `f32` processing entrypoint for automated FFI verification tests and Tier-0 file export.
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
        // SAFETY: Non-null pointers; called exclusively by the single audio/processing thread.
        let h = unsafe { &*handle };
        let pipeline = unsafe { &mut *h.pipeline.get() };
        unsafe { h.drain_pending_params_rt(pipeline) };

        let in_slice = unsafe { slice::from_raw_parts(input, input_len) };
        let out_slice = unsafe { slice::from_raw_parts_mut(output, output_cap) };
        let written = pipeline.process(in_slice, out_slice);

        unsafe {
            *out_written = written;
            h.publish_state_rt(pipeline);
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Android JNI feature marker verified by `cargo check -p dsp-ffi --features android-jni`.
/// Full JNI `Java_*` bindings for the Shizuku `UserService` (`ENCODING_PCM_16BIT`) are wired in
/// Phase 4 on top of `buds_dsp_process_i16`, `buds_dsp_reconfigure`, and the lock-free triple buffers.
#[cfg(feature = "android-jni")]
pub mod android_jni {
    use super::BUDS_DSP_ABI_VERSION;

    /// Returns the ABI version exposed to Android Shizuku `UserService` JNI callers.
    #[unsafe(no_mangle)]
    pub extern "C" fn buds_dsp_android_jni_abi_version() -> u32 {
        BUDS_DSP_ABI_VERSION
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::thread;

    fn default_params_c(strength: f32) -> BudsDspParamsC {
        let band = BudsDspEqBandC {
            freq_hz: 1000.0,
            q: 1.0,
            gain_db: 0.0,
            enabled: 0,
            _pad: [0; 3],
        };
        BudsDspParamsC {
            abi_version: BUDS_DSP_ABI_VERSION,
            bypass: 0,
            monitor_residual: 0,
            hpf_enabled: 1,
            eq_enabled: 0,
            suppression_strength: strength,
            makeup_gain_db: 0.0,
            gate: BudsDspGateParamsC {
                enabled: 0,
                _pad: [0; 3],
                open_threshold_db: -42.0,
                close_threshold_db: -48.0,
                hold_ms: 80.0,
                release_ms: 120.0,
                floor_db: -40.0,
            },
            eq_bands: [band; 5],
            tier: 0,
        }
    }

    fn zero_telemetry_c() -> BudsDspTelemetryC {
        BudsDspTelemetryC {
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
        }
    }

    #[test]
    fn ffi_lifecycle_reconfigure_i16_and_fallbacks_behave_safely() {
        assert_eq!(buds_dsp_abi_version(), BUDS_DSP_ABI_VERSION);
        unsafe {
            assert_eq!(
                buds_dsp_set_params(core::ptr::null(), core::ptr::null()),
                BUDS_DSP_ERR_NULL_PTR
            );
            assert_eq!(buds_dsp_get_latency_samples(core::ptr::null()), 0);
            assert_eq!(
                buds_dsp_reconfigure(core::ptr::null_mut(), 48_000, 0),
                BUDS_DSP_ERR_NULL_PTR
            );
            buds_dsp_destroy(core::ptr::null_mut());

            let h = buds_dsp_create(48_000, 48_000, 0);
            assert!(!h.is_null());
            assert_eq!(buds_dsp_get_latency_samples(h), 480);

            // Reconfigure 48 kHz -> 16 kHz RNNoise (HFP hot-swap)
            assert_eq!(buds_dsp_reconfigure(h, 16_000, 0), BUDS_DSP_OK);
            let mut tel = zero_telemetry_c();
            assert_eq!(buds_dsp_get_telemetry(h, &mut tel), BUDS_DSP_OK);
            assert_eq!(tel.input_sample_rate_hz, 16_000);
            assert_eq!(tel.active_tier, EngineTier::Rnnoise as u32);
            assert_eq!(buds_dsp_get_latency_samples(h), tel.latency_samples);

            // Requesting GTCRN without loaded weights returns explicit non-fatal fallback to RNNoise
            assert_eq!(
                buds_dsp_reconfigure(h, 16_000, EngineTier::Gtcrn as u32),
                BUDS_DSP_FALLBACK_RNNOISE
            );
            assert_eq!(buds_dsp_get_telemetry(h, &mut tel), BUDS_DSP_OK);
            assert_eq!(tel.active_tier, EngineTier::Rnnoise as u32);

            // Missing GTCRN model file returns explicit non-fatal fallback to RNNoise
            let missing = b"missing_gtcrn_model.onnx";
            assert_eq!(
                buds_dsp_load_gtcrn_model(h, missing.as_ptr(), missing.len()),
                BUDS_DSP_FALLBACK_RNNOISE
            );

            // Tier 3 DFN3 loader hook returns explicit non-fatal fallback to RNNoise
            let missing_dfn3 = b"missing_dfn3_ll.tar.gz";
            assert_eq!(
                buds_dsp_load_dfn3_model(h, missing_dfn3.as_ptr(), missing_dfn3.len()),
                BUDS_DSP_FALLBACK_RNNOISE
            );

            // Process i16 PCM round-trip at 48 kHz
            assert_eq!(buds_dsp_reconfigure(h, 48_000, 0), BUDS_DSP_OK);
            let in_i16: Vec<i16> = (0..480 * 4)
                .map(|i| {
                    let s = 0.35 * (2.0 * core::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin();
                    (s * 32767.0) as i16
                })
                .collect();
            let mut out_i16 = vec![0i16; in_i16.len()];
            let mut written = 0usize;
            assert_eq!(
                buds_dsp_process_i16(
                    h,
                    in_i16.as_ptr(),
                    in_i16.len(),
                    out_i16.as_mut_ptr(),
                    out_i16.len(),
                    &mut written,
                ),
                BUDS_DSP_OK
            );
            assert_eq!(written, in_i16.len());
            assert_eq!(buds_dsp_get_telemetry(h, &mut tel), BUDS_DSP_OK);
            assert!(tel.input_peak_dbfs > -20.0);

            buds_dsp_destroy(h);
        }
    }

    #[test]
    fn lock_free_ui_params_and_telemetry_never_block_audio_thread() {
        let h = buds_dsp_create(48_000, 48_000, 0);
        assert!(!h.is_null());
        let handle_addr = h as usize;
        let stop = Arc::new(AtomicBool::new(false));

        let stop_ui_w = Arc::clone(&stop);
        let ui_writer = thread::spawn(move || {
            let ptr = handle_addr as *const BudsDspHandle;
            let mut i = 0u32;
            while !stop_ui_w.load(Ordering::Relaxed) {
                let p = default_params_c((i % 101) as f32 / 100.0);
                let rc = unsafe { buds_dsp_set_params(ptr, &p) };
                assert_eq!(rc, BUDS_DSP_OK);
                i = i.wrapping_add(1);
            }
        });

        let stop_ui_r = Arc::clone(&stop);
        let ui_reader = thread::spawn(move || {
            let ptr = handle_addr as *const BudsDspHandle;
            let mut tel = zero_telemetry_c();
            while !stop_ui_r.load(Ordering::Relaxed) {
                let rc = unsafe { buds_dsp_get_telemetry(ptr, &mut tel) };
                assert_eq!(rc, BUDS_DSP_OK);
                assert_eq!(tel.abi_version, BUDS_DSP_ABI_VERSION);
                assert_eq!(tel.output_sample_rate_hz, 48_000);
                let lat = unsafe { buds_dsp_get_latency_samples(ptr) };
                assert_eq!(lat, 480);
            }
        });

        // Audio thread runs 60 consecutive 10 ms i16 frames concurrently with UI reads/writes.
        let in_i16: Vec<i16> = (0..480)
            .map(|i| ((2.0 * core::f32::consts::PI * 600.0 * i as f32 / 48_000.0).sin() * 8000.0) as i16)
            .collect();
        let mut out_i16 = vec![0i16; 480];
        for _ in 0..60 {
            let mut written = 0usize;
            let rc = unsafe {
                buds_dsp_process_i16(
                    h,
                    in_i16.as_ptr(),
                    in_i16.len(),
                    out_i16.as_mut_ptr(),
                    out_i16.len(),
                    &mut written,
                )
            };
            assert_eq!(rc, BUDS_DSP_OK);
            assert_eq!(written, 480);
        }

        stop.store(true, Ordering::Relaxed);
        ui_writer.join().unwrap();
        ui_reader.join().unwrap();
        unsafe { buds_dsp_destroy(h) };
    }
}
