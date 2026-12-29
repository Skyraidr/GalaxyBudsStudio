package dev.galaxybudsstudio.shizukuaudio.dsp

import android.system.Os
import dalvik.system.BaseDexClassLoader
import java.nio.ByteBuffer

/**
 * Zero-allocation JNI bridge to `libbuds_mic_dsp.so` (`native/buds-mic-dsp/dsp-ffi/src/android_jni.rs`).
 *
 * Loaded directly in-process by BOTH:
 * - Tier 0 (`LocalMicStudioEngine` inside the Android host app, API 24+)
 * - Tier 1 (`BudsAudioUserService` inside Shizuku UID 2000, API 33+)
 *
 * PCM audio never crosses Binder/AIDL or C# FFI.
 */
object NativeBudsDsp {
    const val EXPECTED_ABI_VERSION: Int = 2
    const val METER_FLOAT_COUNT: Int = 73
    const val STATUS_OK: Int = 0
    const val STATUS_FALLBACK_RNNOISE: Int = 1

    @Volatile
    var isLibraryLoaded: Boolean = false
        private set

    @Volatile
    var loadError: String? = null
        private set

    @Volatile
    var isOnnxRuntimePreloaded: Boolean = false
        private set

    @Volatile
    var onnxRuntimeDylibPath: String? = null
        private set

    init {
        // Resolve the exact APK native lib path for `libonnxruntime.so` and export ORT_DYLIB_PATH
        // before loading `libbuds_mic_dsp.so`. Works in BOTH the host app and Shizuku UID 2000.
        try {
            val resolved = (NativeBudsDsp::class.java.classLoader as? BaseDexClassLoader)
                ?.findLibrary("onnxruntime")
            if (!resolved.isNullOrBlank()) {
                onnxRuntimeDylibPath = resolved
                Os.setenv("ORT_DYLIB_PATH", resolved, true)
            }
        } catch (_: Throwable) {
        }

        // Preload ONNX Runtime so Rust `ort` resolves immediately with zero linker namespace friction.
        try {
            System.loadLibrary("onnxruntime")
            isOnnxRuntimePreloaded = true
        } catch (_: Throwable) {
            isOnnxRuntimePreloaded = false
        }

        try {
            System.loadLibrary("buds_mic_dsp")
            isLibraryLoaded = true
        } catch (t: Throwable) {
            isLibraryLoaded = false
            loadError = t.message ?: t.javaClass.simpleName
        }
    }

    @JvmStatic
    external fun nativeAbiVersion(): Int

    @JvmStatic
    external fun nativeCreate(sampleRateHz: Int, engineTier: Int, modelPath: String?): Long

    @JvmStatic
    external fun nativeDestroy(handle: Long)

    @JvmStatic
    external fun nativeReconfigure(handle: Long, sampleRateHz: Int, engineTier: Int, modelPath: String?): Int

    @JvmStatic
    external fun nativeSetParams(
        handle: Long,
        bypass: Boolean,
        monitorResidual: Boolean,
        hpfEnabled: Boolean,
        eqEnabled: Boolean,
        vocalCompressorEnabled: Boolean,
        suppressionStrength: Float,
        makeupGainDb: Float,
        gateEnabled: Boolean,
        gateOpenDb: Float,
        gateCloseDb: Float,
        gateHoldMs: Float,
        gateReleaseMs: Float,
        gateFloorDb: Float,
        eqBandGains: FloatArray?,
        tier: Int
    ): Int

    /**
     * Zero-copy JNI `GetPrimitiveArrayCritical` path for 16-bit PCM frames.
     * Returns samples written (`>= 0`) or a negative error code.
     */
    @JvmStatic
    external fun nativeProcessInt16(handle: Long, input: ShortArray, output: ShortArray, frameCount: Int): Int

    /**
     * Zero-GC direct `ByteBuffer` (`GetDirectBufferAddress`) path for 16-bit PCM frames.
     * Returns samples written (`>= 0`) or a negative error code.
     */
    @JvmStatic
    external fun nativeProcessDirectInt16(handle: Long, input: ByteBuffer, output: ByteBuffer, frameCount: Int): Int

    /**
     * Reads lock-free 30 Hz telemetry snapshot into a 73-float array without allocations.
     */
    @JvmStatic
    external fun nativeReadMeters(handle: Long, outFloatBuffer: FloatArray): Int

    @JvmStatic
    external fun nativeGetLatencySamples(handle: Long): Int

    @JvmStatic
    external fun nativeLastLoadError(handle: Long): String?
}

data class DspParamPacket(
    val bypass: Boolean = false,
    val monitorResidual: Boolean = false,
    val hpfEnabled: Boolean = true,
    val eqEnabled: Boolean = false,
    val vocalCompressorEnabled: Boolean = false,
    val suppressionStrength: Float = 0.5f,
    val makeupGainDb: Float = 0.0f,
    val gateEnabled: Boolean = false,
    val gateOpenDb: Float = -42.0f,
    val gateCloseDb: Float = -48.0f,
    val gateHoldMs: Float = 80.0f,
    val gateReleaseMs: Float = 120.0f,
    val gateFloorDb: Float = -40.0f,
    val eqBandGains: FloatArray = FloatArray(5),
    val engineTier: Int = 0
) {
    fun applyTo(handle: Long): Int {
        if (handle == 0L || !NativeBudsDsp.isLibraryLoaded) return -1
        return NativeBudsDsp.nativeSetParams(
            handle = handle,
            bypass = bypass,
            monitorResidual = monitorResidual,
            hpfEnabled = hpfEnabled,
            eqEnabled = eqEnabled,
            vocalCompressorEnabled = vocalCompressorEnabled,
            suppressionStrength = suppressionStrength.coerceIn(0f, 1f),
            makeupGainDb = makeupGainDb.coerceIn(-12f, 24f),
            gateEnabled = gateEnabled,
            gateOpenDb = gateOpenDb,
            gateCloseDb = gateCloseDb,
            gateHoldMs = gateHoldMs,
            gateReleaseMs = gateReleaseMs,
            gateFloorDb = gateFloorDb,
            eqBandGains = eqBandGains,
            tier = engineTier
        )
    }
}
