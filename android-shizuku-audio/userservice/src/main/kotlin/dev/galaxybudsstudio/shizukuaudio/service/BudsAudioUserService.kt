package dev.galaxybudsstudio.shizukuaudio.service

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioRecordingConfiguration
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Binder
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.util.Log
import dev.galaxybudsstudio.shizukuaudio.IBudsAudioService
import dev.galaxybudsstudio.shizukuaudio.dsp.DspParamPacket
import dev.galaxybudsstudio.shizukuaudio.dsp.NativeBudsDsp
import dev.galaxybudsstudio.shizukuaudio.dsp.SharedPcmRingBuffer
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin

/**
 * Shizuku `UserService` (UID 2000) hosting the rootless Android 13–17 `AudioPolicy` virtual
 * microphone bridge.
 *
 * Security & Real-Time Invariants:
 * - Every Binder entrypoint checks `CallerSignatureVerifier.verifyCaller()` once pinned.
 * - `libbuds_mic_dsp.so` loads directly in-process via `NativeBudsDsp` (zero PCM over Binder).
 * - Uses pre-allocated direct `ByteBuffer`s (`allocateDirect`) for zero-GC audio loop execution.
 * - Immediately tears down `AudioPolicy` and `clearCommunicationDevice()` on `CALL_STATE_OFFHOOK`.
 */
class BudsAudioUserService(private val hostContext: Context) : IBudsAudioService.Stub() {
    companion object {
        private const val TAG = "BudsAudioUserService"
        private const val BT_SETTLE_MS = 500L
        private const val PREBUFFER_BLOCK_SAMPLES = 480 // 10 ms at 48 kHz / 30 ms at 16 kHz

        // Status array indices returned by getStatusFlags(int[12])
        const val IDX_ROUTING_STATE = 0
        const val IDX_CAPTURE_ACTIVE = 1
        const val IDX_POLICY_REGISTERED = 2
        const val IDX_PCM_VERIFIED = 3
        const val IDX_CLIENT_SILENCED = 4
        const val IDX_ACTIVE_SAMPLE_RATE = 5
        const val IDX_BT_TRANSPORT_KIND = 6 // 0=unknown, 1=SCO 16k, 2=LE Audio 32k/48k
        const val IDX_ACTIVE_TIER = 7
        const val IDX_FALLBACK_RNNOISE = 8
        const val IDX_ROUTING_MODE = 9
        const val IDX_HOTSWAP_COUNT = 10
        const val IDX_CELLULAR_HANDOFF = 11

        // Single active service owner per UID 2000 Shizuku process so rebinding after a host
        // force-stop cleanly shuts down any previous instance's threads and AudioPolicy mix.
        private val activeProcessOwner = AtomicReference<BudsAudioUserService?>(null)
    }

    private fun claimProcessOwnership() {
        val prev = activeProcessOwner.getAndSet(this)
        if (prev != null && prev !== this) {
            Log.i(TAG, "Replacing previous BudsAudioUserService instance -> tearing down orphaned threads & AudioPolicy")
            prev.stopVirtualMicInternal()
        }
        killStalePeerUserServices()
    }

    /**
     * Scans `/proc/<pid>/cmdline` for any lingering zombie `:buds_audio_service` UID 2000 process
     * left behind by an earlier crash or host force-stop and terminates it so Android's
     * AudioService immediately unregisters any orphaned `AudioPolicy` mix ahead of ours.
     */
    private fun killStalePeerUserServices() {
        val myPid = Process.myPid()
        var killedAny = false
        try {
            val procDir = java.io.File("/proc")
            val entries = procDir.listFiles() ?: return
            for (entry in entries) {
                val pid = entry.name.toIntOrNull() ?: continue
                if (pid == myPid || pid <= 1) continue
                val cmdlineFile = java.io.File(entry, "cmdline")
                val cmdline = try {
                    cmdlineFile.readText().replace('\u0000', ' ').trim()
                } catch (_: Throwable) {
                    continue
                }
                if (cmdline.contains(":buds_audio_service")) {
                    Log.w(TAG, "Terminating stale zombie UserService pid=$pid ($cmdline)")
                    try {
                        Process.killProcess(pid)
                        killedAny = true
                    } catch (t: Throwable) {
                        Log.w(TAG, "Failed to kill stale pid=$pid: ${t.message}")
                    }
                }
            }
            if (killedAny) {
                // Allow AudioService Binder death recipient to finish unregistering orphaned mixes
                Thread.sleep(120L)
            }
        } catch (t: Throwable) {
            Log.w(TAG, "killStalePeerUserServices scan error: ${t.message}")
        }
    }

