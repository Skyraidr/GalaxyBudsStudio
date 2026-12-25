package dev.galaxybudsstudio.shizukuaudio.client

import android.annotation.SuppressLint
import android.bluetooth.BluetoothA2dp
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.content.Context
import android.os.Build
import android.util.Log

/**
 * Codecobo-style A2DP codec, sample-rate, and bit-depth inspector & reconnect restorer (API 33+).
 *
 * Gracefully degrades to a no-op / unsupported status on API < 33 or OEM stacks that block
 * `BluetoothA2dp.getCodecStatus` / `setCodecConfigPreference`.
 */
class A2dpCodecRestorer(private val context: Context) {
    companion object {
        private const val TAG = "A2dpCodecRestorer"

        fun codecTypeName(codecType: Int): String = when (codecType) {
            0 -> "SBC"
            1 -> "AAC"
            2 -> "aptX"
            3 -> "aptX HD"
            4 -> "LDAC"
            5 -> "LC3"
            else -> "OEM/SSC ($codecType)"
        }

        fun sampleRateLabel(mask: Int): String = when (mask) {
            0x01 -> "44.1 kHz"
            0x02 -> "48 kHz"
            0x04 -> "88.2 kHz"
            0x08 -> "96 kHz"
            0x10 -> "176.4 kHz"
            0x20 -> "192 kHz"
            else -> "Default"
        }

        fun bitsPerSampleLabel(mask: Int): String = when (mask) {
            0x01 -> "16-bit"
            0x02 -> "24-bit"
            0x04 -> "32-bit"
            else -> "Default"
        }
    }

    @Volatile
    private var a2dpProxy: BluetoothA2dp? = null

    @Volatile
    var currentSummary: String = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        "Connecting A2DP profile..."
    } else {
        "Requires Android 13+ (API 33)"
    }
        private set

    fun bindProfile() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val bm = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager ?: return
        val adapter: BluetoothAdapter = bm.adapter ?: return
        try {
            adapter.getProfileProxy(context, object : BluetoothProfile.ServiceListener {
                override fun onServiceConnected(profile: Int, proxy: BluetoothProfile?) {
                    if (profile == BluetoothProfile.A2DP) {
                        a2dpProxy = proxy as? BluetoothA2dp
                        refreshActiveCodecSummary()
                    }
                }

                override fun onServiceDisconnected(profile: Int) {
                    if (profile == BluetoothProfile.A2DP) {
                        a2dpProxy = null
                    }
                }
            }, BluetoothProfile.A2DP)
        } catch (t: Throwable) {
            Log.w(TAG, "A2DP proxy bind failed: ${t.message}")
        }
    }

    @SuppressLint("MissingPermission")
    fun refreshActiveCodecSummary(): String {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            currentSummary = "Requires Android 13+ (API 33)"
            return currentSummary
        }
        val proxy = a2dpProxy ?: return currentSummary
        return try {
            val activeDevice = resolveActiveA2dpDevice(proxy)
            if (activeDevice == null) {
                currentSummary = "No active A2DP device"
                return currentSummary
            }
            val getStatus = BluetoothA2dp::class.java.getMethod("getCodecStatus", BluetoothDevice::class.java)
            val status = getStatus.invoke(proxy, activeDevice) ?: run {
                currentSummary = "Codec status unavailable on this OEM stack"
                return currentSummary
            }
            val config = status.javaClass.getMethod("getCodecConfig").invoke(status) ?: return currentSummary
            val codecType = (config.javaClass.getMethod("getCodecType").invoke(config) as? Int) ?: -1
            val sampleRate = (config.javaClass.getMethod("getSampleRate").invoke(config) as? Int) ?: 0
            val bits = (config.javaClass.getMethod("getBitsPerSample").invoke(config) as? Int) ?: 0
            currentSummary = "${codecTypeName(codecType)} • ${sampleRateLabel(sampleRate)} • ${bitsPerSampleLabel(bits)}"
            currentSummary
        } catch (t: Throwable) {
            currentSummary = "A2DP inspection restricted by OEM (${t.javaClass.simpleName})"
            currentSummary
        }
    }

    @SuppressLint("MissingPermission")
    fun applyPreferredCodec(codecType: Int, sampleRateMask: Int, bitsPerSampleMask: Int): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
        val proxy = a2dpProxy ?: return false
        return try {
            val device = resolveActiveA2dpDevice(proxy) ?: return false
            val builderClass = Class.forName("android.bluetooth.BluetoothCodecConfig\$Builder")
            val builder = builderClass.getDeclaredConstructor().newInstance()
            builderClass.getMethod("setCodecType", Int::class.javaPrimitiveType).invoke(builder, codecType)
            builderClass.getMethod("setCodecPriority", Int::class.javaPrimitiveType).invoke(builder, 1_000_000)
            if (sampleRateMask > 0) {
                builderClass.getMethod("setSampleRate", Int::class.javaPrimitiveType).invoke(builder, sampleRateMask)
            }
            if (bitsPerSampleMask > 0) {
                builderClass.getMethod("setBitsPerSample", Int::class.javaPrimitiveType).invoke(builder, bitsPerSampleMask)
            }
            val cfg = builderClass.getMethod("build").invoke(builder)
            val cfgClass = Class.forName("android.bluetooth.BluetoothCodecConfig")
            val setPref = BluetoothA2dp::class.java.getMethod(
                "setCodecConfigPreference",
                BluetoothDevice::class.java,
                cfgClass
            )
            setPref.invoke(proxy, device, cfg)
            refreshActiveCodecSummary()
            true
        } catch (t: Throwable) {
            Log.w(TAG, "applyPreferredCodec unsupported on this OEM/device: ${t.message}")
            false
        }
    }

    @SuppressLint("MissingPermission")
    private fun resolveActiveA2dpDevice(proxy: BluetoothA2dp): BluetoothDevice? {
        return try {
            val getActive = BluetoothA2dp::class.java.getMethod("getActiveDevice")
            (getActive.invoke(proxy) as? BluetoothDevice) ?: proxy.connectedDevices.firstOrNull()
        } catch (_: Throwable) {
            proxy.connectedDevices.firstOrNull()
        }
    }
}
