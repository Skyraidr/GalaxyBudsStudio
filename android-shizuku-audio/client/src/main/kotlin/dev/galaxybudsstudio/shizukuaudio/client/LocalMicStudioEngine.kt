package dev.galaxybudsstudio.shizukuaudio.client

import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import android.media.MediaRecorder
import android.net.Uri
import android.os.Build
import android.os.Process
import android.util.Log
import dev.galaxybudsstudio.shizukuaudio.dsp.DspParamPacket
import dev.galaxybudsstudio.shizukuaudio.dsp.NativeBudsDsp
import dev.galaxybudsstudio.shizukuaudio.dsp.SharedPcmRingBuffer
import java.io.File
import java.io.FileInputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs

/**
 * Tier 0 — Zero-Shizuku Local Mic Studio Engine (Android 7.0 / API 24 through Android 17 / API 37).
 *
 * Works on every Android phone with ONLY `RECORD_AUDIO` (+ `BLUETOOTH_CONNECT` on API 31+):
 * - **API 31+:** Uses `AudioManager.availableCommunicationDevices` -> `setCommunicationDevice()`
 *   (preferring `TYPE_BLE_HEADSET` unless `forceClassicSco == true`, else `TYPE_BLUETOOTH_SCO`),
 *   waits 500 ms post-callback settle, starts a silent `AudioTrack(USAGE_VOICE_COMMUNICATION)`
 *   primer (preventing zero-PCM HAL bug on LE Audio), and opens `AudioRecord(VOICE_COMMUNICATION)`.
 * - **API 24–30:** Falls back cleanly to `startBluetoothSco()` + `ACTION_SCO_AUDIO_STATE_UPDATED`
 *   and restores via `stopBluetoothSco()` on stop.
 * - Processes every block in-process via pre-allocated direct `ByteBuffer` -> `NativeBudsDsp`
 *   (`libbuds_mic_dsp.so`), supports live monitor playback, denoised **WAV** and **M4A (AAC-LC)**
 *   voice memo recording, clip playback, and Android Share-Sheet export via `FileProvider`.
 */
class LocalMicStudioEngine(private val context: Context) {
    companion object {
        private const val TAG = "LocalMicStudioEngine"
        private const val BT_SETTLE_MS = 500L
        private const val BT_SCO_SETTLE_MS = 150L
        private const val ZERO_PCM_STALL_BLOCKS = 75 // ~1.5 s of continuous 20 ms all-zero blocks after verified audio
        private const val MAX_MIDSTREAM_RECOVERIES = 4
        private const val RECORDINGS_DIR = "mic_studio_recordings"
    }

    private val audioManager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val dspHandle = AtomicLong(0L)
    private val running = AtomicBoolean(false)
    private val recordingMemo = AtomicBoolean(false)
    private val monitorEnabled = AtomicBoolean(false)
    private val pcmVerified = AtomicBoolean(false)
    private val fallbackToRnnoise = AtomicBoolean(false)
    private val btLinkWarmed = AtomicBoolean(false)
    private val keepLinkWarmOnStop = AtomicBoolean(false)
    private val stickyScoFallback = AtomicBoolean(false)
    private val activeSampleRateHz = AtomicInteger(16_000)
    private val btTransportKind = AtomicInteger(0) // 0=unknown, 1=SCO 16k, 2=LE Audio
    private val activeTier = AtomicInteger(0)
    private val hotswapCount = AtomicInteger(0)

    @Volatile
    private var forceClassicSco: Boolean = false

    @Volatile
    private var modelPath: String? = null

    @Volatile
    private var sharedOutputRing: SharedPcmRingBuffer? = null

    @Volatile
    private var lockedSampleRateHz: Int = 0

    @Volatile
    private var captureSourceOverride: Int = MediaRecorder.AudioSource.VOICE_COMMUNICATION

    private val preWarmChimePending = AtomicBoolean(false)
    private val pendingTierReconfigure = AtomicBoolean(false)
    private val activeSessionId = AtomicInteger(0)

    @Volatile
    private var lastParams = DspParamPacket()

    @Volatile
    var lastRecordedWavPath: String? = null
        private set

    @Volatile
    var lastRecordedM4aPath: String? = null
        private set

    @Volatile
    private var activeWavFile: RandomAccessFile? = null

    @Volatile
    private var activeWavPath: String? = null

    @Volatile
    private var activeWavDataBytes: Long = 0L

    private var captureThread: Thread? = null
    private var preWarmThread: Thread? = null
    private var playbackThread: Thread? = null
    private var primerTrack: AudioTrack? = null
    private var monitorTrack: AudioTrack? = null

    val isRunning: Boolean get() = running.get()
    val isRecordingMemo: Boolean get() = recordingMemo.get()
    val isPcmVerified: Boolean get() = pcmVerified.get()
    val isBtLinkWarmed: Boolean get() = btLinkWarmed.get()
    val isFallbackToRnnoise: Boolean get() = fallbackToRnnoise.get()
    val sampleRateHz: Int get() = activeSampleRateHz.get()
    val transportKind: Int get() = btTransportKind.get()
    val tier: Int get() = activeTier.get()
    val activeAudioSessionId: Int get() = activeSessionId.get()
    val hotswapRecoveries: Int get() = hotswapCount.get()

