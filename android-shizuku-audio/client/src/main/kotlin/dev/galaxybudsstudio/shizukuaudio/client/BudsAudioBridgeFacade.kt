package dev.galaxybudsstudio.shizukuaudio.client

import android.content.Context
import android.content.Intent
import android.media.AudioManager
import android.media.AudioRecordingConfiguration
import android.media.MediaRecorder
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.provider.Settings
import android.util.Log
import dev.galaxybudsstudio.shizukuaudio.dsp.DspParamPacket
import dev.galaxybudsstudio.shizukuaudio.dsp.NativeBudsDsp
import dev.galaxybudsstudio.shizukuaudio.dsp.SharedPcmRingBuffer
import dev.galaxybudsstudio.shizukuaudio.service.AudioPolicyConstants
import dev.galaxybudsstudio.shizukuaudio.service.BudsAudioUserService
import dev.galaxybudsstudio.shizukuaudio.service.OnDemandRoutingState
import dev.galaxybudsstudio.shizukuaudio.service.OnDemandRoutingStateMachine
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

    private val audioManager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val localEngine = LocalMicStudioEngine(context)
    private val shizukuController = ShizukuBridgeController(context) {
        onShizukuServiceDisconnected()
    }
    private val a2dpRestorer = A2dpCodecRestorer(context)
    private val hostStateMachine = OnDemandRoutingStateMachine()
    private val callGuard = CellularCallGuard(context) { callState ->
        onCellularCallStateChanged(callState)
    }

    @Volatile
    private var sharedPcmRing: SharedPcmRingBuffer? = null

    @Volatile
    private var usingA11ySharedFeeder: Boolean = false

    private var hostWatchdogThread: HandlerThread? = null
    private var hostWatchdogHandler: Handler? = null
    private var hostRecordingCallback: AudioManager.AudioRecordingCallback? = null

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

    @Volatile
    private var activeTier1SampleRateHz: Int = 32_000

    init {
        callGuard.start()
        a2dpRestorer.bindProfile()
        shizukuController.preBindAsync()
        // Pre-stage bundled MIT GTCRN weights off the UI thread so Tier 2 works out-of-the-box.
        Thread({
            if (gtcrnModelPath.isNullOrBlank()) {
                gtcrnModelPath = GtcrnModelBundler.ensureExtracted(context)
            }
        }, "BudsGtcrnModelStage").start()
    }

    private fun resolveEffectiveModelPath(): String? {
        val current = gtcrnModelPath
        if (!current.isNullOrBlank() && java.io.File(current).exists()) {
            return current
        }
        val bundled = GtcrnModelBundler.ensureExtracted(context)
        if (!bundled.isNullOrBlank()) {
            gtcrnModelPath = bundled
        }
        return bundled
    }

    fun getCapabilitiesInts(): IntArray {
        val caps = AndroidAudioCapabilities.detect(context)
        if (caps.shizukuState == ShizukuRuntimeState.READY && !shizukuController.isBound) {
            shizukuController.preBindAsync()
        }
        return caps.toPackedInts()
    }

    fun getOemHint(): String = AndroidAudioCapabilities.detect(context).oemHint

    fun getManufacturer(): String = AndroidAudioCapabilities.detect(context).manufacturer

    fun requestShizukuPermission(): Boolean = shizukuController.requestPermission()

    fun isConcurrentCaptureServiceEnabled(): Boolean {
        return try {
            val enabled = Settings.Secure.getString(
                context.contentResolver,
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES
            ) ?: return false
            val pkgPrefix = "${context.packageName}/"
            enabled.split(':').any { entry ->
                entry.startsWith(pkgPrefix, ignoreCase = true) &&
                    entry.contains("BudsMicAccessibilityService", ignoreCase = true)
            }
        } catch (_: Throwable) {
            false
        }
    }

    fun openAccessibilitySettings(): Boolean {
        return try {
            val intent = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
            true
        } catch (_: Throwable) {
            false
        }
    }

    fun openShizukuOrSettings(): Boolean {
        return try {
            val launch = context.packageManager.getLaunchIntentForPackage(
                AndroidAudioCapabilities.SHIZUKU_MANAGER_PACKAGE
            )
            if (launch != null) {
                launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                context.startActivity(launch)
            } else {
                openShizukuInstallPage()
            }
            true
        } catch (_: Throwable) {
            false
        }
    }

    fun openShizukuInstallPage(): Boolean {
        return try {
            val market = Intent(
                Intent.ACTION_VIEW,
                Uri.parse("market://details?id=${AndroidAudioCapabilities.SHIZUKU_MANAGER_PACKAGE}")
            ).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(market)
            true
        } catch (_: Throwable) {
            try {
                val web = Intent(Intent.ACTION_VIEW, Uri.parse("https://shizuku.rikka.app/")).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(web)
                true
            } catch (_: Throwable) {
                false
            }
        }
    }

    fun isDeveloperOptionsEnabled(): Boolean {
        return try {
            Settings.Global.getInt(
                context.contentResolver,
                Settings.Global.DEVELOPMENT_SETTINGS_ENABLED,
                0
            ) == 1
        } catch (_: Throwable) {
            false
        }
    }

    fun isWirelessDebuggingEnabled(): Boolean {
        return try {
            Settings.Global.getInt(
                context.contentResolver,
                "adb_wifi_enabled",
                0
            ) == 1
        } catch (_: Throwable) {
            false
        }
    }

    /**
     * Phone-only (no PC) shortcut: opens Developer Options directly when already unlocked
     * (so the user can flip Wireless Debugging ON in one tap), or opens About Phone when
     * Developer Options has not been unlocked yet.
     */
    fun openDeveloperOrDeviceInfoSettings(): Boolean {
        return try {
            val action = if (isDeveloperOptionsEnabled()) {
                Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS
            } else {
                Settings.ACTION_DEVICE_INFO_SETTINGS
            }
            val intent = Intent(action).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
            true
        } catch (_: Throwable) {
            try {
                context.startActivity(
                    Intent(Settings.ACTION_SETTINGS).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                )
                true
            } catch (_: Throwable) {
                false
            }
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
        if (this.forceClassicSco != forceClassicSco) {
            localEngine.resetStickyScoFallback()
        }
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
        if (activeRoutingMode != AudioPolicyConstants.MODE_TIER0_LOCAL && caps.supportsShizukuAudioPolicy) {
            if (caps.shizukuState == ShizukuRuntimeState.PERMISSION_DENIED) {
                shizukuController.requestPermission()
                return false
            }
            if (caps.shizukuState == ShizukuRuntimeState.NOT_RUNNING) {
                openShizukuOrSettings()
                return false
            }
        }
        val useShizuku = activeRoutingMode != AudioPolicyConstants.MODE_TIER0_LOCAL &&
            caps.supportsShizukuAudioPolicy &&
            caps.shizukuState == ShizukuRuntimeState.READY

        return if (useShizuku) {
            localEngine.stop()
            stopHostFeederWatchdog()

            // When our zero-UI-access AccessibilityService is enabled (Non-Call modes), capture Buds
            // audio in-process (uid=hostAppUid, isA11yUid=true) -> Rust RNNoise -> lock-free
            // SharedMemory SPSC ring -> UID 2000 AudioPolicy injector, so BOTH Buds capture and
            // foreground apps (Samsung Voice Recorder, WhatsApp, Telegram) stay `not silenced`!
            val wantA11yFeeder = activeRoutingMode != AudioPolicyConstants.MODE_TIER1_VOIP_EXPERIMENTAL &&
                isConcurrentCaptureServiceEnabled()

            // Prefer 32 kHz Super Wideband (LC3 LE Audio & Samsung bt_lc3_swb=on SCO) on Android 13+
            // so vocal crispness and the 8 kHz EQ air band are preserved (up to 16 kHz audio bandwidth),
            // falling back cleanly to 16 kHz if an OEM rejects 32 kHz AudioPolicy registration.
            var negotiatedSr = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) 32_000 else 16_000
            var ringReady = false
            if (wantA11yFeeder) {
                val ring = sharedPcmRing ?: SharedPcmRingBuffer.create().also { sharedPcmRing = it }
                if (ring != null && shizukuController.attachSharedPcmRing(ring, negotiatedSr)) {
                    ring.reset()
                    shizukuController.setExternalFeederActive(true)
                    ringReady = true
                }
            }
            if (!ringReady) {
                shizukuController.setExternalFeederActive(false)
            }
            usingA11ySharedFeeder = ringReady

            val effectiveModelPath = resolveEffectiveModelPath()
            localEngine.setModelPath(effectiveModelPath)

            var ok = shizukuController.startVirtualMic(
                routingMode = activeRoutingMode,
                sampleRateHz = negotiatedSr,
                engineTier = lastParams.engineTier,
                modelPath = effectiveModelPath,
                forceClassicSco = forceClassicSco,
                gracePeriodSec = gracePeriodSec,
                whitelistedPackages = emptyArray()
            )
            if (!ok && negotiatedSr != 16_000) {
                Log.w(TAG, "32 kHz SWB AudioPolicy rejected by OEM; retrying Tier 1 at 16 kHz")
                negotiatedSr = 16_000
                if (ringReady) {
                    val ring = sharedPcmRing
                    if (ring != null && shizukuController.attachSharedPcmRing(ring, negotiatedSr)) {
                        ring.reset()
                        shizukuController.setExternalFeederActive(true)
                    }
                }
                ok = shizukuController.startVirtualMic(
                    routingMode = activeRoutingMode,
                    sampleRateHz = negotiatedSr,
                    engineTier = lastParams.engineTier,
                    modelPath = effectiveModelPath,
                    forceClassicSco = forceClassicSco,
                    gracePeriodSec = gracePeriodSec,
                    whitelistedPackages = emptyArray()
                )
            }
            activeTier1SampleRateHz = negotiatedSr
            if (ok) {
                shizukuController.updateParams(lastParams)
                if (ringReady) {
                    hostStateMachine.setGracePeriodSec(gracePeriodSec)
                    hostStateMachine.armService()
                    val captureSrc = if (activeRoutingMode == AudioPolicyConstants.MODE_TIER1_NON_CALL_RAW_LE) {
                        MediaRecorder.AudioSource.MIC
                    } else {
                        MediaRecorder.AudioSource.VOICE_COMMUNICATION
                    }
                    localEngine.setOptions(forceClassicSco, monitorEnabled)
                    localEngine.setSharedOutputRing(sharedPcmRing, lockedSampleRateHz = negotiatedSr, captureSource = captureSrc)
                    localEngine.updateParams(lastParams)
                    startHostFeederWatchdog()
                    Log.i(TAG, "Armed Tier 1 Shizuku virtual mic with A11y SharedMemory concurrent feeder (sr=${negotiatedSr}Hz, grace=${gracePeriodSec}s)")
                }
                true
            } else {
                // Graceful fallback to Tier 0 if Shizuku binding/policy failed
                usingA11ySharedFeeder = false
                localEngine.setSharedOutputRing(null)
                Log.w(TAG, "Shizuku Tier 1 virtual mic failed to arm; falling back to Tier 0 Local Mic Studio")
                localEngine.setOptions(forceClassicSco, monitorEnabled)
                localEngine.updateParams(lastParams)
                localEngine.start(16_000, lastParams.engineTier)
            }
        } else {
            usingA11ySharedFeeder = false
            stopHostFeederWatchdog()
            localEngine.setSharedOutputRing(null)
            shizukuController.setExternalFeederActive(false)
            shizukuController.stopVirtualMic()
            localEngine.setModelPath(resolveEffectiveModelPath())
            localEngine.setOptions(forceClassicSco, monitorEnabled)
            localEngine.updateParams(lastParams)
            localEngine.start(16_000, lastParams.engineTier)
        }
    }

    fun stopEngine() {
        usingA11ySharedFeeder = false
        stopHostFeederWatchdog()
        hostStateMachine.disarmService()
        localEngine.setSharedOutputRing(null)
        localEngine.resetStickyScoFallback()
        localEngine.stop()
        shizukuController.setExternalFeederActive(false)
        shizukuController.stopVirtualMic()
    }

    fun preWarm(durationSec: Int): Boolean {
        if (cellularCallActive) return false
        if (usingA11ySharedFeeder) {
            val snap = hostStateMachine.onPreWarmRequested(System.currentTimeMillis(), durationSec)
            if (snap.shouldHoldCommLink) {
                // Warm ONLY the BT comm link + silent primer + chime without holding an open AudioRecord
                // so OEM recorders (e.g. Samsung Voice Recorder) never block with "another app is using the mic".
                localEngine.preWarmBluetoothLinkOnly()
            }
            return true
        }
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
        engineTier: Int
    ) {
        val prevTier = lastParams.engineTier
        val packet = DspParamPacket(
            bypass = bypass,
            monitorResidual = monitorResidual,
            hpfEnabled = hpfEnabled,
            eqEnabled = eqEnabled,
            vocalCompressorEnabled = vocalCompressorEnabled,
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
        if (prevTier != engineTier) {
            val effectivePath = if (engineTier == 1) resolveEffectiveModelPath() else gtcrnModelPath
            localEngine.reconfigureTier(engineTier, effectivePath)
            if (shizukuController.isBound) {
                shizukuController.reconfigureDsp(activeTier1SampleRateHz, engineTier, effectivePath)
            }
        }
    }

    fun loadGtcrnModel(modelPath: String?): Boolean {
        val effective = if (modelPath.isNullOrBlank()) resolveEffectiveModelPath() else modelPath
        gtcrnModelPath = effective
        var ok = localEngine.loadGtcrnModel(effective)
        if (shizukuController.isBound) {
            ok = shizukuController.reconfigureDsp(activeTier1SampleRateHz, 1, effective) == NativeBudsDsp.STATUS_OK || ok
        }
        return ok
    }

    fun readMeters(outMeters73: FloatArray): Int {
        if (usingA11ySharedFeeder) {
            return localEngine.readMeters(outMeters73)
        }
        if (shizukuController.isBound && activeRoutingMode != AudioPolicyConstants.MODE_TIER0_LOCAL) {
            val rc = shizukuController.readMeters(outMeters73)
            if (rc > 0) return rc
        }
        return localEngine.readMeters(outMeters73)
    }

    fun getStatusFlags(outStatus12: IntArray): Int {
        if (outStatus12.size < 12) return -3
        if (usingA11ySharedFeeder && shizukuController.isBound) {
            val rc = shizukuController.getStatusFlags(outStatus12)
            if (rc == 0) {
                val snap = hostStateMachine.snapshot()
                outStatus12[BudsAudioUserService.IDX_ROUTING_STATE] =
                    if (cellularCallActive) OnDemandRoutingState.CELLULAR_HANDOFF.code else snap.state.code
                outStatus12[BudsAudioUserService.IDX_CAPTURE_ACTIVE] = if (localEngine.isRunning) 1 else 0
                outStatus12[BudsAudioUserService.IDX_PCM_VERIFIED] =
                    if (localEngine.isPcmVerified || localEngine.isBtLinkWarmed) 1 else 0
                outStatus12[BudsAudioUserService.IDX_ACTIVE_SAMPLE_RATE] = localEngine.sampleRateHz
                outStatus12[BudsAudioUserService.IDX_BT_TRANSPORT_KIND] = localEngine.transportKind
                outStatus12[BudsAudioUserService.IDX_ACTIVE_TIER] = localEngine.tier
                outStatus12[BudsAudioUserService.IDX_FALLBACK_RNNOISE] = if (localEngine.isFallbackToRnnoise) 1 else 0
                outStatus12[BudsAudioUserService.IDX_HOTSWAP_COUNT] =
                    outStatus12[BudsAudioUserService.IDX_HOTSWAP_COUNT] + localEngine.hotswapRecoveries
                outStatus12[BudsAudioUserService.IDX_CELLULAR_HANDOFF] = if (cellularCallActive) 1 else 0
                return 0
            }
        }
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

    @Volatile
    private var cachedA2dpSummary: String = ""

    @Volatile
    private var cachedA2dpSummaryAtMs: Long = 0L

    fun getA2dpCodecSummary(): String {
        val now = System.currentTimeMillis()
        if (cachedA2dpSummary.isNotEmpty() && now - cachedA2dpSummaryAtMs < 5_000L) {
            return cachedA2dpSummary
        }
        cachedA2dpSummary = a2dpRestorer.refreshActiveCodecSummary()
        cachedA2dpSummaryAtMs = now
        return cachedA2dpSummary
    }

    fun applyA2dpCodecPreference(codecType: Int, sampleRateMask: Int, bitsPerSampleMask: Int): Boolean {
        cachedA2dpSummaryAtMs = 0L
        return a2dpRestorer.applyPreferredCodec(codecType, sampleRateMask, bitsPerSampleMask)
    }

    fun setAbsoluteVolumeEnabled(enabled: Boolean): Boolean =
        shizukuController.setAbsoluteVolumeEnabled(enabled)

    private fun startHostFeederWatchdog() {
        stopHostFeederWatchdog()
        val ht = HandlerThread("BudsHostFeederWatchdog").apply { start() }
        val handler = Handler(ht.looper)
        hostWatchdogThread = ht
        hostWatchdogHandler = handler

        val cb = object : AudioManager.AudioRecordingCallback() {
            override fun onRecordingConfigChanged(configs: MutableList<AudioRecordingConfiguration>?) {
                handleHostRecordingConfigs(configs ?: emptyList())
            }
        }
        hostRecordingCallback = cb
        audioManager.registerAudioRecordingCallback(cb, handler)

        val tick = object : Runnable {
            override fun run() {
                if (usingA11ySharedFeeder) {
                    val snap = hostStateMachine.onTick(System.currentTimeMillis())
                    if (!snap.shouldHoldCommLink &&
                        (localEngine.isRunning || localEngine.isBtLinkWarmed) &&
                        !localEngine.isRecordingMemo
                    ) {
                        Log.i(TAG, "Host A11y feeder grace/pre-warm expired -> releasing BT comm link to restore high-res media")
                        localEngine.stop()
                    }
                    hostWatchdogHandler?.postDelayed(this, 1000L)
                }
            }
        }
        handler.postDelayed(tick, 1000L)
    }

    private fun stopHostFeederWatchdog() {
        hostRecordingCallback?.let {
            try {
                audioManager.unregisterAudioRecordingCallback(it)
            } catch (_: Throwable) {
            }
        }
        hostRecordingCallback = null
        hostWatchdogHandler?.removeCallbacksAndMessages(null)
        hostWatchdogHandler = null
        hostWatchdogThread?.quitSafely()
        hostWatchdogThread = null
    }

    private fun handleHostRecordingConfigs(configs: List<AudioRecordingConfiguration>) {
        if (!usingA11ySharedFeeder || cellularCallActive) return
        val now = System.currentTimeMillis()
        var externalCaptureActive = false
        val ownSessionId = localEngine.activeAudioSessionId
        for (cfg in configs) {
            if (ownSessionId != 0 && cfg.clientAudioSessionId == ownSessionId) {
                continue
            }
            val src = cfg.clientAudioSource
            // Ignore our own capture session; react to external non-call apps
            if (src == AudioPolicyConstants.SOURCE_MIC ||
                src == AudioPolicyConstants.SOURCE_VOICE_RECOGNITION ||
                src == AudioPolicyConstants.SOURCE_DEFAULT ||
                src == AudioPolicyConstants.SOURCE_CAMCORDER
            ) {
                externalCaptureActive = true
            }
        }
        if (externalCaptureActive) {
            val snap = hostStateMachine.onWhitelistedCaptureStarted(now, null)
            if (snap.shouldCaptureAndProcess && !localEngine.isRunning) {
                Log.i(TAG, "External non-call recorder detected -> starting A11y SharedMemory Buds capture (${activeTier1SampleRateHz} Hz)")
                localEngine.start(activeTier1SampleRateHz, lastParams.engineTier)
            }
        } else if (hostStateMachine.state == OnDemandRoutingState.ACTIVE_CAPTURE) {
            hostStateMachine.onWhitelistedCaptureStopped(now)
            // Release AudioRecord immediately while keeping BT comm link warm for Grace Period
            // so back-to-back Samsung Voice Recorder clips never hit "another app is using the mic".
            if (localEngine.isRunning && !localEngine.isRecordingMemo) {
                Log.i(TAG, "External recorder stopped -> pausing AudioRecord while keeping BT comm link warm for ${gracePeriodSec}s grace")
                localEngine.pauseCaptureKeepLinkWarm()
            }
        }
    }

    private fun onShizukuServiceDisconnected() {
        Log.w(TAG, "Shizuku UserService disconnected -> disarming host feeder cleanly")
        usingA11ySharedFeeder = false
        stopHostFeederWatchdog()
        hostStateMachine.disarmService()
        localEngine.setSharedOutputRing(null)
        if (!localEngine.isRecordingMemo) {
            localEngine.stop()
        }
    }

    private fun onCellularCallStateChanged(callState: Int) {
        cellularCallActive = (callState == TelephonyCallStates.CALL_STATE_OFFHOOK)
        hostStateMachine.onCellularCallStateChanged(callState, System.currentTimeMillis())
        if (cellularCallActive) {
            Log.i(TAG, "CALL_STATE_OFFHOOK -> suspending local & Shizuku Mic Studio for SM-R640 cellular handoff")
            localEngine.stop()
        }
        shizukuController.notifyCellularCallState(callState)
    }

    fun dispose() {
        stopHostFeederWatchdog()
        callGuard.stop()
        localEngine.setSharedOutputRing(null)
        localEngine.dispose()
        shizukuController.setExternalFeederActive(false)
        shizukuController.unbind()
        sharedPcmRing?.close()
        sharedPcmRing = null
    }
}
