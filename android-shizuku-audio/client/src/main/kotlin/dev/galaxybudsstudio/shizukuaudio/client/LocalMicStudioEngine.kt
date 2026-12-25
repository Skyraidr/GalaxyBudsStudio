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
        private const val RECORDINGS_DIR = "mic_studio_recordings"
    }

    private val audioManager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val dspHandle = AtomicLong(0L)
    private val running = AtomicBoolean(false)
    private val recordingMemo = AtomicBoolean(false)
    private val monitorEnabled = AtomicBoolean(false)
    private val pcmVerified = AtomicBoolean(false)
    private val fallbackToRnnoise = AtomicBoolean(false)
    private val activeSampleRateHz = AtomicInteger(16_000)
    private val btTransportKind = AtomicInteger(0) // 0=unknown, 1=SCO 16k, 2=LE Audio
    private val activeTier = AtomicInteger(0)

    @Volatile
    private var forceClassicSco: Boolean = false

    @Volatile
    private var modelPath: String? = null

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
    private var playbackThread: Thread? = null
    private var primerTrack: AudioTrack? = null
    private var monitorTrack: AudioTrack? = null

    val isRunning: Boolean get() = running.get()
    val isRecordingMemo: Boolean get() = recordingMemo.get()
    val isPcmVerified: Boolean get() = pcmVerified.get()
    val isFallbackToRnnoise: Boolean get() = fallbackToRnnoise.get()
    val sampleRateHz: Int get() = activeSampleRateHz.get()
    val transportKind: Int get() = btTransportKind.get()
    val tier: Int get() = activeTier.get()

    fun setOptions(forceClassicSco: Boolean, monitorEnabled: Boolean) {
        this.forceClassicSco = forceClassicSco
        this.monitorEnabled.set(monitorEnabled)
    }

    fun updateParams(packet: DspParamPacket): Int {
        lastParams = packet
        activeTier.set(packet.engineTier)
        val h = dspHandle.get()
        return if (h > 0L) packet.applyTo(h) else NativeBudsDsp.STATUS_OK
    }

    fun loadGtcrnModel(path: String?): Boolean {
        modelPath = path
        val h = dspHandle.get()
        if (h <= 0L || !NativeBudsDsp.isLibraryLoaded) {
            fallbackToRnnoise.set(path.isNullOrBlank())
            return false
        }
        val rc = NativeBudsDsp.nativeReconfigure(h, activeSampleRateHz.get(), 1, path)
        fallbackToRnnoise.set(rc != NativeBudsDsp.STATUS_OK)
        return rc == NativeBudsDsp.STATUS_OK
    }

    fun readMeters(outMeters73: FloatArray): Int {
        if (outMeters73.size < NativeBudsDsp.METER_FLOAT_COUNT) return -3
        val h = dspHandle.get()
        if (h <= 0L || !NativeBudsDsp.isLibraryLoaded) return -1
        return NativeBudsDsp.nativeReadMeters(h, outMeters73)
    }

    fun start(sampleRateHz: Int = 16_000, engineTier: Int = lastParams.engineTier): Boolean {
        if (running.get()) return true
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
        stopMemoRecording(exportM4a = false)
        running.set(false)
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
        if (h > 0L && NativeBudsDsp.isLibraryLoaded) {
            NativeBudsDsp.nativeDestroy(h)
        }
    }

    @SuppressLint("MissingPermission")
    private fun runLocalCaptureLoop(sampleRateHz: Int) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        var recorder: AudioRecord? = null
        try {
            val preferredBt = activateBluetoothRouting()
            val minBuf = AudioRecord.getMinBufferSize(
                sampleRateHz,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(1280)

            recorder = AudioRecord.Builder()
                .setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRateHz)
                        .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                        .build()
                )
                .setBufferSizeInBytes(minBuf * 2)
                .build()

            if (preferredBt != null) {
                recorder.setPreferredDevice(preferredBt)
            }

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                startSilentPrimer()
            }

            // Pre-allocated direct ByteBuffers -> zero GC allocations in real-time audio loop
            val blockSamples = (sampleRateHz / 50).coerceAtLeast(160)
            val blockBytes = blockSamples * 2
            val inDirect = ByteBuffer.allocateDirect(blockBytes).order(ByteOrder.nativeOrder())
            val outDirect = ByteBuffer.allocateDirect(blockBytes).order(ByteOrder.nativeOrder())
            val fileScratch = ByteArray(blockBytes)

            recorder.startRecording()

            while (running.get()) {
                inDirect.clear()
                val bytesRead = recorder.read(inDirect, blockBytes, AudioRecord.READ_BLOCKING)
                if (bytesRead <= 0) continue
                val frames = bytesRead / 2

                if (!pcmVerified.get() && hasNonZeroPcm16(inDirect, frames)) {
                    pcmVerified.set(true)
                }

                val h = dspHandle.get()
                val outSamples = if (h > 0L && NativeBudsDsp.isLibraryLoaded) {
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
                    if (monitorEnabled.get()) {
                        val mt = ensureMonitorTrack(sampleRateHz)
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
        } catch (t: Throwable) {
            Log.e(TAG, "Local capture loop error: ${t.message}", t)
        } finally {
            try {
                recorder?.stop()
            } catch (_: Throwable) {
            }
            try {
                recorder?.release()
            } catch (_: Throwable) {
            }
            stopSilentPrimer()
            stopMonitorTrack()
            releaseBluetoothRouting()
            running.set(false)
        }
    }

    private fun activateBluetoothRouting(): AudioDeviceInfo? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val devices = audioManager.availableCommunicationDevices
            val ble = devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLE_HEADSET }
            val sco = devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }
            val chosen = if (forceClassicSco) (sco ?: ble) else (ble ?: sco)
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
                    Thread.sleep(BT_SETTLE_MS)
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
        if (!NativeBudsDsp.isLibraryLoaded) return false
        val existing = dspHandle.get()
        if (existing > 0L) {
            val rc = NativeBudsDsp.nativeReconfigure(existing, sr, tier, path)
            fallbackToRnnoise.set(rc == NativeBudsDsp.STATUS_FALLBACK_RNNOISE)
            lastParams.applyTo(existing)
            return true
        }
        val created = NativeBudsDsp.nativeCreate(sr, tier, path)
        if (created <= 0L) return false
        dspHandle.set(created)
        lastParams.applyTo(created)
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
