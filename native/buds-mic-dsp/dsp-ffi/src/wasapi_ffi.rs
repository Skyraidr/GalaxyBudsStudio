//! Panic-safe Windows WASAPI engine C ABI exports (`feature = "win-wasapi"`, Windows only).
//!
//! Zero PCM crosses this FFI boundary: Rust owns the MMCSS `Pro Audio` capture + DSP +
//! continuously-alive virtual-mic render threads inside `buds_mic_dsp.dll`. C# only enumerates
//! endpoints, starts/stops the engine, pushes lock-free parameter structs, and polls 30 Hz telemetry.

#![cfg(all(windows, feature = "win-wasapi"))]

use core::mem::size_of;
use core::panic::AssertUnwindSafe;
use core::slice;
use std::panic::catch_unwind;
use std::path::PathBuf;

use dsp_core::{DspParams, EngineTier, PipelineStatus};
use dsp_win_wasapi::{enumerate_endpoints, WasapiEngine, WasapiStatus};

use crate::{
    BudsDspParamsC, BudsDspTelemetryC, BUDS_DSP_ABI_VERSION, BUDS_DSP_ERR_ABI_MISMATCH,
    BUDS_DSP_ERR_INVALID_ARG, BUDS_DSP_ERR_NULL_PTR, BUDS_DSP_ERR_PANIC, BUDS_DSP_FALLBACK_RNNOISE,
    BUDS_DSP_OK,
};

pub const BUDS_ENDPOINT_ID_CAP: usize = 160;
pub const BUDS_ENDPOINT_NAME_CAP: usize = 160;

/// Alias for 30 Hz meter/FFT telemetry snapshot returned by the WASAPI engine (`296 bytes`).
pub type BudsMeterSnapshotC = BudsDspTelemetryC;

/// Blittable fixed-size WASAPI endpoint descriptor (`344 bytes`, zero heap pointers).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BudsWasapiEndpointC {
    pub abi_version: u32,
    pub direction: u32,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub is_default: u8,
    pub is_galaxy_buds: u8,
    pub is_virtual_cable: u8,
    pub sysfx_enabled: u8,
    pub id_len: u16,
    pub name_len: u16,
    pub _pad: u16,
    pub id_utf8: [u8; BUDS_ENDPOINT_ID_CAP],
    pub name_utf8: [u8; BUDS_ENDPOINT_NAME_CAP],
}

/// Blittable atomic WASAPI hot-swap & conflict HUD status snapshot (`36 bytes`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudsWasapiStatusC {
    pub abi_version: u32,
    pub engine_state: u32,
    pub active_sample_rate_hz: u32,
    pub bt_profile_kind: u32,
    pub hotswap_count: u32,
    pub underrun_count: u32,
    pub active_tier: u32,
    pub sysfx_warning_active: u8,
    pub capture_active: u8,
    pub render_active: u8,
    pub monitor_active: u8,
    pub fallback_to_rnnoise: u8,
    pub default_render_is_virtual_cable: u8,
    pub _pad: [u8; 2],
}

const _: () = assert!(size_of::<BudsWasapiEndpointC>() == 344);
const _: () = assert!(size_of::<BudsWasapiStatusC>() == 36);
const _: () = assert!(size_of::<BudsMeterSnapshotC>() == 296);

impl From<WasapiStatus> for BudsWasapiStatusC {
    fn from(s: WasapiStatus) -> Self {
        Self {
            abi_version: BUDS_DSP_ABI_VERSION,
            engine_state: s.engine_state as u32,
            active_sample_rate_hz: s.active_sample_rate_hz,
            bt_profile_kind: s.bt_profile_kind as u32,
            hotswap_count: s.hotswap_count,
            underrun_count: s.underrun_count,
            active_tier: s.active_tier,
            sysfx_warning_active: u8::from(s.sysfx_warning_active),
            capture_active: u8::from(s.capture_active),
            render_active: u8::from(s.render_active),
            monitor_active: u8::from(s.monitor_active),
            fallback_to_rnnoise: u8::from(s.fallback_to_rnnoise),
            default_render_is_virtual_cable: u8::from(s.default_render_is_virtual_cable),
            _pad: [0; 2],
        }
    }
}

/// Opaque native handle owning a `WasapiEngine` instance.
pub struct BudsWasapiEngineHandle {
    engine: WasapiEngine,
}

fn copy_utf8_clamped<const N: usize>(src: &str, dst: &mut [u8; N]) -> u16 {
    dst.fill(0);
    let mut len = src.len().min(N);
    while len > 0 && !src.is_char_boundary(len) {
        len -= 1;
    }
    dst[..len].copy_from_slice(&src.as_bytes()[..len]);
    len as u16
}

unsafe fn parse_optional_utf8(ptr: *const u8, len: usize) -> Result<Option<String>, i32> {
    if ptr.is_null() || len == 0 {
        return Ok(None);
    }
    if len > 4096 {
        return Err(BUDS_DSP_ERR_INVALID_ARG);
    }
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    let Ok(s) = core::str::from_utf8(bytes) else {
        return Err(BUDS_DSP_ERR_INVALID_ARG);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_owned()))
    }
}