    private val fakeContext = FakeContext(hostContext)
    private val audioManager = fakeContext.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val policyBridge = AudioPolicyReflectionBridge(fakeContext, audioManager)
    private val stateMachine = OnDemandRoutingStateMachine()

    init {
        // Immediately reap any zombie :buds_audio_service process left over from a prior crash/install
        killStalePeerUserServices()
    }

    private val lock = Any()
    private val dspHandle = AtomicLong(0L)
    private val loopRunning = AtomicBoolean(false)
    private val captureActive = AtomicBoolean(false)
    private val clientSilenced = AtomicBoolean(false)
    private val fallbackToRnnoise = AtomicBoolean(false)
    private val activeSampleRateHz = AtomicInteger(16_000)
    private val btTransportKind = AtomicInteger(0)
    private val activeTier = AtomicInteger(0)
    private val hotswapCount = AtomicInteger(0)

    @Volatile
    private var pinnedCertSha256: String? = null

    @Volatile
    private var hostAppUid: Int = -1

    @Volatile
    private var routingMode: Int = AudioPolicyConstants.MODE_TIER1_NON_CALL_HYBRID

    @Volatile
    private var forceClassicSco: Boolean = false

    @Volatile
    private var lastParams = DspParamPacket()

    @Volatile
    private var modelPath: String? = null

    @Volatile
    private var sharedPcmRing: SharedPcmRingBuffer? = null

    private val externalFeederActive = AtomicBoolean(false)
    private var sharedPumpThread: Thread? = null
    private val sharedPumpRunning = AtomicBoolean(false)

    private var whitelistedPackages: Set<String> = emptySet()
    private var audioThread: Thread? = null
    private var primerTrack: AudioTrack? = null
    private var watchdogThread: HandlerThread? = null
    private var watchdogHandler: Handler? = null
    private var recordingCallback: AudioManager.AudioRecordingCallback? = null

    private fun enforceCallerOrThrow() {
        val pinned = pinnedCertSha256 ?: return
        val uid = Binder.getCallingUid()
        if (!CallerSignatureVerifier.verifyCaller(hostContext, uid, pinned)) {
            throw SecurityException("Caller UID $uid failed APK signing-certificate verification")
        }
    }

    override fun getAbiVersion(): Int {
        enforceCallerOrThrow()
        return if (NativeBudsDsp.isLibraryLoaded) {
            NativeBudsDsp.nativeAbiVersion()
        } else {
            NativeBudsDsp.EXPECTED_ABI_VERSION
        }
    }

    override fun verifyCallerCertificate(expectedSha256Hex: String?): Boolean {
        val uid = Binder.getCallingUid()
        if (expectedSha256Hex.isNullOrBlank()) return false
        val ok = CallerSignatureVerifier.verifyCaller(hostContext, uid, expectedSha256Hex)
        if (ok) {
            pinnedCertSha256 = CallerSignatureVerifier.normalizeDigest(expectedSha256Hex)
        }
        return ok
    }

    override fun configureSession(
        hostUid: Int,
        routingMode: Int,
        sampleRateHz: Int,
        engineTier: Int,
        modelPath: String?,
        forceClassicSco: Boolean,
        gracePeriodSec: Int,
        whitelistedPackages: Array<out String>?
    ): Int {
        enforceCallerOrThrow()
        synchronized(lock) {
            this.hostAppUid = if (hostUid > 0) hostUid else Binder.getCallingUid()
            this.routingMode = routingMode
            this.forceClassicSco = forceClassicSco
            this.modelPath = modelPath
            this.whitelistedPackages = whitelistedPackages?.map { it.lowercase() }?.toSet() ?: emptySet()
            stateMachine.setGracePeriodSec(gracePeriodSec)

            val sr = normalizeSupportedRate(sampleRateHz)
            activeSampleRateHz.set(sr)
            activeTier.set(engineTier)
            ensureDspHandleLocked(sr, engineTier, modelPath)
            return NativeBudsDsp.STATUS_OK
        }
    }

