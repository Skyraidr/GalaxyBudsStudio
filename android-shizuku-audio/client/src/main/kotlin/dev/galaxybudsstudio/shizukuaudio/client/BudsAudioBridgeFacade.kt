package dev.galaxybudsstudio.shizukuaudio.client

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import dev.galaxybudsstudio.shizukuaudio.dsp.DspParamPacket
import dev.galaxybudsstudio.shizukuaudio.dsp.NativeBudsDsp
import dev.galaxybudsstudio.shizukuaudio.service.AudioPolicyConstants
import dev.galaxybudsstudio.shizukuaudio.service.BudsAudioUserService
import dev.galaxybudsstudio.shizukuaudio.service.OnDemandRoutingState
import dev.galaxybudsstudio.shizukuaudio.service.TelephonyCallStates

/**
 * Unified JNI-friendly Kotlin facade consumed by `GalaxyBudsClient.Android` (`AndroidMicStudioAudioHost`).
 *
 * Exposes ONLY control, status, capability, recording, and 30 Hz telemetry methods — zero PCM
 * buffers ever cross into C#.
 */
class BudsAudioBridgeFacade(private val context: Context) {
    companion object {
        private const val TAG = "BudsAudioBridgeFacade"

        @Volatile
        private var singleton: BudsAudioBridgeFacade? = null

        @JvmStatic
        fun getInstance(context: Context): BudsAudioBridgeFacade {
            return singleton ?: synchronized(this) {
                singleton ?: BudsAudioBridgeFacade(context.applicationContext).also { singleton = it }
            }
        }
    }

    private val localEngine = LocalMicStudioEngine(context)
    private val shizukuController = ShizukuBridgeController(context)
    private val a2dpRestorer = A2dpCodecRestorer(context)
    private val callGuard = CellularCallGuard(context) { callState ->
        onCellularCallStateChanged(callState)
    }

    @Volatile
    private var activeRoutingMode: Int = AudioPolicyConstants.MODE_TIER0_LOCAL

    @Volatile
    private var forceClassicSco: Boolean = false

    @Volatile
    private var gracePeriodSec: Int = 12

    @Volatile
    private var monitorEnabled: Boolean = false

    @Volatile
    private var cellularCallActive: Boolean = false

    @Volatile
    private var lastParams = DspParamPacket()

    @Volatile
    private var gtcrnModelPath: String? = null

    init {
        callGuard.start()
        a2dpRestorer.bindProfile()
    }

    fun getCapabilitiesInts(): IntArray = AndroidAudioCapabilities.detect(context).toPackedInts()

    fun getOemHint(): String = AndroidAudioCapabilities.detect(context).oemHint

    fun getManufacturer(): String = AndroidAudioCapabilities.detect(context).manufacturer

    fun requestShizukuPermission(): Boolean = shizukuController.requestPermission()

    fun openShizukuOrSettings(): Boolean {
        return try {
            val launch = context.packageManager.getLaunchIntentForPackage(
                AndroidAudioCapabilities.SHIZUKU_MANAGER_PACKAGE
            )
            if (launch != null) {
                launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                context.startActivity(launch)
            } else {
                val web = Intent(Intent.ACTION_VIEW, Uri.parse("https://shizuku.rikka.app/")).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(web)
            }
            true
        } catch (_: Throwable) {
            false
        }
    }

    fun openAuracastSettings(): Boolean {
        return try {
            val intent = if (Build.VERSION.SDK_INT >= 37) {
                Intent("android.settings.AUDIO_SHARING_SETTINGS").apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            } else {
                Intent(Settings.ACTION_BLUETOOTH_SETTINGS).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            }
            context.startActivity(intent)
            true
        } catch (_: Throwable) {
            try {
                context.startActivity(
                    Intent(Settings.ACTION_BLUETOOTH_SETTINGS).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                )
                true
            } catch (_: Throwable) {
                false
            }
        }
    }

