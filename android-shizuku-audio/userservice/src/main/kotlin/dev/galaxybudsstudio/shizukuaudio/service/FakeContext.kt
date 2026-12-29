package dev.galaxybudsstudio.shizukuaudio.service

import android.annotation.SuppressLint
import android.content.AttributionSource
import android.content.Context
import android.content.ContextWrapper
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.os.Build
import android.os.Process
import android.util.Log

/**
 * Shell-attributed `ContextWrapper` for Shizuku `UserService` (UID 2000) across Android 13–17.
 *
 * On Android 13+ (especially One UI, Vivo OriginOS, and AOSP Android 14–16), `AudioRecord`,
 * `AudioTrack`, and `AudioPolicy` validate that `Context.getOpPackageName()` and
 * `AttributionSource` match the calling process UID (`Process.SHELL_UID = 2000` -> `com.android.shell`).
 */
class FakeContext(base: Context) : ContextWrapper(base) {
    companion object {
        const val SHELL_PACKAGE: String = "com.android.shell"
        const val SHELL_UID: Int = Process.SHELL_UID // 2000
    }

    override fun getPackageName(): String = SHELL_PACKAGE

    override fun getOpPackageName(): String = SHELL_PACKAGE

    override fun getAttributionTag(): String? = null

    override fun getAttributionSource(): AttributionSource {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            return AttributionSource.Builder(SHELL_UID)
                .setPackageName(SHELL_PACKAGE)
                .build()
        }
        return super.getAttributionSource()
    }

    override fun getDeviceId(): Int {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            Context.DEVICE_ID_DEFAULT
        } else {
            0
        }
    }

    override fun getApplicationContext(): Context = this
}

/**
 * Cross-OEM `AudioRecord` factory enforcing `ENCODING_PCM_16BIT` with a reflective fallback for
 * Android 14–16 OEM builds where `AudioRecord.Builder.setContext(...).build()` throws
 * `NullPointerException` or `UnsupportedOperationException` under UID 2000.
 */
object ReflectiveAudioRecordFactory {
    private const val TAG = "BudsAudioRecordFactory"

    @SuppressLint("MissingPermission")
    fun createPcm16Record(
        fakeContext: FakeContext,
        audioSource: Int,
        sampleRateHz: Int,
        bufferBytes: Int
    ): AudioRecord {
        val format = AudioFormat.Builder()
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setSampleRate(sampleRateHz)
            .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
            .build()

        // Primary path: standard AudioRecord.Builder + setContext(fakeContext) (API 31+)
        try {
            val builder = AudioRecord.Builder()
                .setAudioSource(audioSource)
                .setAudioFormat(format)
                .setBufferSizeInBytes(bufferBytes)

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
                audioSource != android.media.MediaRecorder.AudioSource.VOICE_UPLINK &&
                audioSource != android.media.MediaRecorder.AudioSource.VOICE_DOWNLINK &&
                audioSource != android.media.MediaRecorder.AudioSource.VOICE_CALL &&
                audioSource != android.media.MediaRecorder.AudioSource.REMOTE_SUBMIX
            ) {
                // VOICE_COMMUNICATION defaults to privacySensitive=true; virtual sources
                // (VOICE_UPLINK, etc.) forbid calling setPrivacySensitive(...) at all.
                builder.setPrivacySensitive(false)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                builder.setContext(fakeContext)
            }
            val rec = builder.build()
            if (rec.state == AudioRecord.STATE_INITIALIZED) {
                return rec
            }
            rec.release()
        } catch (ex: Throwable) {
            Log.w(TAG, "Primary AudioRecord.Builder failed on OEM HAL (${ex.javaClass.simpleName}): ${ex.message}; trying reflective fallback")
        }

        // Reflective fallback for Android 14-16 OEM builds (Vivo/Samsung/AOSP shell UID quirks)
        try {
            val attrs = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_UNKNOWN)
                .build()
            val setCapturePreset = AudioAttributes.Builder::class.java.getMethod(
                "setInternalCapturePreset",
                Int::class.javaPrimitiveType
            )
            val attrBuilder = AudioAttributes.Builder()
            setCapturePreset.invoke(attrBuilder, audioSource)
            val captureAttrs = attrBuilder.build()

            val ctor = AudioRecord::class.java.getDeclaredConstructor(
                AudioAttributes::class.java,
                AudioFormat::class.java,
                Int::class.javaPrimitiveType,
                Int::class.javaPrimitiveType
            )
            ctor.isAccessible = true
            val rec = ctor.newInstance(captureAttrs, format, bufferBytes, 0)
            if (rec.state == AudioRecord.STATE_INITIALIZED) {
                return rec
            }
            rec.release()
            val _unused = attrs
        } catch (ex: Throwable) {
            Log.w(TAG, "Reflective AudioRecord(AudioAttributes,...) fallback failed: ${ex.message}")
        }

        // Final legacy constructor fallback (strictly ENCODING_PCM_16BIT)
        val fallback = AudioRecord(
            audioSource,
            sampleRateHz,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
            bufferBytes
        )
        if (fallback.state != AudioRecord.STATE_INITIALIZED) {
            fallback.release()
            throw IllegalStateException("Unable to initialize PCM16 AudioRecord for source=$audioSource sr=$sampleRateHz")
        }
        return fallback
    }
}
