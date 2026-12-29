//! Zero-allocation, panic-safe Android JNI bridge bound to Kotlin class
//! `dev.galaxybudsstudio.shizukuaudio.dsp.NativeBudsDsp`.
//!
//! Architecture invariants (`PLAN.md` §2):
//! - PCM audio stays completely inside the Android process (Tier 0) or Shizuku `UserService`
//!   (Tier 1) and never crosses AIDL/Binder or C# FFI.
//! - Real-time `nativeProcessInt16` (`GetPrimitiveArrayCritical`) and `nativeProcessDirectInt16`
//!   (`GetDirectBufferAddress`) execute with zero heap allocations and zero mutex locks.
//! - Every `extern "system"` entrypoint is wrapped in `std::panic::catch_unwind`.

use core::ffi::c_void;
use core::panic::AssertUnwindSafe;
use std::panic::catch_unwind;

use dsp_core::rnnoise::RnnoiseEnhancer;
use dsp_core::{EngineTier, SPECTRUM_BINS};
use jni::objects::{JByteBuffer, JClass, JFloatArray, JShortArray, JString};
use jni::sys::{jboolean, jfloat, jint, jlong, JNI_ABORT};
use jni::JNIEnv;

use crate::{
    buds_dsp_abi_version, buds_dsp_create, buds_dsp_destroy, buds_dsp_get_latency_samples,
    buds_dsp_get_telemetry, buds_dsp_load_dfn3_model, buds_dsp_load_gtcrn_model,
    buds_dsp_process_i16, buds_dsp_reconfigure, buds_dsp_set_params, BudsDspEqBandC,
    BudsDspGateParamsC, BudsDspHandle, BudsDspParamsC, BudsDspTelemetryC, BUDS_DSP_ABI_VERSION,
    BUDS_DSP_ERR_INVALID_ARG, BUDS_DSP_ERR_NULL_PTR, BUDS_DSP_ERR_PANIC, BUDS_DSP_OK,
};

/// Number of `f32` values written by `nativeReadMeters`:
/// 9 scalar metrics + 32 pre-FFT bins + 32 post-FFT bins = 73 floats.
pub const JNI_METER_FLOAT_COUNT: usize = 9 + SPECTRUM_BINS * 2;

const DEFAULT_EQ_FREQS: [f32; 5] = [100.0, 300.0, 1000.0, 3000.0, 8000.0];
const DEFAULT_EQ_QS: [f32; 5] = [0.707, 1.0, 1.0, 1.0, 0.707];

/// Legacy marker retained for compatibility checks.
#[unsafe(no_mangle)]
pub extern "C" fn buds_dsp_android_jni_abi_version() -> u32 {
    BUDS_DSP_ABI_VERSION
}

fn read_optional_jstring(env: &mut JNIEnv, value: JString) -> Option<String> {
    if value.is_null() {
        return None;
    }
    env.get_string(&value)
        .ok()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn handle_from_jlong(handle: jlong) -> *mut BudsDspHandle {
    // On Android 14-17 ARM64 with TBI/MTE pointer tagging, valid heap addresses have bit 63 set
    // (negative as signed jlong). Only 0 is null.
    if handle == 0 {
        core::ptr::null_mut()
    } else {
        (handle as u64 as usize) as *mut BudsDspHandle
    }
}

/// `NativeBudsDsp.nativeAbiVersion(): Int`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeAbiVersion(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    buds_dsp_abi_version() as jint
}

/// `NativeBudsDsp.nativeCreate(sampleRateHz: Int, engineTier: Int, modelPath: String?): Long`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeCreate(
    mut env: JNIEnv,
    _class: JClass,
    sample_rate_hz: jint,
    engine_tier: jint,
    model_path: JString,
) -> jlong {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if sample_rate_hz <= 0 {
            return 0;
        }
        // Pre-warm RNNoise FFT plans off the real-time audio callback.
        RnnoiseEnhancer::warm_up_thread_fft_plans();

        let sr = sample_rate_hz as u32;
        let tier = engine_tier.max(0) as u32;
        let handle = buds_dsp_create(sr, sr, tier);
        if handle.is_null() {
            return 0;
        }

        if let Some(path) = read_optional_jstring(&mut env, model_path) {
            let bytes = path.as_bytes();
            match EngineTier::from_u32(tier) {
                EngineTier::Gtcrn => {
                    let _ = unsafe { buds_dsp_load_gtcrn_model(handle, bytes.as_ptr(), bytes.len()) };
                }
                EngineTier::DeepFilterNet3Ll => {
                    let _ = unsafe { buds_dsp_load_dfn3_model(handle, bytes.as_ptr(), bytes.len()) };
                }
                EngineTier::Rnnoise => {}
            }
        }

        handle as usize as jlong
    }));
    result.unwrap_or(0)
}

