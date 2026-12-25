package dev.galaxybudsstudio.shizukuaudio.client

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import rikka.shizuku.Shizuku

enum class ShizukuRuntimeState(val code: Int) {
    NOT_INSTALLED(0),
    NOT_RUNNING(1),
    PERMISSION_DENIED(2),
    READY(3)
}

enum class AndroidOemFamily(val code: Int) {
    SAMSUNG(0),
    PIXEL_AOSP(1),
    OTHER_OEM(2)
}

/**
 * Runtime Android capability & OEM detector spanning `minSdk 24` (Android 7.0) through
 * Android 17 (API 37).
 *
 * Guarantees graceful degradation:
 * - API 24–30: Tier 0 legacy `startBluetoothSco()` fallback; `supportsCommDeviceApi = false`,
 *   `supportsShizukuAudioPolicy = false`.
 * - API 31–32: Tier 0 modern `setCommunicationDevice()`; `supportsShizukuAudioPolicy = false`
 *   (UID 2000 lacks `MODIFY_AUDIO_ROUTING` before Android 13).
 * - API 33–36: Full Tier 0 + Tier 1 Shizuku `AudioPolicy` + LE Audio + A2DP Codec Restorer.
 * - API 37+: Full Tier 0 + Tier 1 + Auracast / Audio Sharing system settings shortcut.
 */
data class AndroidAudioCapabilities(
    val sdkInt: Int,
    val supportsCommDeviceApi: Boolean,
    val supportsLeAudio: Boolean,
    val supportsShizukuAudioPolicy: Boolean,
    val supportsA2dpCodecRestorer: Boolean,
    val supportsAuracastSettings: Boolean,
    val shizukuState: ShizukuRuntimeState,
    val oemFamily: AndroidOemFamily,
    val manufacturer: String,
    val oemHint: String
) {
    fun toPackedInts(): IntArray = intArrayOf(
        sdkInt,
        if (supportsCommDeviceApi) 1 else 0,
        if (supportsLeAudio) 1 else 0,
        if (supportsShizukuAudioPolicy) 1 else 0,
        if (supportsA2dpCodecRestorer) 1 else 0,
        if (supportsAuracastSettings) 1 else 0,
        shizukuState.code,
        oemFamily.code
    )

    companion object {
        const val SHIZUKU_MANAGER_PACKAGE = "moe.shizuku.privileged.api"

        /**
         * Pure JVM-testable capability classifier covering API 24..37 across OEMs.
         */
        fun detectFrom(
            sdkInt: Int,
            hasBleFeature: Boolean,
            manufacturer: String,
            brand: String,
            shizukuState: ShizukuRuntimeState
        ): AndroidAudioCapabilities {
            val mfr = manufacturer.trim()
            val lower = "${mfr.lowercase()} ${brand.lowercase()}"
            val oem = when {
                lower.contains("samsung") -> AndroidOemFamily.SAMSUNG
                lower.contains("google") || lower.contains("pixel") || lower.contains("aosp") ->
                    AndroidOemFamily.PIXEL_AOSP
                else -> AndroidOemFamily.OTHER_OEM
            }

            val supportsCommDevice = sdkInt >= 31
            val supportsLeAudio = sdkInt >= 33 && hasBleFeature
            val supportsShizukuPolicy = sdkInt >= 33
            val supportsA2dp = sdkInt >= 33
            val supportsAuracast = sdkInt >= 37

            val hint = when {
                !supportsShizukuPolicy ->
                    "Android API $sdkInt: System-wide Shizuku virtual mic requires Android 13+ (API 33). Tier 0 Local Mic Studio recorder & exporter works natively here."
                oem == AndroidOemFamily.SAMSUNG ->
                    "Samsung One UI: Set Galaxy Buds Studio battery usage to 'Unrestricted'. If SPP shows busy, close Samsung Galaxy Wearable / One UI Buds settings so only one client holds the RFCOMM socket."
                oem == AndroidOemFamily.PIXEL_AOSP ->
                    "Pixel / AOSP: Set battery usage to 'Unrestricted' and keep Shizuku running via Wireless Debugging for system-wide Mic Studio routing."
                else ->
                    "OEM Android ($mfr): Disable aggressive battery optimization / auto-kill for Galaxy Buds Studio and Shizuku so background mic routing stays active."
            }

            return AndroidAudioCapabilities(
                sdkInt = sdkInt,
                supportsCommDeviceApi = supportsCommDevice,
                supportsLeAudio = supportsLeAudio,
                supportsShizukuAudioPolicy = supportsShizukuPolicy,
                supportsA2dpCodecRestorer = supportsA2dp,
                supportsAuracastSettings = supportsAuracast,
                shizukuState = if (supportsShizukuPolicy) shizukuState else ShizukuRuntimeState.NOT_INSTALLED,
                oemFamily = oem,
                manufacturer = mfr.ifEmpty { "Unknown" },
                oemHint = hint
            )
        }

        fun detect(context: Context): AndroidAudioCapabilities {
            val pm = context.packageManager
            val hasBle = pm.hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)
            val shizukuState = detectShizukuState(pm)
            return detectFrom(
                sdkInt = Build.VERSION.SDK_INT,
                hasBleFeature = hasBle,
                manufacturer = Build.MANUFACTURER ?: "Unknown",
                brand = Build.BRAND ?: "",
                shizukuState = shizukuState
            )
        }

        fun detectShizukuState(pm: PackageManager): ShizukuRuntimeState {
            val installed = try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    pm.getPackageInfo(SHIZUKU_MANAGER_PACKAGE, PackageManager.PackageInfoFlags.of(0))
                } else {
                    @Suppress("DEPRECATION")
                    pm.getPackageInfo(SHIZUKU_MANAGER_PACKAGE, 0)
                }
                true
            } catch (_: Throwable) {
                false
            }

            if (!installed) {
                return ShizukuRuntimeState.NOT_INSTALLED
            }

            return try {
                if (!Shizuku.pingBinder()) {
                    ShizukuRuntimeState.NOT_RUNNING
                } else if (Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED) {
                    ShizukuRuntimeState.READY
                } else {
                    ShizukuRuntimeState.PERMISSION_DENIED
                }
            } catch (_: Throwable) {
                ShizukuRuntimeState.NOT_RUNNING
            }
        }
    }
}