/// Enumerates active Windows WASAPI capture & render endpoints.
///
/// If `out_devices` is non-null and `capacity > 0`, writes up to `capacity` entries into
/// `out_devices`. Always writes total endpoint count into `*out_count` and sets
/// `*out_default_render_is_virtual` (if non-null) to `1` when Windows default playback device
/// is currently a virtual audio cable (e.g. VB-Cable `CABLE Input`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_enumerate_devices(
    out_devices: *mut BudsWasapiEndpointC,
    capacity: usize,
    out_count: *mut usize,
    out_default_render_is_virtual: *mut u8,
) -> i32 {
    if out_count.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let scan = enumerate_endpoints();
        let total = scan.endpoints.len();
        unsafe {
            *out_count = total;
            if !out_default_render_is_virtual.is_null() {
                *out_default_render_is_virtual = u8::from(scan.default_render_is_virtual_cable);
            }
        }
        if !out_devices.is_null() && capacity > 0 {
            let out_slice = unsafe { slice::from_raw_parts_mut(out_devices, capacity) };
            for (dst, ep) in out_slice.iter_mut().zip(scan.endpoints.iter()) {
                let mut id_buf = [0u8; BUDS_ENDPOINT_ID_CAP];
                let mut name_buf = [0u8; BUDS_ENDPOINT_NAME_CAP];
                let id_len = copy_utf8_clamped(&ep.id, &mut id_buf);
                let name_len = copy_utf8_clamped(&ep.friendly_name, &mut name_buf);
                *dst = BudsWasapiEndpointC {
                    abi_version: BUDS_DSP_ABI_VERSION,
                    direction: ep.direction as u32,
                    sample_rate_hz: ep.sample_rate_hz,
                    channels: ep.channels,
                    is_default: u8::from(ep.is_default),
                    is_galaxy_buds: u8::from(ep.is_galaxy_buds),
                    is_virtual_cable: u8::from(ep.is_virtual_cable),
                    sysfx_enabled: u8::from(ep.sysfx_enabled),
                    id_len,
                    name_len,
                    _pad: 0,
                    id_utf8: id_buf,
                    name_utf8: name_buf,
                };
            }
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Allocates a new Windows WASAPI audio engine handle.
#[unsafe(no_mangle)]
pub extern "C" fn buds_wasapi_engine_create() -> *mut BudsWasapiEngineHandle {
    catch_unwind(|| {
        Box::into_raw(Box::new(BudsWasapiEngineHandle {
            engine: WasapiEngine::new(),
        }))
    })
    .unwrap_or(core::ptr::null_mut())
}

/// Stops and frees a `BudsWasapiEngineHandle`. Safe to call with null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_engine_destroy(handle: *mut BudsWasapiEngineHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(handle) });
    }));
}