    fun configureAndroidOptions(
        routingMode: Int,
        forceClassicSco: Boolean,
        gracePeriodSec: Int,
        monitorEnabled: Boolean
    ) {
        this.activeRoutingMode = routingMode
        this.forceClassicSco = forceClassicSco
        this.gracePeriodSec = gracePeriodSec.coerceIn(5, 30)
        this.monitorEnabled = monitorEnabled
        localEngine.setOptions(forceClassicSco, monitorEnabled)
    }

    fun startEngine(): Boolean {
        if (cellularCallActive) {
            Log.i(TAG, "Cellular call active — deferring Mic Studio start for SM-R640 hardware handoff")
            return false
        }
        val caps = AndroidAudioCapabilities.detect(context)
        val useShizuku = activeRoutingMode != AudioPolicyConstants.MODE_TIER0_LOCAL &&
            caps.supportsShizukuAudioPolicy &&
            caps.shizukuState == ShizukuRuntimeState.READY

        return if (useShizuku) {
            localEngine.stop()
            val ok = shizukuController.startVirtualMic(
                routingMode = activeRoutingMode,
                sampleRateHz = 16_000,
                engineTier = lastParams.engineTier,
                modelPath = gtcrnModelPath,
                forceClassicSco = forceClassicSco,
                gracePeriodSec = gracePeriodSec,
                whitelistedPackages = emptyArray()
            )
            if (ok) {
                shizukuController.updateParams(lastParams)
                true
            } else {
                // Graceful fallback to Tier 0 if Shizuku binding/policy failed
                activeRoutingMode = AudioPolicyConstants.MODE_TIER0_LOCAL
                localEngine.setOptions(forceClassicSco, monitorEnabled)
                localEngine.updateParams(lastParams)
                localEngine.start(16_000, lastParams.engineTier)
            }
        } else {
            shizukuController.stopVirtualMic()
            localEngine.setOptions(forceClassicSco, monitorEnabled)
            localEngine.updateParams(lastParams)
            localEngine.start(16_000, lastParams.engineTier)
        }
    }

    fun stopEngine() {
        localEngine.stop()
        shizukuController.stopVirtualMic()
    }

    fun preWarm(durationSec: Int): Boolean {
        if (cellularCallActive) return false
        val caps = AndroidAudioCapabilities.detect(context)
        if (caps.supportsShizukuAudioPolicy &&
            caps.shizukuState == ShizukuRuntimeState.READY &&
            activeRoutingMode != AudioPolicyConstants.MODE_TIER0_LOCAL
        ) {
            return shizukuController.preWarm(durationSec)
        }
        return localEngine.start(16_000, lastParams.engineTier)
    }

    fun updateDspParams(
        bypass: Boolean,
        monitorResidual: Boolean,
        hpfEnabled: Boolean,
        eqEnabled: Boolean,
        suppressionStrength: Float,
        makeupGainDb: Float,
        gateEnabled: Boolean,
        gateOpenDb: Float,
        gateCloseDb: Float,
        gateHoldMs: Float,
        gateReleaseMs: Float,
        gateFloorDb: Float,
        eqBandGains: FloatArray?,
        engineTier: Int
    ) {
        val packet = DspParamPacket(
            bypass = bypass,
            monitorResidual = monitorResidual,
            hpfEnabled = hpfEnabled,
            eqEnabled = eqEnabled,
            suppressionStrength = suppressionStrength,
            makeupGainDb = makeupGainDb,
            gateEnabled = gateEnabled,
            gateOpenDb = gateOpenDb,
            gateCloseDb = gateCloseDb,
            gateHoldMs = gateHoldMs,
            gateReleaseMs = gateReleaseMs,
            gateFloorDb = gateFloorDb,
            eqBandGains = eqBandGains ?: FloatArray(5),
            engineTier = engineTier
        )
        lastParams = packet
        localEngine.updateParams(packet)
        if (shizukuController.isBound) {
            shizukuController.updateParams(packet)
        }
    }

    fun loadGtcrnModel(modelPath: String?): Boolean {
        gtcrnModelPath = modelPath
        var ok = localEngine.loadGtcrnModel(modelPath)
        if (shizukuController.isBound) {
            ok = shizukuController.reconfigureDsp(16_000, 1, modelPath) == NativeBudsDsp.STATUS_OK
        }
        return ok
    }