    override fun startVirtualMic(): Int {
        enforceCallerOrThrow()
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            return -10 // API 33+ required
        }
        val callerUid = Binder.getCallingUid()
        claimProcessOwnership()
        return withShellIdentity {
            synchronized(lock) {
                if (hostAppUid <= 0) {
                    hostAppUid = callerUid
                }
                val snap = stateMachine.armService()
                if (snap.state == OnDemandRoutingState.CELLULAR_HANDOFF) {
                    return@withShellIdentity -11 // Cellular call active
                }

                val spec = AudioPolicyRuleSpec.build(hostAppUid, routingMode)
                val sr = activeSampleRateHz.get()
                ensureDspHandleLocked(sr, activeTier.get(), modelPath)

                if (!policyBridge.register(spec, sr)) {
                    return@withShellIdentity -12
                }

                if (externalFeederActive.get() && sharedPcmRing != null) {
                    startSharedPumpLocked()
                } else {
                    startWatchdogLocked()
                }
                NativeBudsDsp.STATUS_OK
            }
        }
    }

    override fun stopVirtualMic(): Int {
        enforceCallerOrThrow()
        stopVirtualMicInternal()
        return NativeBudsDsp.STATUS_OK
    }

    private fun stopVirtualMicInternal() {
        withShellIdentity {
            synchronized(lock) {
                stateMachine.disarmService()
                stopSharedPumpLocked()
                stopCaptureLoopLocked()
                stopWatchdogLocked()
                policyBridge.unregister()
                AudioPolicyReflectionBridge.unregisterAllProcessPolicies()
                releaseBluetoothCommDevice()
            }
        }
    }

    override fun preWarm(durationSec: Int): Int {
        enforceCallerOrThrow()
        val callerUid = Binder.getCallingUid()
        claimProcessOwnership()
        return withShellIdentity {
            synchronized(lock) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return@withShellIdentity -10
                if (hostAppUid <= 0) hostAppUid = callerUid
                if (!policyBridge.isRegistered && hostAppUid > 0) {
                    val spec = AudioPolicyRuleSpec.build(hostAppUid, routingMode)
                    val sr = activeSampleRateHz.get()
                    ensureDspHandleLocked(sr, activeTier.get(), modelPath)
                    if (policyBridge.register(spec, sr)) {
                        stateMachine.armService()
                        startWatchdogLocked()
                    }
                }
                val snap = stateMachine.onPreWarmRequested(System.currentTimeMillis(), durationSec)
                if (snap.shouldCaptureAndProcess) {
                    ensureCaptureLoopStartedLocked(playChimeOnReady = true)
                }
                NativeBudsDsp.STATUS_OK
            }
        }
    }

    override fun updateDspParams(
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
    ): Int {
        enforceCallerOrThrow()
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
        val h = dspHandle.get()
        return if (h != 0L) packet.applyTo(h) else NativeBudsDsp.STATUS_OK
    }

    override fun reconfigureDsp(sampleRateHz: Int, engineTier: Int, modelPath: String?): Int {
        enforceCallerOrThrow()
        synchronized(lock) {
            this.modelPath = modelPath
            val sr = normalizeSupportedRate(sampleRateHz)
            activeSampleRateHz.set(sr)
            activeTier.set(engineTier)
            val h = dspHandle.get()
            if (h == 0L || !NativeBudsDsp.isLibraryLoaded) {
                return ensureDspHandleLocked(sr, engineTier, modelPath)
            }
            val rc = NativeBudsDsp.nativeReconfigure(h, sr, engineTier, modelPath)
            fallbackToRnnoise.set(rc == NativeBudsDsp.STATUS_FALLBACK_RNNOISE)
            return rc
        }
    }

    override fun readMeters(outMeters73: FloatArray?): Int {
        enforceCallerOrThrow()
        if (outMeters73 == null || outMeters73.size < NativeBudsDsp.METER_FLOAT_COUNT) return -3
        val h = dspHandle.get()
        if (h == 0L || !NativeBudsDsp.isLibraryLoaded) return -1
        return NativeBudsDsp.nativeReadMeters(h, outMeters73)
    }

    override fun getStatusFlags(outStatus12: IntArray?): Int {
        enforceCallerOrThrow()
        if (outStatus12 == null || outStatus12.size < 12) return -3
        val snap = stateMachine.snapshot()
        outStatus12[IDX_ROUTING_STATE] = snap.state.code
        outStatus12[IDX_CAPTURE_ACTIVE] = if (captureActive.get()) 1 else 0
        outStatus12[IDX_POLICY_REGISTERED] = if (policyBridge.isRegistered) 1 else 0
        outStatus12[IDX_PCM_VERIFIED] = if (snap.pcmVerified) 1 else 0
        outStatus12[IDX_CLIENT_SILENCED] = if (clientSilenced.get()) 1 else 0
        outStatus12[IDX_ACTIVE_SAMPLE_RATE] = activeSampleRateHz.get()
        outStatus12[IDX_BT_TRANSPORT_KIND] = btTransportKind.get()
        outStatus12[IDX_ACTIVE_TIER] = activeTier.get()
        outStatus12[IDX_FALLBACK_RNNOISE] = if (fallbackToRnnoise.get()) 1 else 0
        outStatus12[IDX_ROUTING_MODE] = routingMode
        outStatus12[IDX_HOTSWAP_COUNT] = hotswapCount.get()
        outStatus12[IDX_CELLULAR_HANDOFF] =
            if (snap.state == OnDemandRoutingState.CELLULAR_HANDOFF) 1 else 0
        return NativeBudsDsp.STATUS_OK
    }

    override fun notifyCellularCallState(callState: Int) {
        enforceCallerOrThrow()
        withShellIdentity {
            synchronized(lock) {
                val snap = stateMachine.onCellularCallStateChanged(callState, System.currentTimeMillis())
                if (snap.state == OnDemandRoutingState.CELLULAR_HANDOFF) {
                    Log.i(TAG, "CALL_STATE_OFFHOOK -> tearing down AudioPolicy virtual mic for SM-R640 hardware handoff")
                    stopSharedPumpLocked()
                    stopCaptureLoopLocked()
                    policyBridge.unregister()
                    releaseBluetoothCommDevice()
                } else if (callState == TelephonyCallStates.CALL_STATE_IDLE && snap.shouldRegisterAudioPolicy && !policyBridge.isRegistered) {
                    val spec = AudioPolicyRuleSpec.build(hostAppUid, routingMode)
                    if (policyBridge.register(spec, activeSampleRateHz.get()) &&
                        externalFeederActive.get() &&
                        sharedPcmRing != null
                    ) {
                        startSharedPumpLocked()
                    }
                }
            }
        }
    }

    override fun setAbsoluteVolumeEnabled(enabled: Boolean): Boolean {
        enforceCallerOrThrow()
        return withShellIdentity {
            try {
                // Shell UID 2000 can toggle persist.bluetooth.disableabsvolume via Settings / system prop
                val disableFlag = if (enabled) "0" else "1"
                val proc = Runtime.getRuntime().exec(
                    arrayOf("setprop", "persist.bluetooth.disableabsvolume", disableFlag)
                )
                proc.waitFor(2, TimeUnit.SECONDS) && proc.exitValue() == 0
            } catch (t: Throwable) {
                Log.w(TAG, "setAbsoluteVolumeEnabled failed: ${t.message}")
                false
            }
        }
    }

    override fun attachSharedPcmRing(sharedRingBundle: Bundle?, sampleRateHz: Int): Int {
        enforceCallerOrThrow()
        synchronized(lock) {
            stopSharedPumpLocked()
            sharedPcmRing?.close()
            sharedPcmRing = SharedPcmRingBuffer.attachFromBundle(sharedRingBundle)
            if (sharedPcmRing == null) {
                externalFeederActive.set(false)
                return -2
            }
            if (sampleRateHz > 0) {
                activeSampleRateHz.set(normalizeSupportedRate(sampleRateHz))
            }
            Log.i(TAG, "Attached SharedMemory SPSC PCM ring (sr=${activeSampleRateHz.get()})")
            return NativeBudsDsp.STATUS_OK
        }
    }

    override fun setExternalFeederActive(active: Boolean) {
        enforceCallerOrThrow()
        synchronized(lock) {
            externalFeederActive.set(active && sharedPcmRing != null)
            if (externalFeederActive.get()) {
                // Stop internal UID 2000 AudioRecord so it never competes with host app's A11y capture
                stopCaptureLoopLocked()
                releaseBluetoothCommDevice()
                if (policyBridge.isRegistered) {
                    startSharedPumpLocked()
                }
            } else {
                stopSharedPumpLocked()
            }
        }
    }

    private inline fun <T> withShellIdentity(block: () -> T): T {
        val token = Binder.clearCallingIdentity()
        return try {
            block()
        } finally {
            Binder.restoreCallingIdentity(token)
        }
    }

    override fun destroy() {
        Log.i(TAG, "BudsAudioUserService.destroy() -> tearing down AudioPolicy and exiting UID 2000 process")
        synchronized(lock) {
            stopVirtualMicInternal()
            sharedPcmRing?.close()
            sharedPcmRing = null
            val h = dspHandle.getAndSet(0L)
            if (h != 0L && NativeBudsDsp.isLibraryLoaded) {
                NativeBudsDsp.nativeDestroy(h)
            }
        }
        // Per Shizuku UserService lifecycle contract: explicitly exit the app_process JVM so
        // non-daemon audio threads never leave zombie UID 2000 processes holding AudioPolicies.
        Thread({
            try {
                Thread.sleep(50L)
            } catch (_: InterruptedException) {
            }
            kotlin.system.exitProcess(0)
        }, "BudsUserServiceExit").start()
    }

    private fun startSharedPumpLocked() {
        if (sharedPumpRunning.get()) return
        val ring = sharedPcmRing ?: return
        ring.reset()
        sharedPumpRunning.set(true)
        val sr = activeSampleRateHz.get().coerceIn(8_000, 48_000)
        val blockSamples20ms = (sr / 50).coerceAtLeast(160)
        val fadeTargetSamples = (sr / 200).coerceAtLeast(40) // exact 5 ms fade-in at any sample rate
        val t = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            val scratch = ByteArray(blockSamples20ms * 4) // 40 ms max read chunk
            // Keep AUDIO_DEVICE_IN_REMOTE_SUBMIX continuously connected while Tier 1 is armed
            // by feeding virtual-sink silence when idle (zero impact on A2DP/LE Audio media playback).
            // Prevents AudioFlinger underrun-disconnect and eliminates mid-recording bottom-mic switches.
            val silenceBlock = ByteArray(blockSamples20ms * 2) // exact 20 ms @ sr mono PCM16
            var wasIdle = true
            Log.i(TAG, "SharedMemory PCM injector pump started (sr=${sr}Hz, continuous r_submix keepalive)")
            try {
                while (sharedPumpRunning.get()) {
                    val n = ring.read(scratch, scratch.size)
                    val track = policyBridge.injectionTrack
                    if (n > 0) {
                        if (wasIdle) {
                            // 5 ms click-free fade-in
                            val fadeSamples = (n / 2).coerceAtMost(fadeTargetSamples)
                            for (i in 0 until fadeSamples) {
                                val lo = scratch[i * 2].toInt() and 0xFF
                                val hi = scratch[i * 2 + 1].toInt()
                                val sample = (hi shl 8) or lo
                                val scaled = (sample * i) / fadeSamples
                                scratch[i * 2] = (scaled and 0xFF).toByte()
                                scratch[i * 2 + 1] = ((scaled shr 8) and 0xFF).toByte()
                            }
                            wasIdle = false
                        }
                        captureActive.set(true)
                        track?.write(scratch, 0, n, AudioTrack.WRITE_BLOCKING)
                    } else {
                        wasIdle = true
                        captureActive.set(false)
                        if (track != null) {
                            track.write(silenceBlock, 0, silenceBlock.size, AudioTrack.WRITE_BLOCKING)
                        } else {
                            Thread.sleep(10L)
                        }
                    }
                }
            } catch (_: InterruptedException) {
            } catch (ex: Throwable) {
                Log.w(TAG, "SharedMemory PCM pump error: ${ex.message}")
            } finally {
                captureActive.set(false)
                Log.i(TAG, "SharedMemory PCM injector pump stopped")
            }
        }, "BudsShmInjectorPump")
        t.priority = Thread.MAX_PRIORITY
        sharedPumpThread = t
        t.start()
    }

    private fun stopSharedPumpLocked() {
        sharedPumpRunning.set(false)
        sharedPumpThread?.interrupt()
        try {
            sharedPumpThread?.join(1000L)
        } catch (_: InterruptedException) {
        }
        sharedPumpThread = null
    }

    private fun ensureDspHandleLocked(sr: Int, tier: Int, path: String?): Int {
        if (!NativeBudsDsp.isLibraryLoaded) return -1
        val existing = dspHandle.get()
        if (existing != 0L) {
            val rc = NativeBudsDsp.nativeReconfigure(existing, sr, tier, path)
            fallbackToRnnoise.set(rc == NativeBudsDsp.STATUS_FALLBACK_RNNOISE)
            lastParams.applyTo(existing)
            return rc
        }
        val created = NativeBudsDsp.nativeCreate(sr, tier, path)
        if (created == 0L) return -2
        dspHandle.set(created)
        lastParams.applyTo(created)
        return NativeBudsDsp.STATUS_OK
    }

    private fun startWatchdogLocked() {
        stopWatchdogLocked()
        val ht = HandlerThread("BudsAudioWatchdog").apply { start() }
        val handler = Handler(ht.looper)
        watchdogThread = ht
        watchdogHandler = handler

        val cb = object : AudioManager.AudioRecordingCallback() {
            override fun onRecordingConfigChanged(configs: MutableList<AudioRecordingConfiguration>?) {
                handleRecordingConfigs(configs ?: emptyList())
            }
        }
        recordingCallback = cb
        audioManager.registerAudioRecordingCallback(cb, handler)

        // Periodic 1 s tick to release grace period / pre-warm back to Idle (Media Protected)
        val tickRunnable = object : Runnable {
            override fun run() {
                synchronized(lock) {
                    val snap = stateMachine.onTick(System.currentTimeMillis())
                    if (!snap.shouldHoldCommLink && loopRunning.get()) {
                        Log.i(TAG, "Grace/Pre-warm expired -> releasing BT comm link to restore high-res media")
                        stopCaptureLoopLocked()
                        releaseBluetoothCommDevice()
                    }
                }
                watchdogHandler?.postDelayed(this, 1000L)
            }
        }
        handler.postDelayed(tickRunnable, 1000L)
    }

    private fun stopWatchdogLocked() {
        recordingCallback?.let {
            try {
                audioManager.unregisterAudioRecordingCallback(it)
            } catch (_: Throwable) {
            }
        }
        recordingCallback = null
        watchdogHandler?.removeCallbacksAndMessages(null)
        watchdogHandler = null
        watchdogThread?.quitSafely()
        watchdogThread = null
    }

    private fun handleRecordingConfigs(configs: List<AudioRecordingConfiguration>) {
        val now = System.currentTimeMillis()
        var externalCaptureDetected = false
        var ourCaptureSilenced = false

        for (cfg in configs) {
            val source = cfg.clientAudioSource
            val silenced = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) cfg.isClientSilenced else false

            if (routingMode == AudioPolicyConstants.MODE_TIER1_VOIP_EXPERIMENTAL) {
                if (source == AudioPolicyConstants.SOURCE_VOICE_COMMUNICATION) {
                    externalCaptureDetected = true
                }
                if (silenced && (source == AudioPolicyConstants.SOURCE_MIC || source == AudioPolicyConstants.SOURCE_UNPROCESSED)) {
                    ourCaptureSilenced = true
                }
            } else {
                if (source == AudioPolicyConstants.SOURCE_MIC ||
                    source == AudioPolicyConstants.SOURCE_VOICE_RECOGNITION ||
                    source == AudioPolicyConstants.SOURCE_DEFAULT ||
                    source == AudioPolicyConstants.SOURCE_CAMCORDER
                ) {
                    externalCaptureDetected = true
                }
            }
        }

        clientSilenced.set(ourCaptureSilenced)

        synchronized(lock) {
            if (externalCaptureDetected) {
                val snap = stateMachine.onWhitelistedCaptureStarted(now, null)
                if (snap.shouldCaptureAndProcess) {
                    ensureCaptureLoopStartedLocked(playChimeOnReady = false)
                }
            } else if (stateMachine.state == OnDemandRoutingState.ACTIVE_CAPTURE) {
                stateMachine.onWhitelistedCaptureStopped(now)
            }
        }
    }

    private fun ensureCaptureLoopStartedLocked(playChimeOnReady: Boolean) {
        if (loopRunning.get()) return
        loopRunning.set(true)
        val spec = AudioPolicyRuleSpec.build(hostAppUid, routingMode)
        val t = Thread({ runCaptureProcessInjectLoop(spec, playChimeOnReady) }, "BudsShizukuDspLoop")
        t.priority = Thread.MAX_PRIORITY
        audioThread = t
        t.start()
    }

    private fun stopCaptureLoopLocked() {
        loopRunning.set(false)
        stopSilentPrimer()
        try {
            audioThread?.join(1500L)
        } catch (_: InterruptedException) {
        }
        audioThread = null
        captureActive.set(false)
    }

    private fun runCaptureProcessInjectLoop(spec: AudioPolicyRuleSpec, playChimeOnReady: Boolean) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        var recorder: AudioRecord? = null
        try {
            val btDevice = selectBluetoothCommunicationDevice(spec)
            if (spec.useCommunicationDeviceRouting && btDevice != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                activateCommunicationDeviceAndSettle(btDevice)
            }
            if (spec.useSilentPrimer) {
                startSilentPrimer()
            }

            val btInputDevice = selectBluetoothInputDevice(spec)

            val sr = activeSampleRateHz.get()
            val minBytes = AudioRecord.getMinBufferSize(
                sr,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(PREBUFFER_BLOCK_SAMPLES * 4)

            recorder = ReflectiveAudioRecordFactory.createPcm16Record(
                fakeContext = fakeContext,
                audioSource = spec.rawCaptureSource,
                sampleRateHz = sr,
                bufferBytes = minBytes * 2
            )
            if (btInputDevice != null) {
                recorder.setPreferredDevice(btInputDevice)
            }
            recorder.startRecording()
            Log.i(TAG, "Opened UID 2000 capture source=${spec.rawCaptureSource} on BT input id=${btInputDevice?.id} type=${btInputDevice?.type} (routed=${recorder.routedDevice?.type})")

            // Pre-allocated direct ByteBuffers -> ZERO heap allocations inside the RT audio loop!
            val blockSamples = (sr / 50).coerceAtLeast(160) // 20 ms block
            val blockBytes = blockSamples * 2
            val inDirect = ByteBuffer.allocateDirect(blockBytes).order(ByteOrder.nativeOrder())
            val outDirect = ByteBuffer.allocateDirect(blockBytes).order(ByteOrder.nativeOrder())

            captureActive.set(true)
            var verifiedOnce = false

            while (loopRunning.get() && stateMachine.snapshot().shouldCaptureAndProcess) {
                inDirect.clear()
                val readBytes = recorder.read(inDirect, blockBytes, AudioRecord.READ_BLOCKING)
                if (readBytes <= 0) {
                    continue
                }
                val frames = readBytes / 2

                if (!verifiedOnce && hasNonZeroPcm16(inDirect, frames)) {
                    verifiedOnce = true
                    stateMachine.onPcmVerified(System.currentTimeMillis())
                    if (playChimeOnReady) {
                        playGentlePreWarmChime()
                    }
                }

                val h = dspHandle.get()
                val outSamples = if (h != 0L && NativeBudsDsp.isLibraryLoaded) {
                    NativeBudsDsp.nativeProcessDirectInt16(h, inDirect, outDirect, frames)
                } else {
                    outDirect.clear()
                    inDirect.position(0)
                    inDirect.limit(frames * 2)
                    outDirect.put(inDirect)
                    frames
                }

                if (outSamples > 0) {
                    outDirect.position(0)
                    outDirect.limit(outSamples * 2)
                    policyBridge.injectionTrack?.write(outDirect, outSamples * 2, AudioTrack.WRITE_NON_BLOCKING)
                }
            }
        } catch (t: Throwable) {
            Log.e(TAG, "Capture/DSP/Inject loop error: ${t.message}", t)
        } finally {
            captureActive.set(false)
            clearPreferredInputForPreset(MediaRecorder.AudioSource.VOICE_UPLINK)
            try {
                recorder?.stop()
            } catch (_: Throwable) {
            }
            try {
                recorder?.release()
            } catch (_: Throwable) {
            }
            stopSilentPrimer()
            loopRunning.set(false)
        }
    }

    private fun selectBluetoothCommunicationDevice(spec: AudioPolicyRuleSpec): AudioDeviceInfo? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return null
        val devices = audioManager.availableCommunicationDevices
        val ble = devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLE_HEADSET }
        val sco = devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }

        val chosen = when {
            forceClassicSco -> sco ?: ble
            spec.routingMode == AudioPolicyConstants.MODE_TIER1_NON_CALL_RAW_LE -> ble ?: sco
            else -> ble ?: sco
        }

        if (chosen != null) {
            if (chosen.type == AudioDeviceInfo.TYPE_BLE_HEADSET) {
                btTransportKind.set(2)
            } else if (chosen.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO) {
                btTransportKind.set(1)
            }
        }
        return chosen
    }

    private fun selectBluetoothInputDevice(spec: AudioPolicyRuleSpec): AudioDeviceInfo? {
        val inputs = audioManager.getDevices(AudioManager.GET_DEVICES_INPUTS)
        val bleIn = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            inputs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLE_HEADSET }
        } else {
            null
        }
        val scoIn = inputs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }
        return when {
            forceClassicSco -> scoIn ?: bleIn
            spec.routingMode == AudioPolicyConstants.MODE_TIER1_NON_CALL_RAW_LE -> bleIn ?: scoIn
            else -> bleIn ?: scoIn
        }
    }

    private fun setPreferredInputForPreset(preset: Int, inputDevice: AudioDeviceInfo) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        try {
            val attrsClass = Class.forName("android.media.AudioDeviceAttributes")
            val attrs = attrsClass.getDeclaredConstructor(AudioDeviceInfo::class.java).newInstance(inputDevice)
            val method = AudioManager::class.java.getMethod(
                "setPreferredDeviceForCapturePreset",
                Int::class.javaPrimitiveType,
                attrsClass
            )
            method.invoke(audioManager, preset, attrs)
        } catch (t: Throwable) {
            Log.w(TAG, "setPreferredDeviceForCapturePreset($preset) failed: ${t.message}")
        }
    }

    private fun clearPreferredInputForPreset(preset: Int) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        try {
            val method = AudioManager::class.java.getMethod(
                "clearPreferredDevicesForCapturePreset",
                Int::class.javaPrimitiveType
            )
            method.invoke(audioManager, preset)
        } catch (_: Throwable) {
        }
    }

    private fun activateCommunicationDeviceAndSettle(device: AudioDeviceInfo) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val latch = CountDownLatch(1)
        val listener = AudioManager.OnCommunicationDeviceChangedListener { active ->
            if (active?.id == device.id) {
                latch.countDown()
            }
        }
        try {
            audioManager.addOnCommunicationDeviceChangedListener({ it.run() }, listener)
            audioManager.setCommunicationDevice(device)
            latch.await(1500L, TimeUnit.MILLISECONDS)
            Thread.sleep(BT_SETTLE_MS)
        } catch (_: Throwable) {
        } finally {
            try {
                audioManager.removeOnCommunicationDeviceChangedListener(listener)
            } catch (_: Throwable) {
            }
        }
    }

    private fun releaseBluetoothCommDevice() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            try {
                audioManager.clearCommunicationDevice()
            } catch (_: Throwable) {
            }
        }
    }

    /**
     * Silent `AudioTrack(USAGE_VOICE_COMMUNICATION)` primer prevents the zero-PCM HAL bug on
     * Android 13–17 LE Audio headsets when capturing without an active voice-comm playback stream.
     */
    private fun startSilentPrimer() {
        stopSilentPrimer()
        try {
            val sr = 16_000
            val bufBytes = AudioTrack.getMinBufferSize(
                sr,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(1280)

            val trackBuilder = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build()
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sr)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                        .build()
                )
                .setBufferSizeInBytes(bufBytes)
                .setTransferMode(AudioTrack.MODE_STATIC)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                trackBuilder.setContext(fakeContext)
            }
            val track = trackBuilder.build()

            val silence = ByteArray(bufBytes)
            track.write(silence, 0, silence.size)
            track.setLoopPoints(0, bufBytes / 2, -1)
            track.play()
            primerTrack = track
        } catch (t: Throwable) {
            Log.w(TAG, "Silent primer start warning: ${t.message}")
        }
    }

    private fun stopSilentPrimer() {
        val t = primerTrack
        primerTrack = null
        try {
            t?.stop()
        } catch (_: Throwable) {
        }
        try {
            t?.release()
        } catch (_: Throwable) {
        }
    }

    private fun playGentlePreWarmChime() {
        try {
            val sr = 16_000
            val samples = sr / 12 // ~83 ms soft 880 Hz chime
            val pcm = ShortArray(samples)
            for (i in 0 until samples) {
                val env = sin(PI * i / samples).toFloat()
                pcm[i] = (sin(2.0 * PI * 880.0 * i / sr) * env * 4500.0).toInt().toShort()
            }
            val trackBuilder = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build()
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sr)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                        .build()
                )
                .setBufferSizeInBytes(pcm.size * 2)
                .setTransferMode(AudioTrack.MODE_STATIC)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                trackBuilder.setContext(fakeContext)
            }
            val track = trackBuilder.build()
            track.write(pcm, 0, pcm.size)
            track.play()
            Thread {
                try {
                    Thread.sleep(150L)
                    track.stop()
                    track.release()
                } catch (_: Throwable) {
                }
            }.start()
        } catch (_: Throwable) {
        }
    }

    private fun hasNonZeroPcm16(buf: ByteBuffer, frames: Int): Boolean {
        for (i in 0 until frames) {
            val sample = buf.getShort(i * 2).toInt()
            if (abs(sample) > 4) return true
        }
        return false
    }

    private fun normalizeSupportedRate(sr: Int): Int = when {
        sr <= 11_025 -> 8_000
        sr <= 24_000 -> 16_000
        sr <= 40_000 -> 32_000
        else -> 48_000
    }
}