    fun armPreWarmChime() {
        preWarmChimePending.set(true)
    }

    fun resetStickyScoFallback() {
        stickyScoFallback.set(false)
    }

    /**
     * Non-blocking Pre-Warm: brings up the Bluetooth SCO / LE Audio communication link + silent
     * primer and plays a gentle confirmation chime WITHOUT opening an `AudioRecord` yet.
     *
     * This prevents OEM apps like Samsung Voice Recorder from rejecting recording with
     * "another app is using the microphone" while ensuring 0 ms BT radio handshake latency
     * the instant recording begins.
     */
    fun preWarmBluetoothLinkOnly(): Boolean {
        if (running.get()) {
            playPreWarmChime()
            return true
        }
        val existing = preWarmThread
        if (existing != null && existing.isAlive) {
            return true
        }
        val t = Thread({
            try {
                val useSco = forceClassicSco || stickyScoFallback.get() || isLeAudioSuspendedBySystem()
                val chosen = activateBluetoothRouting(forceScoOverride = useSco)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    startSilentPrimer()
                }
                if (chosen != null || Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
                    btLinkWarmed.set(true)
                    Log.i(TAG, "BT comm link pre-warmed (non-blocking, transport=${btTransportKind.get()}) -> playing confirmation chime")
                    playPreWarmChime()
                }
            } catch (t: Throwable) {
                Log.w(TAG, "preWarmBluetoothLinkOnly failed: ${t.message}")
            } finally {
                preWarmThread = null
            }
        }, "BudsBtLinkPreWarm")
        preWarmThread = t
        t.start()
        return true
    }

    /**
     * Closes the active `AudioRecord` immediately when an external recorder stops while keeping
     * the Bluetooth communication link + silent primer warm during the Grace Period so back-to-back
     * clips in Samsung Voice Recorder never hit "another app is using the microphone".
     */
    fun pauseCaptureKeepLinkWarm() {
        if (!running.get()) return
        stopMemoRecording(exportM4a = false)
        keepLinkWarmOnStop.set(true)
        running.set(false)
        try {
            captureThread?.join(1500L)
        } catch (_: InterruptedException) {
        }
        captureThread = null
        pcmVerified.set(false)
    }

    fun setOptions(forceClassicSco: Boolean, monitorEnabled: Boolean) {
        this.forceClassicSco = forceClassicSco
        this.monitorEnabled.set(monitorEnabled)
    }

    fun setSharedOutputRing(
        ring: SharedPcmRingBuffer?,
        lockedSampleRateHz: Int = 0,
        captureSource: Int = MediaRecorder.AudioSource.VOICE_COMMUNICATION
    ) {
        this.sharedOutputRing = ring
        this.lockedSampleRateHz = lockedSampleRateHz
        this.captureSourceOverride = captureSource
    }

    fun updateParams(packet: DspParamPacket): Int {
        lastParams = packet
        activeTier.set(packet.engineTier)
        val h = dspHandle.get()
        return if (h != 0L) packet.applyTo(h) else NativeBudsDsp.STATUS_OK
    }

    fun setModelPath(path: String?) {
        if (!path.isNullOrBlank()) {
            modelPath = path
        }
    }

    fun reconfigureTier(engineTier: Int, path: String?): Boolean {
        if (!path.isNullOrBlank()) {
            modelPath = path
        }
        activeTier.set(engineTier)
        val h = dspHandle.get()
        if (h == 0L || !NativeBudsDsp.isLibraryLoaded) {
            return false
        }
        if (running.get()) {
            // Defer reconfigure onto the single audio thread to avoid racing nativeProcessDirectInt16.
            pendingTierReconfigure.set(true)
            return true
        }
        val rc = NativeBudsDsp.nativeReconfigure(h, activeSampleRateHz.get(), engineTier, modelPath)
        fallbackToRnnoise.set(rc == NativeBudsDsp.STATUS_FALLBACK_RNNOISE)
        lastParams.applyTo(h)
        return rc == NativeBudsDsp.STATUS_OK
    }

    fun loadGtcrnModel(path: String?): Boolean {
        modelPath = path
        activeTier.set(1)
        val h = dspHandle.get()
        if (h == 0L || !NativeBudsDsp.isLibraryLoaded) {
            fallbackToRnnoise.set(path.isNullOrBlank())
            return !path.isNullOrBlank()
        }
        if (running.get()) {
            pendingTierReconfigure.set(true)
            return !path.isNullOrBlank()
        }
        val rc = NativeBudsDsp.nativeReconfigure(h, activeSampleRateHz.get(), 1, path)
        fallbackToRnnoise.set(rc != NativeBudsDsp.STATUS_OK)
        lastParams.applyTo(h)
        return rc == NativeBudsDsp.STATUS_OK
    }

    fun readMeters(outMeters73: FloatArray): Int {
        if (outMeters73.size < NativeBudsDsp.METER_FLOAT_COUNT) return -3
        val h = dspHandle.get()
        if (h == 0L || !NativeBudsDsp.isLibraryLoaded) return -1
        return NativeBudsDsp.nativeReadMeters(h, outMeters73)
    }

    fun start(sampleRateHz: Int = 16_000, engineTier: Int = lastParams.engineTier): Boolean {
        if (running.get()) return true
        keepLinkWarmOnStop.set(false)
        try {
            preWarmThread?.join(1500L)
        } catch (_: InterruptedException) {
        }
        val sr = normalizeRate(sampleRateHz)
        activeSampleRateHz.set(sr)
        activeTier.set(engineTier)
        pcmVerified.set(false)

        if (!ensureDspHandle(sr, engineTier, modelPath)) {
            Log.w(TAG, "libbuds_mic_dsp.so not loaded; running pass-through fallback")
        }

        running.set(true)
        val t = Thread({ runLocalCaptureLoop(sr) }, "BudsLocalMicStudio")
        t.priority = Thread.MAX_PRIORITY
        captureThread = t
        t.start()
        return true
    }

    fun stop() {
        keepLinkWarmOnStop.set(false)
        btLinkWarmed.set(false)
        stopMemoRecording(exportM4a = false)
        running.set(false)
        preWarmThread?.interrupt()
        try {
            preWarmThread?.join(500L)
        } catch (_: InterruptedException) {
        }
        preWarmThread = null
        stopSilentPrimer()
        stopMonitorTrack()
        try {
            captureThread?.join(1500L)
        } catch (_: InterruptedException) {
        }
        captureThread = null
        releaseBluetoothRouting()
        pcmVerified.set(false)
    }

    fun startMemoRecording(): String? {
        if (!running.get()) {
            start(activeSampleRateHz.get(), activeTier.get())
        }
        if (recordingMemo.get()) return activeWavPath

        return try {
            val dir = File(context.cacheDir, RECORDINGS_DIR).apply { mkdirs() }
            val stamp = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())
            val wavFile = File(dir, "buds_studio_$stamp.wav")
            val raf = RandomAccessFile(wavFile, "rw")
            writeWavHeader(raf, activeSampleRateHz.get(), 1, 16, 0L)
            activeWavDataBytes = 0L
            activeWavPath = wavFile.absolutePath
            activeWavFile = raf
            recordingMemo.set(true)
            wavFile.absolutePath
        } catch (t: Throwable) {
            Log.e(TAG, "Failed to start WAV memo recording: ${t.message}", t)
            null
        }
    }

    fun stopMemoRecording(exportM4a: Boolean = true): String? {
        if (!recordingMemo.getAndSet(false)) {
            return lastRecordedM4aPath ?: lastRecordedWavPath
        }
        val raf = activeWavFile
        val path = activeWavPath
        activeWavFile = null
        activeWavPath = null

        if (raf != null && path != null) {
            try {
                writeWavHeader(raf, activeSampleRateHz.get(), 1, 16, activeWavDataBytes)
                raf.close()
                lastRecordedWavPath = path
            } catch (t: Throwable) {
                Log.w(TAG, "Error finalizing WAV header: ${t.message}")
            }

            if (exportM4a) {
                val m4a = File(path.removeSuffix(".wav") + ".m4a")
                if (encodeWavToM4a(File(path), m4a, activeSampleRateHz.get())) {
                    lastRecordedM4aPath = m4a.absolutePath
                    return m4a.absolutePath
                }
            }
            return path
        }
        return lastRecordedWavPath
    }

    fun playLastRecording(): Boolean {
        val wavPath = lastRecordedWavPath ?: return false
        val file = File(wavPath)
        if (!file.exists() || file.length() <= 44L) return false

        stopPlayback()
        val t = Thread({
            try {
                FileInputStream(file).use { fis ->
                    val header = ByteArray(44)
                    if (fis.read(header) < 44) return@use
                    val sr = ByteBuffer.wrap(header, 24, 4).order(ByteOrder.LITTLE_ENDIAN).int
                        .coerceIn(8_000, 48_000)
                    val minBuf = AudioTrack.getMinBufferSize(
                        sr,
                        AudioFormat.CHANNEL_OUT_MONO,
                        AudioFormat.ENCODING_PCM_16BIT
                    ).coerceAtLeast(2048)

                    val track = AudioTrack.Builder()
                        .setAudioAttributes(
                            AudioAttributes.Builder()
                                .setUsage(AudioAttributes.USAGE_MEDIA)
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
                        .setBufferSizeInBytes(minBuf * 2)
                        .build()

                    track.play()
                    val chunk = ByteArray(minBuf)
                    while (!Thread.currentThread().isInterrupted) {
                        val n = fis.read(chunk)
                        if (n <= 0) break
                        track.write(chunk, 0, n)
                    }
                    track.stop()
                    track.release()
                }
            } catch (ex: Throwable) {
                Log.w(TAG, "Playback error: ${ex.message}")
            }
        }, "BudsMemoPlayback")
        playbackThread = t
        t.start()
        return true
    }

    fun stopPlayback() {
        playbackThread?.interrupt()
        playbackThread = null
    }

    /**
     * Launches Android's system Share Sheet (`ACTION_SEND`) for the latest denoised WAV or M4A clip
     * using `FileProvider` (`${context.packageName}.fileprovider`).
     */
    fun shareLastRecording(preferM4a: Boolean): Boolean {
        val targetPath = if (preferM4a) {
            lastRecordedM4aPath ?: lastRecordedWavPath
        } else {
            lastRecordedWavPath ?: lastRecordedM4aPath
        } ?: return false

        val file = File(targetPath)
        if (!file.exists()) return false

        return try {
            val mime = if (file.name.endsWith(".m4a", ignoreCase = true)) "audio/mp4" else "audio/wav"
            val authority = "${context.packageName}.fileprovider"
            val fpClass = Class.forName("androidx.core.content.FileProvider")
            val getUri = fpClass.getMethod(
                "getUriForFile",
                Context::class.java,
                String::class.java,
                File::class.java
            )
            val uri = getUri.invoke(null, context, authority, file) as Uri

            val sendIntent = Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            val chooser = Intent.createChooser(sendIntent, "Share Mic Studio Recording").apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(chooser)
            true
        } catch (t: Throwable) {
            Log.e(TAG, "Failed to open Share Sheet: ${t.message}", t)
            false
        }
    }

    fun dispose() {
        stop()
        stopPlayback()
        val h = dspHandle.getAndSet(0L)
        if (h != 0L && NativeBudsDsp.isLibraryLoaded) {
            NativeBudsDsp.nativeDestroy(h)
        }
    }

    @SuppressLint("MissingPermission")
    private fun runLocalCaptureLoop(sampleRateHz: Int) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        var recorder: AudioRecord? = null
        val sawScoDrop = AtomicBoolean(false)
        val scoReconnected = AtomicBoolean(false)
        val scoStateReceiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                val state = intent?.getIntExtra(AudioManager.EXTRA_SCO_AUDIO_STATE, -1) ?: return
                if (state == AudioManager.SCO_AUDIO_STATE_DISCONNECTED) {
                    sawScoDrop.set(true)
                } else if (state == AudioManager.SCO_AUDIO_STATE_CONNECTED && sawScoDrop.getAndSet(false)) {
                    Log.i(TAG, "BT SCO reconnected mid-session -> scheduling AudioRecord recovery")
                    scoReconnected.set(true)
                }
            }
        }
        var receiverRegistered = false
        try {
            try {
                @Suppress("DEPRECATION")
                val filter = IntentFilter(AudioManager.ACTION_SCO_AUDIO_STATE_UPDATED)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    context.registerReceiver(scoStateReceiver, filter, Context.RECEIVER_EXPORTED)
                } else {
                    context.registerReceiver(scoStateReceiver, filter)
                }
                receiverRegistered = true
            } catch (_: Throwable) {
            }

            var forceScoForRun = forceClassicSco || stickyScoFallback.get() || isLeAudioSuspendedBySystem()
            if (!forceClassicSco && forceScoForRun) {
                val reason = if (stickyScoFallback.get()) "sticky session SCO preference" else "LeAudioSuspended/BleSuspended=true"
                Log.i(TAG, "Using Classic BT SCO (16 kHz) immediately ($reason)")
            }

            var recoveryAttempt = 0
            while (running.get() && recoveryAttempt <= MAX_MIDSTREAM_RECOVERIES) {
                val preferredBt = if (recoveryAttempt == 0 && btLinkWarmed.get() && isWarmCommDeviceReady(forceScoForRun)) {
                    Log.i(TAG, "BT comm link already pre-warmed -> skipping handshake for instant capture")
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) audioManager.communicationDevice else null
                } else {
                    activateBluetoothRouting(forceScoOverride = forceScoForRun)
                }
                val targetType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    preferredBt?.type ?: audioManager.communicationDevice?.type
                } else {
                    null
                }
                val btInputDevice = selectBluetoothInputDevice(preferDeviceType = targetType, forceScoOverride = forceScoForRun)
                val targetSr = when {
                    lockedSampleRateHz > 0 -> normalizeRate(lockedSampleRateHz)
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                        preferredBt?.type == AudioDeviceInfo.TYPE_BLE_HEADSET &&
                        !forceScoForRun -> 32_000
                    else -> sampleRateHz
                }

                var effectiveSr = targetSr
                var minBuf = AudioRecord.getMinBufferSize(
                    effectiveSr,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT
                )
                if (minBuf <= 0 && effectiveSr != 16_000) {
                    effectiveSr = 16_000
                    minBuf = AudioRecord.getMinBufferSize(
                        effectiveSr,
                        AudioFormat.CHANNEL_IN_MONO,
                        AudioFormat.ENCODING_PCM_16BIT
                    )
                }
                minBuf = minBuf.coerceAtLeast(1280)

                fun buildRecorder(sr: Int, bufBytes: Int): AudioRecord {
                    val b = AudioRecord.Builder()
                        .setAudioSource(captureSourceOverride)
                        .setAudioFormat(
                            AudioFormat.Builder()
                                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                                .setSampleRate(sr)
                                .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                                .build()
                        )
                        .setBufferSizeInBytes(bufBytes)
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        b.setPrivacySensitive(false)
                    }
                    return b.build()
                }

                recorder = try {
                    buildRecorder(effectiveSr, minBuf * 2)
                } catch (t: Throwable) {
                    if (effectiveSr != 16_000) {
                        Log.w(TAG, "32 kHz LE Audio capture rejected (${t.message}), falling back to 16 kHz")
                        effectiveSr = 16_000
                        minBuf = AudioRecord.getMinBufferSize(
                            effectiveSr,
                            AudioFormat.CHANNEL_IN_MONO,
                            AudioFormat.ENCODING_PCM_16BIT
                        ).coerceAtLeast(1280)
                        buildRecorder(effectiveSr, minBuf * 2)
                    } else {
                        throw t
                    }
                }

                activeSessionId.set(recorder.audioSessionId)

                if (effectiveSr != activeSampleRateHz.get()) {
                    activeSampleRateHz.set(effectiveSr)
                    ensureDspHandle(effectiveSr, activeTier.get(), modelPath)
                }

                if (btInputDevice != null) {
                    recorder.setPreferredDevice(btInputDevice)
                } else if (preferredBt != null) {
                    recorder.setPreferredDevice(preferredBt)
                }

                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && primerTrack == null) {
                    startSilentPrimer()
                }

                // Pre-allocated direct ByteBuffers -> zero GC allocations in real-time audio loop
                val blockSamples = (effectiveSr / 50).coerceAtLeast(160)
                val blockBytes = blockSamples * 2
                val inDirect = ByteBuffer.allocateDirect(blockBytes).order(ByteOrder.nativeOrder())
                val outDirect = ByteBuffer.allocateDirect(blockBytes).order(ByteOrder.nativeOrder())
                val fileScratch = ByteArray(blockBytes)

                sawScoDrop.set(false)
                scoReconnected.set(false)
                recorder.startRecording()
                val captureStartedAtMs = System.currentTimeMillis()
                var needReopen = false
                var consecutiveZeroBlocks = 0

                while (running.get()) {
                    if (scoReconnected.getAndSet(false)) {
                        Log.i(TAG, "SCO reconnected during active capture -> reopening AudioRecord")
                        needReopen = true
                        break
                    }

                    inDirect.clear()
                    val bytesRead = recorder.read(inDirect, blockBytes, AudioRecord.READ_BLOCKING)
                    if (bytesRead < 0) {
                        Log.w(TAG, "AudioRecord.read returned error=$bytesRead -> reopening capture")
                        needReopen = true
                        break
                    }
                    if (bytesRead == 0) continue
                    val frames = bytesRead / 2
                    val nonZero = hasNonZeroPcm16(inDirect, frames)

                    if (nonZero) {
                        consecutiveZeroBlocks = 0
                        if (!pcmVerified.getAndSet(true) && preWarmChimePending.getAndSet(false)) {
                            playPreWarmChime()
                        }
                    } else {
                        consecutiveZeroBlocks++
                        if (!pcmVerified.get() &&
                            !forceScoForRun &&
                            recoveryAttempt == 0 &&
                            Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                            btTransportKind.get() == 2 &&
                            System.currentTimeMillis() - captureStartedAtMs >= 800L
                        ) {
                            Log.w(TAG, "BLE_HEADSET produced 0 non-zero PCM after 800 ms (LE Audio suspended/unavailable) -> failing over to Classic BT SCO (16 kHz, sticky for session)")
                            stickyScoFallback.set(true)
                            forceScoForRun = true
                            needReopen = true
                            break
                        }
                        if (pcmVerified.get() &&
                            consecutiveZeroBlocks >= ZERO_PCM_STALL_BLOCKS &&
                            recoveryAttempt < MAX_MIDSTREAM_RECOVERIES
                        ) {
                            Log.w(TAG, "Mid-stream zero-PCM stall ($consecutiveZeroBlocks blocks) detected -> reopening BT capture")
                            needReopen = true
                            break
                        }
                    }

                    if (pendingTierReconfigure.getAndSet(false)) {
                        ensureDspHandle(effectiveSr, activeTier.get(), modelPath)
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
                        val outBytes = outSamples * 2
                        val ring = sharedOutputRing
                        if (ring != null) {
                            ring.write(outDirect, outBytes)
                        }
                        if (monitorEnabled.get()) {
                            val mt = ensureMonitorTrack(effectiveSr)
                            outDirect.position(0)
                            outDirect.limit(outBytes)
                            mt?.write(outDirect, outBytes, AudioTrack.WRITE_NON_BLOCKING)
                        } else if (monitorTrack != null) {
                            stopMonitorTrack()
                        }

                        val raf = activeWavFile
                        if (recordingMemo.get() && raf != null && outBytes <= fileScratch.size) {
                            outDirect.position(0)
                            outDirect.get(fileScratch, 0, outBytes)
                            raf.write(fileScratch, 0, outBytes)
                            activeWavDataBytes += outBytes.toLong()
                        }
                    }
                }

                if (needReopen && running.get() && recoveryAttempt < MAX_MIDSTREAM_RECOVERIES) {
                    recoveryAttempt++
                    hotswapCount.incrementAndGet()
                    try {
                        recorder.stop()
                    } catch (_: Throwable) {
                    }
                    try {
                        recorder.release()
                    } catch (_: Throwable) {
                    }
                    recorder = null
                    activeSessionId.set(0)
                    stopSilentPrimer()
                    btLinkWarmed.set(false)
                    pcmVerified.set(false)
                    continue
                }
                break
            }
        } catch (t: Throwable) {
            Log.e(TAG, "Local capture loop error: ${t.message}", t)
        } finally {
            if (receiverRegistered) {
                try {
                    context.unregisterReceiver(scoStateReceiver)
                } catch (_: Throwable) {
                }
            }
            activeSessionId.set(0)
            preWarmChimePending.set(false)
            try {
                recorder?.stop()
            } catch (_: Throwable) {
            }
            try {
                recorder?.release()
            } catch (_: Throwable) {
            }
            stopMonitorTrack()
            if (keepLinkWarmOnStop.getAndSet(false)) {
                // Grace-period standby: keep BT comm link + silent primer warm so back-to-back clips
                // open with 0 ms radio handshake without blocking Samsung Voice Recorder's mic check.
                btLinkWarmed.set(true)
            } else {
                btLinkWarmed.set(false)
                stopSilentPrimer()
                releaseBluetoothRouting()
            }
            running.set(false)
        }
    }

    private fun isWarmCommDeviceReady(forceSco: Boolean): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return btLinkWarmed.get()
        val active = audioManager.communicationDevice ?: return false
        return if (forceSco) {
            active.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO
        } else {
            active.type == AudioDeviceInfo.TYPE_BLE_HEADSET || active.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO
        }
    }

    private fun isLeAudioSuspendedBySystem(): Boolean {
        return try {
            val le = audioManager.getParameters("LeAudioSuspended")
            val ble = audioManager.getParameters("BleSuspended")
            le.contains("true", ignoreCase = true) || ble.contains("true", ignoreCase = true)
        } catch (_: Throwable) {
            false
        }
    }

    private fun selectBluetoothInputDevice(
        preferDeviceType: Int? = null,
        forceScoOverride: Boolean = forceClassicSco
    ): AudioDeviceInfo? {
        val inputs = audioManager.getDevices(AudioManager.GET_DEVICES_INPUTS)
        val bleIn = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            inputs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLE_HEADSET }
        } else {
            null
        }
        val scoIn = inputs.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }
        if (preferDeviceType == AudioDeviceInfo.TYPE_BLUETOOTH_SCO && scoIn != null) return scoIn
        if (preferDeviceType == AudioDeviceInfo.TYPE_BLE_HEADSET && bleIn != null && !forceScoOverride) return bleIn
        return if (forceScoOverride) (scoIn ?: bleIn) else (bleIn ?: scoIn)
    }

    private fun activateBluetoothRouting(forceScoOverride: Boolean = forceClassicSco): AudioDeviceInfo? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val devices = audioManager.availableCommunicationDevices
            val ble = devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLE_HEADSET }
            val sco = devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }
            val chosen = if (forceScoOverride) (sco ?: ble) else (ble ?: sco)
            if (chosen != null) {
                btTransportKind.set(if (chosen.type == AudioDeviceInfo.TYPE_BLE_HEADSET) 2 else 1)
                val latch = CountDownLatch(1)
                val listener = AudioManager.OnCommunicationDeviceChangedListener { active ->
                    if (active?.id == chosen.id) latch.countDown()
                }
                try {
                    audioManager.addOnCommunicationDeviceChangedListener({ it.run() }, listener)
                    audioManager.setCommunicationDevice(chosen)
                    latch.await(1500L, TimeUnit.MILLISECONDS)
                    val settleMs = if (chosen.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO) BT_SCO_SETTLE_MS else BT_SETTLE_MS
                    Thread.sleep(settleMs)
                } catch (_: Throwable) {
                } finally {
                    try {
                        audioManager.removeOnCommunicationDeviceChangedListener(listener)
                    } catch (_: Throwable) {
                    }
                }
            }
            return chosen
        } else {
            // API 24-30 legacy Bluetooth SCO fallback
            @Suppress("DEPRECATION")
            if (audioManager.isBluetoothScoAvailableOffCall) {
                val latch = CountDownLatch(1)
                val receiver = object : BroadcastReceiver() {
                    override fun onReceive(ctx: Context?, intent: Intent?) {
                        val state = intent?.getIntExtra(AudioManager.EXTRA_SCO_AUDIO_STATE, -1)
                        if (state == AudioManager.SCO_AUDIO_STATE_CONNECTED) {
                            btTransportKind.set(1)
                            latch.countDown()
                        }
                    }
                }
                try {
                    @Suppress("DEPRECATION")
                    context.registerReceiver(receiver, IntentFilter(AudioManager.ACTION_SCO_AUDIO_STATE_UPDATED))
                    @Suppress("DEPRECATION")
                    audioManager.startBluetoothSco()
                    @Suppress("DEPRECATION")
                    audioManager.isBluetoothScoOn = true
                    latch.await(2000L, TimeUnit.MILLISECONDS)
                } catch (_: Throwable) {
                } finally {
                    try {
                        context.unregisterReceiver(receiver)
                    } catch (_: Throwable) {
                    }
                }
            }
            return null
        }
    }

    private fun playPreWarmChime() {
        Thread({
            try {
                val sr = 16_000
                val samples = (sr * 0.065).toInt()
                val pcm = ShortArray(samples)
                for (i in 0 until samples) {
                    val env = kotlin.math.sin(Math.PI * i / samples)
                    val tone = kotlin.math.sin(2.0 * Math.PI * 880.0 * i / sr)
                    pcm[i] = (tone * env * 2800.0).toInt().toShort()
                }
                val bytes = ByteArray(samples * 2)
                ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).asShortBuffer().put(pcm)
                val minBuf = AudioTrack.getMinBufferSize(
                    sr,
                    AudioFormat.CHANNEL_OUT_MONO,
                    AudioFormat.ENCODING_PCM_16BIT
                ).coerceAtLeast(bytes.size)
                val track = AudioTrack.Builder()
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
                    .setBufferSizeInBytes(minBuf)
                    .setTransferMode(AudioTrack.MODE_STATIC)
                    .build()
                track.write(bytes, 0, bytes.size)
                track.play()
                Thread.sleep(90L)
                track.stop()
                track.release()
            } catch (_: Throwable) {
            }
        }, "BudsPreWarmChime").start()
    }

    private fun releaseBluetoothRouting() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            try {
                audioManager.clearCommunicationDevice()
            } catch (_: Throwable) {
            }
        } else {
            try {
                @Suppress("DEPRECATION")
                audioManager.isBluetoothScoOn = false
                @Suppress("DEPRECATION")
                audioManager.stopBluetoothSco()
            } catch (_: Throwable) {
            }
        }
    }

    private fun startSilentPrimer() {
        stopSilentPrimer()
        try {
            val sr = 16_000
            val buf = AudioTrack.getMinBufferSize(
                sr,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(1280)
            val track = AudioTrack.Builder()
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
                .setBufferSizeInBytes(buf)
                .setTransferMode(AudioTrack.MODE_STATIC)
                .build()
            val zeros = ByteArray(buf)
            track.write(zeros, 0, zeros.size)
            track.setLoopPoints(0, buf / 2, -1)
            track.play()
            primerTrack = track
        } catch (_: Throwable) {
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

    private fun ensureMonitorTrack(sampleRateHz: Int): AudioTrack? {
        monitorTrack?.let { return it }
        return try {
            val minBuf = AudioTrack.getMinBufferSize(
                sampleRateHz,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(1280)
            val t = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build()
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRateHz)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                        .build()
                )
                .setBufferSizeInBytes(minBuf * 2)
                .build()
            t.play()
            monitorTrack = t
            t
        } catch (_: Throwable) {
            null
        }
    }

    private fun stopMonitorTrack() {
        val t = monitorTrack
        monitorTrack = null
        try {
            t?.stop()
        } catch (_: Throwable) {
        }
        try {
            t?.release()
        } catch (_: Throwable) {
        }
    }

    private fun ensureDspHandle(sr: Int, tier: Int, path: String?): Boolean {
        if (!NativeBudsDsp.isLibraryLoaded) {
            Log.w(TAG, "NativeBudsDsp failed to load: ${NativeBudsDsp.loadError}")
            return false
        }
        val existing = dspHandle.get()
        if (existing != 0L) {
            val rc = NativeBudsDsp.nativeReconfigure(existing, sr, tier, path)
            fallbackToRnnoise.set(rc == NativeBudsDsp.STATUS_FALLBACK_RNNOISE)
            lastParams.applyTo(existing)
            return true
        }
        val created = NativeBudsDsp.nativeCreate(sr, tier, path)
        if (created == 0L) return false
        dspHandle.set(created)
        lastParams.applyTo(created)
        if (tier == 1) {
            val probe = FloatArray(NativeBudsDsp.METER_FLOAT_COUNT)
            val rc = NativeBudsDsp.nativeReadMeters(created, probe)
            val gtcrnLoaded = rc >= 5 && probe[4] > 0.5f
            fallbackToRnnoise.set(!gtcrnLoaded)
            val err = if (!gtcrnLoaded) NativeBudsDsp.nativeLastLoadError(created) else null
            Log.i(TAG, "NativeBudsDsp GTCRN startup probe: loaded=$gtcrnLoaded, ortPreloaded=${NativeBudsDsp.isOnnxRuntimePreloaded}, ortPath=${NativeBudsDsp.onnxRuntimeDylibPath}, path=$path, err=$err")
        } else {
            fallbackToRnnoise.set(false)
        }
        Log.i(TAG, "NativeBudsDsp handle initialized (sr=$sr, tier=$tier, abi=${NativeBudsDsp.nativeAbiVersion()})")
        return true
    }

    private fun hasNonZeroPcm16(buf: ByteBuffer, frames: Int): Boolean {
        for (i in 0 until frames) {
            if (abs(buf.getShort(i * 2).toInt()) > 4) return true
        }
        return false
    }

    private fun normalizeRate(sr: Int): Int = when {
        sr <= 11_025 -> 8_000
        sr <= 24_000 -> 16_000
        sr <= 40_000 -> 32_000
        else -> 48_000
    }

    private fun writeWavHeader(
        raf: RandomAccessFile,
        sampleRate: Int,
        channels: Int,
        bitsPerSample: Int,
        dataLength: Long
    ) {
        val byteRate = sampleRate * channels * bitsPerSample / 8
        val blockAlign = channels * bitsPerSample / 8
        val totalDataLen = dataLength + 36L
        val header = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN)
        header.put("RIFF".toByteArray(Charsets.US_ASCII))
        header.putInt(totalDataLen.toInt())
        header.put("WAVE".toByteArray(Charsets.US_ASCII))
        header.put("fmt ".toByteArray(Charsets.US_ASCII))
        header.putInt(16) // PCM chunk size
        header.putShort(1) // AudioFormat = PCM
        header.putShort(channels.toShort())
        header.putInt(sampleRate)
        header.putInt(byteRate)
        header.putShort(blockAlign.toShort())
        header.putShort(bitsPerSample.toShort())
        header.put("data".toByteArray(Charsets.US_ASCII))
        header.putInt(dataLength.toInt())
        raf.seek(0L)
        raf.write(header.array())
    }

    /**
     * Hardware/OS AAC-LC M4A encoder via `MediaCodec` + `MediaMuxer` (API 24+, zero external libs).
     */
    private fun encodeWavToM4a(wavFile: File, outM4a: File, sampleRateHz: Int): Boolean {
        var codec: MediaCodec? = null
        var muxer: MediaMuxer? = null
        return try {
            val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, sampleRateHz, 1).apply {
                setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
                setInteger(MediaFormat.KEY_BIT_RATE, 96_000)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 16_384)
            }
            codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec.start()

            muxer = MediaMuxer(outM4a.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
            var trackIndex = -1
            var muxerStarted = false

            val bufInfo = MediaCodec.BufferInfo()
            val pcmChunk = ByteArray(4096)
            var totalSamplesFed = 0L
            var inputDone = false
            var outputDone = false

            FileInputStream(wavFile).use { fis ->
                fis.skip(44L)
                while (!outputDone) {
                    if (!inputDone) {
                        val inIdx = codec.dequeueInputBuffer(10_000L)
                        if (inIdx >= 0) {
                            val inBuf = codec.getInputBuffer(inIdx)!!
                            inBuf.clear()
                            val n = fis.read(pcmChunk, 0, pcmChunk.size.coerceAtMost(inBuf.capacity()))
                            if (n <= 0) {
                                codec.queueInputBuffer(inIdx, 0, 0, 0L, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                                inputDone = true
                            } else {
                                inBuf.put(pcmChunk, 0, n)
                                val ptsUs = (totalSamplesFed * 1_000_000L) / sampleRateHz
                                totalSamplesFed += (n / 2).toLong()
                                codec.queueInputBuffer(inIdx, 0, n, ptsUs, 0)
                            }
                        }
                    }

                    val outIdx = codec.dequeueOutputBuffer(bufInfo, 10_000L)
                    when {
                        outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                            trackIndex = muxer.addTrack(codec.outputFormat)
                            muxer.start()
                            muxerStarted = true
                        }
                        outIdx >= 0 -> {
                            val outBuf = codec.getOutputBuffer(outIdx)!!
                            val isConfig = (bufInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                            if (!isConfig && bufInfo.size > 0 && muxerStarted) {
                                outBuf.position(bufInfo.offset)
                                outBuf.limit(bufInfo.offset + bufInfo.size)
                                muxer.writeSampleData(trackIndex, outBuf, bufInfo)
                            }
                            codec.releaseOutputBuffer(outIdx, false)
                            if ((bufInfo.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                                outputDone = true
                            }
                        }
                    }
                }
            }
            muxerStarted
        } catch (t: Throwable) {
            Log.w(TAG, "M4A AAC encode failed (WAV remains valid): ${t.message}")
            false
        } finally {
            try {
                codec?.stop()
                codec?.release()
            } catch (_: Throwable) {
            }
            try {
                muxer?.stop()
                muxer?.release()
            } catch (_: Throwable) {
            }
        }
    }
}