    fun readMeters(outMeters73: FloatArray): Int {
        if (shizukuController.isBound && activeRoutingMode != AudioPolicyConstants.MODE_TIER0_LOCAL) {
            val rc = shizukuController.readMeters(outMeters73)
            if (rc > 0) return rc
        }
        return localEngine.readMeters(outMeters73)
    }

    fun getStatusFlags(outStatus12: IntArray): Int {
        if (outStatus12.size < 12) return -3
        if (shizukuController.isBound && activeRoutingMode != AudioPolicyConstants.MODE_TIER0_LOCAL) {
            val rc = shizukuController.getStatusFlags(outStatus12)
            if (rc == 0) return 0
        }
        outStatus12[BudsAudioUserService.IDX_ROUTING_STATE] = when {
            cellularCallActive -> OnDemandRoutingState.CELLULAR_HANDOFF.code
            localEngine.isRunning -> OnDemandRoutingState.ACTIVE_CAPTURE.code
            else -> OnDemandRoutingState.IDLE_MEDIA_PROTECTED.code
        }
        outStatus12[BudsAudioUserService.IDX_CAPTURE_ACTIVE] = if (localEngine.isRunning) 1 else 0
        outStatus12[BudsAudioUserService.IDX_POLICY_REGISTERED] = 0
        outStatus12[BudsAudioUserService.IDX_PCM_VERIFIED] = if (localEngine.isPcmVerified) 1 else 0
        outStatus12[BudsAudioUserService.IDX_CLIENT_SILENCED] = 0
        outStatus12[BudsAudioUserService.IDX_ACTIVE_SAMPLE_RATE] = localEngine.sampleRateHz
        outStatus12[BudsAudioUserService.IDX_BT_TRANSPORT_KIND] = localEngine.transportKind
        outStatus12[BudsAudioUserService.IDX_ACTIVE_TIER] = localEngine.tier
        outStatus12[BudsAudioUserService.IDX_FALLBACK_RNNOISE] = if (localEngine.isFallbackToRnnoise) 1 else 0
        outStatus12[BudsAudioUserService.IDX_ROUTING_MODE] = AudioPolicyConstants.MODE_TIER0_LOCAL
        outStatus12[BudsAudioUserService.IDX_HOTSWAP_COUNT] = 0
        outStatus12[BudsAudioUserService.IDX_CELLULAR_HANDOFF] = if (cellularCallActive) 1 else 0
        return 0
    }

    fun startLocalRecording(): String? = localEngine.startMemoRecording()

    fun stopLocalRecording(exportM4a: Boolean): String? = localEngine.stopMemoRecording(exportM4a)

    fun isLocalRecording(): Boolean = localEngine.isRecordingMemo

    fun playLastRecording(): Boolean = localEngine.playLastRecording()

    fun shareLastRecording(preferM4a: Boolean): Boolean = localEngine.shareLastRecording(preferM4a)

    fun getLastRecordedPath(): String =
        localEngine.lastRecordedM4aPath ?: localEngine.lastRecordedWavPath ?: ""

    fun getA2dpCodecSummary(): String = a2dpRestorer.refreshActiveCodecSummary()

    fun applyA2dpCodecPreference(codecType: Int, sampleRateMask: Int, bitsPerSampleMask: Int): Boolean =
        a2dpRestorer.applyPreferredCodec(codecType, sampleRateMask, bitsPerSampleMask)

    fun setAbsoluteVolumeEnabled(enabled: Boolean): Boolean =
        shizukuController.setAbsoluteVolumeEnabled(enabled)

    private fun onCellularCallStateChanged(callState: Int) {
        cellularCallActive = (callState == TelephonyCallStates.CALL_STATE_OFFHOOK)
        if (cellularCallActive) {
            Log.i(TAG, "CALL_STATE_OFFHOOK -> suspending local & Shizuku Mic Studio for SM-R640 cellular handoff")
            localEngine.stop()
        }
        shizukuController.notifyCellularCallState(callState)
    }

    fun dispose() {
        callGuard.stop()
        localEngine.dispose()
        shizukuController.unbind()
    }
}
