package dev.galaxybudsstudio.shizukuaudio.client

import android.content.ComponentName
import android.content.Context
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.Build
import android.os.IBinder
import android.os.Process
import android.util.Log
import dev.galaxybudsstudio.shizukuaudio.IBudsAudioService
import dev.galaxybudsstudio.shizukuaudio.dsp.DspParamPacket
import dev.galaxybudsstudio.shizukuaudio.dsp.NativeBudsDsp
import dev.galaxybudsstudio.shizukuaudio.service.BudsAudioUserService
import dev.galaxybudsstudio.shizukuaudio.service.CallerSignatureVerifier
import rikka.shizuku.Shizuku
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * Manages Shizuku permission requests and lifecycle binding of `BudsAudioUserService` (UID 2000).
 *
 * Security: Computes the host APK's SHA-256 signing certificate digest and immediately pins it via
 * `IBudsAudioService.verifyCallerCertificate()` upon service connection.
 */
class ShizukuBridgeController(private val context: Context) {
    companion object {
        private const val TAG = "ShizukuBridgeController"
        const val SHIZUKU_PERMISSION_REQUEST_CODE = 0x5B01
    }

    @Volatile
    private var service: IBudsAudioService? = null

    @Volatile
    private var bound: Boolean = false

    private var bindLatch: CountDownLatch? = null

    private val userServiceArgs by lazy {
        Shizuku.UserServiceArgs(
            ComponentName(context.packageName, BudsAudioUserService::class.java.name)
        )
            .daemon(false)
            .processNameSuffix("buds_audio_service")
            .debuggable(false)
            .version(1)
    }

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
            val svc = IBudsAudioService.Stub.asInterface(binder)
            if (svc != null) {
                try {
                    val ownDigest = computeHostCertificateDigest()
                    if (ownDigest != null && !svc.verifyCallerCertificate(ownDigest)) {
                        Log.e(TAG, "UserService rejected caller certificate pin!")
                        return
                    }
                    service = svc
                    bound = true
                    Log.i(TAG, "Bound to BudsAudioUserService (ABI=${svc.abiVersion})")
                } catch (t: Throwable) {
                    Log.e(TAG, "UserService handshake failed: ${t.message}", t)
                }
            }
            bindLatch?.countDown()
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            service = null
            bound = false
            Log.i(TAG, "Disconnected from BudsAudioUserService")
        }
    }

    val isBound: Boolean get() = bound && service != null

    fun requestPermission(): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
        return try {
            if (!Shizuku.pingBinder()) return false
            if (Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED) return true
            Shizuku.requestPermission(SHIZUKU_PERMISSION_REQUEST_CODE)
            true
        } catch (t: Throwable) {
            Log.w(TAG, "Shizuku.requestPermission failed: ${t.message}")
            false
        }
    }

    fun ensureBound(timeoutMs: Long = 3500L): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return false
        if (isBound) return true
        return try {
            if (!Shizuku.pingBinder() || Shizuku.checkSelfPermission() != PackageManager.PERMISSION_GRANTED) {
                return false
            }
            val latch = CountDownLatch(1)
            bindLatch = latch
            Shizuku.bindUserService(userServiceArgs, connection)
            latch.await(timeoutMs, TimeUnit.MILLISECONDS)
            isBound
        } catch (t: Throwable) {
            Log.e(TAG, "Failed to bind Shizuku UserService: ${t.message}", t)
            false
        }
    }

    fun startVirtualMic(
        routingMode: Int,
        sampleRateHz: Int,
        engineTier: Int,
        modelPath: String?,
        forceClassicSco: Boolean,
        gracePeriodSec: Int,
        whitelistedPackages: Array<String>
    ): Boolean {
        if (!ensureBound()) return false
        val svc = service ?: return false
        return try {
            svc.configureSession(
                Process.myUid(),
                routingMode,
                sampleRateHz,
                engineTier,
                modelPath,
                forceClassicSco,
                gracePeriodSec,
                whitelistedPackages
            )
            svc.startVirtualMic() == NativeBudsDsp.STATUS_OK
        } catch (t: Throwable) {
            Log.e(TAG, "startVirtualMic failed: ${t.message}", t)
            false
        }
    }

    fun stopVirtualMic() {
        try {
            service?.stopVirtualMic()
        } catch (_: Throwable) {
        }
    }

    fun preWarm(durationSec: Int): Boolean {
        if (!ensureBound()) return false
        return try {
            service?.preWarm(durationSec) == NativeBudsDsp.STATUS_OK
        } catch (t: Throwable) {
            Log.w(TAG, "preWarm failed: ${t.message}")
            false
        }
    }

    fun updateParams(packet: DspParamPacket): Boolean {
        val svc = service ?: return false
        return try {
            svc.updateDspParams(
                packet.bypass,
                packet.monitorResidual,
                packet.hpfEnabled,
                packet.eqEnabled,
                packet.suppressionStrength,
                packet.makeupGainDb,
                packet.gateEnabled,
                packet.gateOpenDb,
                packet.gateCloseDb,
                packet.gateHoldMs,
                packet.gateReleaseMs,
                packet.gateFloorDb,
                packet.eqBandGains,
                packet.engineTier
            ) == NativeBudsDsp.STATUS_OK
        } catch (_: Throwable) {
            false
        }
    }

    fun reconfigureDsp(sampleRateHz: Int, engineTier: Int, modelPath: String?): Int {
        val svc = service ?: return -1
        return try {
            svc.reconfigureDsp(sampleRateHz, engineTier, modelPath)
        } catch (_: Throwable) {
            -1
        }
    }

    fun readMeters(outMeters73: FloatArray): Int {
        val svc = service ?: return -1
        return try {
            svc.readMeters(outMeters73)
        } catch (_: Throwable) {
            -1
        }
    }

    fun getStatusFlags(outStatus12: IntArray): Int {
        val svc = service ?: return -1
        return try {
            svc.getStatusFlags(outStatus12)
        } catch (_: Throwable) {
            -1
        }
    }

    fun notifyCellularCallState(callState: Int) {
        try {
            service?.notifyCellularCallState(callState)
        } catch (_: Throwable) {
        }
    }

    fun setAbsoluteVolumeEnabled(enabled: Boolean): Boolean {
        if (!ensureBound()) return false
        return try {
            service?.setAbsoluteVolumeEnabled(enabled) == true
        } catch (_: Throwable) {
            false
        }
    }

    fun unbind() {
        try {
            service?.destroy()
        } catch (_: Throwable) {
        }
        try {
            if (bound) {
                Shizuku.unbindUserService(userServiceArgs, connection, true)
            }
        } catch (_: Throwable) {
        }
        service = null
        bound = false
    }

    private fun computeHostCertificateDigest(): String? {
        val digests = CallerSignatureVerifier.getPackageSigningDigests(
            context.packageManager,
            context.packageName
        )
        return digests.firstOrNull()
    }
}