/// Starts the WASAPI capture + DSP + continuously-alive virtual-mic render threads.
/// Passing null/0-length for an endpoint ID auto-selects Galaxy Buds (capture) / VB-Cable (render)
/// or disables optional local monitor playback (`monitor_id`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_engine_start(
    handle: *mut BudsWasapiEngineHandle,
    capture_id_utf8: *const u8,
    capture_id_len: usize,
    render_id_utf8: *const u8,
    render_id_len: usize,
    monitor_id_utf8: *const u8,
    monitor_id_len: usize,
) -> i32 {
    if handle.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let cap_id = match unsafe { parse_optional_utf8(capture_id_utf8, capture_id_len) } {
            Ok(v) => v,
            Err(rc) => return rc,
        };
        let ren_id = match unsafe { parse_optional_utf8(render_id_utf8, render_id_len) } {
            Ok(v) => v,
            Err(rc) => return rc,
        };
        let mon_id = match unsafe { parse_optional_utf8(monitor_id_utf8, monitor_id_len) } {
            Ok(v) => v,
            Err(rc) => return rc,
        };

        let h = unsafe { &mut *handle };
        match h.engine.start(cap_id, ren_id, mon_id) {
            Ok(()) => BUDS_DSP_OK,
            Err(_) => BUDS_DSP_ERR_INVALID_ARG,
        }
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Stops all WASAPI audio threads cleanly.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_engine_stop(handle: *mut BudsWasapiEngineHandle) -> i32 {
    if handle.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let h = unsafe { &mut *handle };
        h.engine.stop();
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Pushes a blittable parameter struct via lock-free triple buffer (never blocks audio threads).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_engine_set_params(
    handle: *const BudsWasapiEngineHandle,
    params: *const BudsDspParamsC,
) -> i32 {
    if handle.is_null() || params.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let h = unsafe { &*handle };
        let p = unsafe { *params };
        if p.abi_version != BUDS_DSP_ABI_VERSION {
            return BUDS_DSP_ERR_ABI_MISMATCH;
        }
        let tier = EngineTier::from_u32(p.tier);
        let dsp_params: DspParams = p.into();
        h.engine.set_params(dsp_params, tier);
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Queues an external GTCRN `.onnx` model path on the WASAPI engine.
/// Returns `BUDS_DSP_OK` (`0`) if staged or `BUDS_DSP_FALLBACK_RNNOISE` (`1`) if missing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_engine_load_gtcrn_model(
    handle: *const BudsWasapiEngineHandle,
    model_path_utf8: *const u8,
    path_len: usize,
) -> i32 {
    if handle.is_null() || model_path_utf8.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    if path_len == 0 || path_len > 4096 {
        return BUDS_DSP_ERR_INVALID_ARG;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let bytes = unsafe { slice::from_raw_parts(model_path_utf8, path_len) };
        let Ok(s) = core::str::from_utf8(bytes) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let h = unsafe { &*handle };
        match h.engine.load_gtcrn_model(PathBuf::from(s)) {
            PipelineStatus::Ok => BUDS_DSP_OK,
            PipelineStatus::FallbackToRnnoise => BUDS_DSP_FALLBACK_RNNOISE,
        }
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Polls the latest 30 Hz meter & 32-band dual FFT snapshot (lock-free, never blocks RT audio).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_engine_get_telemetry(
    handle: *const BudsWasapiEngineHandle,
    out_snapshot: *mut BudsMeterSnapshotC,
) -> i32 {
    if handle.is_null() || out_snapshot.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let h = unsafe { &*handle };
        let snap: BudsMeterSnapshotC = h.engine.telemetry().into();
        unsafe {
            *out_snapshot = snap;
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// Polls atomic WASAPI hot-swap & double-denoise status counters (lock-free, never blocks RT audio).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buds_wasapi_engine_get_status(
    handle: *const BudsWasapiEngineHandle,
    out_status: *mut BudsWasapiStatusC,
) -> i32 {
    if handle.is_null() || out_status.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let h = unsafe { &*handle };
        let st: BudsWasapiStatusC = h.engine.status().into();
        unsafe {
            *out_status = st;
        }
        BUDS_DSP_OK
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasapi_ffi_create_enumerate_status_and_destroy_work_safely() {
        unsafe {
            assert_eq!(
                buds_wasapi_engine_start(
                    core::ptr::null_mut(),
                    core::ptr::null(),
                    0,
                    core::ptr::null(),
                    0,
                    core::ptr::null(),
                    0,
                ),
                BUDS_DSP_ERR_NULL_PTR
            );

            let mut count = 0usize;
            let mut def_virtual = 0u8;
            let mut buf = [BudsWasapiEndpointC {
                abi_version: 0,
                direction: 0,
                sample_rate_hz: 0,
                channels: 0,
                is_default: 0,
                is_galaxy_buds: 0,
                is_virtual_cable: 0,
                sysfx_enabled: 0,
                id_len: 0,
                name_len: 0,
                _pad: 0,
                id_utf8: [0; BUDS_ENDPOINT_ID_CAP],
                name_utf8: [0; BUDS_ENDPOINT_NAME_CAP],
            }; 32];
            assert_eq!(
                buds_wasapi_enumerate_devices(
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut count,
                    &mut def_virtual,
                ),
                BUDS_DSP_OK
            );

            let h = buds_wasapi_engine_create();
            assert!(!h.is_null());

            let mut status = BudsWasapiStatusC {
                abi_version: 0,
                engine_state: 99,
                active_sample_rate_hz: 0,
                bt_profile_kind: 0,
                hotswap_count: 0,
                underrun_count: 0,
                active_tier: 0,
                sysfx_warning_active: 0,
                capture_active: 0,
                render_active: 0,
                monitor_active: 0,
                fallback_to_rnnoise: 0,
                default_render_is_virtual_cable: 0,
                _pad: [0; 2],
            };
            assert_eq!(buds_wasapi_engine_get_status(h, &mut status), BUDS_DSP_OK);
            assert_eq!(status.abi_version, BUDS_DSP_ABI_VERSION);
            assert_eq!(status.engine_state, 0); // Stopped

            let missing = b"missing_gtcrn.onnx";
            assert_eq!(
                buds_wasapi_engine_load_gtcrn_model(h, missing.as_ptr(), missing.len()),
                BUDS_DSP_FALLBACK_RNNOISE
            );

            // Existing corrupt/dummy .onnx file must ALSO return explicit FallbackToRnnoise
            // synchronously (proving ONNX load ran off-thread rather than blindly checking exists()).
            let tmp_path = std::env::temp_dir().join("buds_wasapi_dummy_gtcrn.onnx");
            std::fs::write(&tmp_path, b"not-a-valid-onnx-graph").unwrap();
            let tmp_str = tmp_path.to_string_lossy();
            let rc_dummy = buds_wasapi_engine_load_gtcrn_model(
                h,
                tmp_str.as_bytes().as_ptr(),
                tmp_str.len(),
            );
            let _ = std::fs::remove_file(&tmp_path);
            assert_eq!(rc_dummy, BUDS_DSP_FALLBACK_RNNOISE);

            assert_eq!(buds_wasapi_engine_stop(h), BUDS_DSP_OK);
            buds_wasapi_engine_destroy(h);
        }
    }
}