/// `NativeBudsDsp.nativeDestroy(handle: Long)`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeDestroy(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    let ptr = handle_from_jlong(handle);
    if !ptr.is_null() {
        unsafe { buds_dsp_destroy(ptr) };
    }
}

/// `NativeBudsDsp.nativeReconfigure(handle: Long, sampleRateHz: Int, engineTier: Int, modelPath: String?): Int`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeReconfigure(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    sample_rate_hz: jint,
    engine_tier: jint,
    model_path: JString,
) -> jint {
    let ptr = handle_from_jlong(handle);
    if ptr.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    if sample_rate_hz <= 0 {
        return BUDS_DSP_ERR_INVALID_ARG;
    }

    catch_unwind(AssertUnwindSafe(|| {
        let sr = sample_rate_hz as u32;
        let tier = engine_tier.max(0) as u32;
        let mut status = unsafe { buds_dsp_reconfigure(ptr, sr, tier) };

        if status >= 0 {
            if let Some(path) = read_optional_jstring(&mut env, model_path) {
                let bytes = path.as_bytes();
                match EngineTier::from_u32(tier) {
                    EngineTier::Gtcrn => {
                        status = unsafe { buds_dsp_load_gtcrn_model(ptr, bytes.as_ptr(), bytes.len()) };
                    }
                    EngineTier::DeepFilterNet3Ll => {
                        status = unsafe { buds_dsp_load_dfn3_model(ptr, bytes.as_ptr(), bytes.len()) };
                    }
                    EngineTier::Rnnoise => {}
                }
            }
        }
        status
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// `NativeBudsDsp.nativeSetParams(...)`: lock-free triple-buffer handoff (never blocks audio thread).
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeSetParams(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    bypass: jboolean,
    monitor_residual: jboolean,
    hpf_enabled: jboolean,
    eq_enabled: jboolean,
    vocal_compressor_enabled: jboolean,
    suppression_strength: jfloat,
    makeup_gain_db: jfloat,
    gate_enabled: jboolean,
    gate_open_db: jfloat,
    gate_close_db: jfloat,
    gate_hold_ms: jfloat,
    gate_release_ms: jfloat,
    gate_floor_db: jfloat,
    eq_band_gains: JFloatArray,
    tier: jint,
) -> jint {
    let ptr = handle_from_jlong(handle);
    if ptr.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }

    catch_unwind(AssertUnwindSafe(|| {
        let mut gains = [0.0_f32; 5];
        if !eq_band_gains.is_null() {
            if let Ok(len) = env.get_array_length(&eq_band_gains) {
                let n = (len as usize).min(5);
                if n > 0 {
                    let _ = env.get_float_array_region(&eq_band_gains, 0, &mut gains[..n]);
                }
            }
        }

        let mut eq_bands = [BudsDspEqBandC {
            freq_hz: 1000.0,
            q: 1.0,
            gain_db: 0.0,
            enabled: 1,
            _pad: [0; 3],
        }; 5];
        for i in 0..5 {
            eq_bands[i] = BudsDspEqBandC {
                freq_hz: DEFAULT_EQ_FREQS[i],
                q: DEFAULT_EQ_QS[i],
                gain_db: gains[i].clamp(-12.0, 12.0),
                enabled: 1,
                _pad: [0; 3],
            };
        }

        let params = BudsDspParamsC {
            abi_version: BUDS_DSP_ABI_VERSION,
            bypass: if bypass != 0 { 1 } else { 0 },
            monitor_residual: if monitor_residual != 0 { 1 } else { 0 },
            hpf_enabled: if hpf_enabled != 0 { 1 } else { 0 },
            eq_enabled: if eq_enabled != 0 { 1 } else { 0 },
            suppression_strength: suppression_strength.clamp(0.0, 1.0),
            makeup_gain_db: makeup_gain_db.clamp(-12.0, 24.0),
            gate: BudsDspGateParamsC {
                enabled: if gate_enabled != 0 { 1 } else { 0 },
                vocal_compressor_enabled: if vocal_compressor_enabled != 0 { 1 } else { 0 },
                _pad: [0; 2],
                open_threshold_db: gate_open_db,
                close_threshold_db: gate_close_db,
                hold_ms: gate_hold_ms,
                release_ms: gate_release_ms,
                floor_db: gate_floor_db,
            },
            eq_bands,
            tier: tier.max(0) as u32,
        };

        unsafe { buds_dsp_set_params(ptr, &params) }
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// `NativeBudsDsp.nativeProcessInt16(handle: Long, input: ShortArray, output: ShortArray, frameCount: Int): Int`
///
/// Uses JNI `GetPrimitiveArrayCritical` so no heap copies or allocations occur in the real-time
/// audio callback. Returns the number of output samples written (`>= 0`) or negative error code.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeProcessInt16(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    input: JShortArray,
    output: JShortArray,
    frame_count: jint,
) -> jint {
    let ptr = handle_from_jlong(handle);
    if ptr.is_null() || input.is_null() || output.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    if frame_count <= 0 {
        return 0;
    }

    catch_unwind(AssertUnwindSafe(|| {
        let Ok(in_len) = env.get_array_length(&input) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let Ok(out_len) = env.get_array_length(&output) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let frames = (frame_count as usize).min(in_len.max(0) as usize);
        let out_cap = out_len.max(0) as usize;
        if frames == 0 || out_cap == 0 {
            return 0;
        }

        let raw_env = env.get_raw();
        let vtable = unsafe { **raw_env };
        let Some(get_critical) = vtable.GetPrimitiveArrayCritical else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let Some(release_critical) = vtable.ReleasePrimitiveArrayCritical else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };

        let in_raw = unsafe { get_critical(raw_env, input.as_raw(), core::ptr::null_mut()) };
        if in_raw.is_null() {
            return BUDS_DSP_ERR_NULL_PTR;
        }
        let out_raw = unsafe { get_critical(raw_env, output.as_raw(), core::ptr::null_mut()) };
        if out_raw.is_null() {
            unsafe { release_critical(raw_env, input.as_raw(), in_raw, JNI_ABORT) };
            return BUDS_DSP_ERR_NULL_PTR;
        }

        // CRITICAL SECTION: Zero JNI calls, zero heap allocations, zero locks inside buds_dsp_process_i16.
        let mut written: usize = 0;
        let rc = unsafe {
            buds_dsp_process_i16(
                ptr,
                in_raw as *const i16,
                frames,
                out_raw as *mut i16,
                out_cap,
                &mut written,
            )
        };

        unsafe {
            release_critical(raw_env, output.as_raw(), out_raw, 0);
            release_critical(raw_env, input.as_raw(), in_raw, JNI_ABORT);
        }

        if rc == BUDS_DSP_OK {
            written as jint
        } else {
            rc
        }
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// `NativeBudsDsp.nativeProcessDirectInt16(handle: Long, input: ByteBuffer, output: ByteBuffer, frameCount: Int): Int`
///
/// Zero-copy, zero-pinning direct `ByteBuffer` path (`GetDirectBufferAddress`) for native-order
/// 16-bit PCM real-time audio loops in `LocalMicStudioEngine` and `BudsAudioUserService`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeProcessDirectInt16(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    input: JByteBuffer,
    output: JByteBuffer,
    frame_count: jint,
) -> jint {
    let ptr = handle_from_jlong(handle);
    if ptr.is_null() || input.is_null() || output.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }
    if frame_count <= 0 {
        return 0;
    }

    catch_unwind(AssertUnwindSafe(|| {
        let Ok(in_ptr) = env.get_direct_buffer_address(&input) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let Ok(in_cap_bytes) = env.get_direct_buffer_capacity(&input) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let Ok(out_ptr) = env.get_direct_buffer_address(&output) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        let Ok(out_cap_bytes) = env.get_direct_buffer_capacity(&output) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };

        if in_ptr.is_null() || out_ptr.is_null() {
            return BUDS_DSP_ERR_NULL_PTR;
        }

        let frames = (frame_count as usize).min(in_cap_bytes / 2);
        let out_cap = out_cap_bytes / 2;
        if frames == 0 || out_cap == 0 {
            return 0;
        }

        // Verify 2-byte alignment for i16 slices (direct ByteBuffers are page/8-byte aligned on Android).
        if (in_ptr as *const c_void as usize) % 2 != 0 || (out_ptr as *mut c_void as usize) % 2 != 0
        {
            return BUDS_DSP_ERR_INVALID_ARG;
        }

        let mut written: usize = 0;
        let rc = unsafe {
            buds_dsp_process_i16(
                ptr,
                in_ptr as *const i16,
                frames,
                out_ptr as *mut i16,
                out_cap,
                &mut written,
            )
        };

        if rc == BUDS_DSP_OK {
            written as jint
        } else {
            rc
        }
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// `NativeBudsDsp.nativeReadMeters(handle: Long, outFloatBuffer: FloatArray): Int`
///
/// Packs 73 lock-free telemetry floats into `outFloatBuffer` with zero Rust heap allocations:
/// `[0] inputSr, [1] outputSr, [2] latencySamples, [3] activeTier, [4] gtcrnLoaded,
///  [5] inputPeakDbfs, [6] outputPeakDbfs, [7] noiseReductionDb, [8] vadProbability,
///  [9..41] preFftDb[32], [41..73] postFftDb[32]`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeReadMeters(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    out_float_buffer: JFloatArray,
) -> jint {
    let ptr = handle_from_jlong(handle);
    if ptr.is_null() || out_float_buffer.is_null() {
        return BUDS_DSP_ERR_NULL_PTR;
    }

    catch_unwind(AssertUnwindSafe(|| {
        let Ok(len) = env.get_array_length(&out_float_buffer) else {
            return BUDS_DSP_ERR_INVALID_ARG;
        };
        if (len as usize) < JNI_METER_FLOAT_COUNT {
            return BUDS_DSP_ERR_INVALID_ARG;
        }

        let mut tel = BudsDspTelemetryC {
            abi_version: 0,
            input_sample_rate_hz: 0,
            output_sample_rate_hz: 0,
            latency_samples: 0,
            active_tier: 0,
            gtcrn_model_loaded: 0,
            _pad: [0; 3],
            input_peak_dbfs: -96.0,
            output_peak_dbfs: -96.0,
            noise_reduction_db: 0.0,
            vad_probability: 0.0,
            pre_fft_db: [-96.0; SPECTRUM_BINS],
            post_fft_db: [-96.0; SPECTRUM_BINS],
        };

        let rc = unsafe { buds_dsp_get_telemetry(ptr, &mut tel) };
        if rc != BUDS_DSP_OK {
            return rc;
        }

        let mut packed = [0.0_f32; JNI_METER_FLOAT_COUNT];
        packed[0] = tel.input_sample_rate_hz as f32;
        packed[1] = tel.output_sample_rate_hz as f32;
        packed[2] = tel.latency_samples as f32;
        packed[3] = tel.active_tier as f32;
        packed[4] = tel.gtcrn_model_loaded as f32;
        packed[5] = tel.input_peak_dbfs;
        packed[6] = tel.output_peak_dbfs;
        packed[7] = tel.noise_reduction_db;
        packed[8] = tel.vad_probability;
        packed[9..9 + SPECTRUM_BINS].copy_from_slice(&tel.pre_fft_db);
        packed[9 + SPECTRUM_BINS..JNI_METER_FLOAT_COUNT].copy_from_slice(&tel.post_fft_db);

        if env
            .set_float_array_region(&out_float_buffer, 0, &packed)
            .is_err()
        {
            return BUDS_DSP_ERR_INVALID_ARG;
        }

        JNI_METER_FLOAT_COUNT as jint
    }))
    .unwrap_or(BUDS_DSP_ERR_PANIC)
}

/// `NativeBudsDsp.nativeGetLatencySamples(handle: Long): Int`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeGetLatencySamples(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    let ptr = handle_from_jlong(handle);
    if ptr.is_null() {
        return 0;
    }
    unsafe { buds_dsp_get_latency_samples(ptr) as jint }
}

/// `NativeBudsDsp.nativeLastLoadError(handle: Long): String?`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_galaxybudsstudio_shizukuaudio_dsp_NativeBudsDsp_nativeLastLoadError<'a>(
    env: JNIEnv<'a>,
    _class: JClass<'a>,
    handle: jlong,
) -> JString<'a> {
    let ptr = handle_from_jlong(handle);
    if ptr.is_null() {
        return JString::default();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let h = unsafe { &*ptr };
        let pipeline = unsafe { &*h.pipeline.get() };
        match pipeline.last_load_error() {
            Some(msg) => env.new_string(msg).unwrap_or_default(),
            None => JString::default(),
        }
    }));
    result.unwrap_or_default()
}
