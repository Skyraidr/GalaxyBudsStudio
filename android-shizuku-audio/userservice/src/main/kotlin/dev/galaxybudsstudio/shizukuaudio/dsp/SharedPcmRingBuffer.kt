package dev.galaxybudsstudio.shizukuaudio.dsp

import android.os.Build
import android.os.Bundle
import android.os.SharedMemory
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Zero-Binder-copy, lock-free SPSC PCM16 ring buffer backed by `android.os.SharedMemory` (API 27+).
 *
 * Allows the host app process (`uid:10620`, authorized as an audio-assist Accessibility service so
 * Android's `AudioPolicyService::updateUidStates_l` keeps BOTH Buds capture and foreground apps
 * like Samsung Voice Recorder unsilenced simultaneously) to stream processed PCM16 directly to
 * `BudsAudioUserService` (`uid:2000`) via shared `mmap` memory without sending PCM over Binder IPC.
 *
 * Layout (65,544 bytes total):
 * - `[0..3]`   `writeIndex` (monotonic byte counter, little-endian int32)
 * - `[4..7]`   `readIndex`  (monotonic byte counter, little-endian int32)
 * - `[8..65543]` 65,536-byte (power-of-two) circular PCM16 data region
 */
class SharedPcmRingBuffer private constructor(
    private val sharedMemory: SharedMemory,
    private val mapping: ByteBuffer
) {
    companion object {
        private const val TAG = "SharedPcmRingBuffer"
        const val BUNDLE_KEY_SHM = "buds_pcm_shm"
        const val HEADER_BYTES = 8
        const val CAPACITY_BYTES = 65_536 // 2^16 bytes (~2.04 s @ 16 kHz PCM16)
        private const val CAPACITY_MASK = CAPACITY_BYTES - 1
        private const val TOTAL_BYTES = HEADER_BYTES + CAPACITY_BYTES

        fun create(): SharedPcmRingBuffer? {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O_MR1) return null
            return try {
                val shm = SharedMemory.create("buds_mic_pcm_ring", TOTAL_BYTES)
                val buf = shm.mapReadWrite().order(ByteOrder.LITTLE_ENDIAN)
                buf.putInt(0, 0)
                buf.putInt(4, 0)
                SharedPcmRingBuffer(shm, buf)
            } catch (t: Throwable) {
                Log.w(TAG, "Failed creating SharedMemory PCM ring: ${t.message}")
                null
            }
        }

        fun attachFromBundle(bundle: Bundle?): SharedPcmRingBuffer? {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O_MR1 || bundle == null) return null
            return try {
                @Suppress("DEPRECATION")
                val shm = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    bundle.getParcelable(BUNDLE_KEY_SHM, SharedMemory::class.java)
                } else {
                    bundle.getParcelable(BUNDLE_KEY_SHM)
                } ?: return null
                val buf = shm.mapReadWrite().order(ByteOrder.LITTLE_ENDIAN)
                SharedPcmRingBuffer(shm, buf)
            } catch (t: Throwable) {
                Log.w(TAG, "Failed attaching SharedMemory PCM ring: ${t.message}")
                null
            }
        }
    }

    @Volatile
    private var closed = false

    fun toBundle(): Bundle {
        val b = Bundle()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            b.putParcelable(BUNDLE_KEY_SHM, sharedMemory)
        }
        return b
    }

    fun reset() {
        if (closed) return
        mapping.putInt(0, 0)
        mapping.putInt(4, 0)
    }

    /**
     * Producer write (zero allocations). Drops oldest unread data if consumer falls behind
     * (never blocks the real-time capture thread).
     */
    fun write(src: ByteBuffer, byteCount: Int): Int {
        if (closed || byteCount <= 0 || byteCount > CAPACITY_BYTES) return 0
        val w = mapping.getInt(0)
        val r = mapping.getInt(4)
        val avail = CAPACITY_BYTES - (w - r)
        if (byteCount > avail) {
            // Advance reader past stale audio to keep latency bounded (~20-40 ms)
            val drop = byteCount - avail
            mapping.putInt(4, r + drop)
        }

        val startOffset = w and CAPACITY_MASK
        val firstPart = (CAPACITY_BYTES - startOffset).coerceAtMost(byteCount)
        val secondPart = byteCount - firstPart

        var srcPos = 0
        for (i in 0 until firstPart) {
            mapping.put(HEADER_BYTES + startOffset + i, src.get(srcPos++))
        }
        for (i in 0 until secondPart) {
            mapping.put(HEADER_BYTES + i, src.get(srcPos++))
        }

        mapping.putInt(0, w + byteCount)
        return byteCount
    }

    /**
     * Consumer read (zero allocations). Returns bytes read (`0..maxBytes`).
     */
    fun read(dst: ByteArray, maxBytes: Int): Int {
        if (closed || maxBytes <= 0) return 0
        val w = mapping.getInt(0)
        val r = mapping.getInt(4)
        val available = w - r
        if (available <= 0) return 0
        val toRead = available.coerceAtMost(maxBytes).coerceAtMost(dst.size)
        val startOffset = r and CAPACITY_MASK
        val firstPart = (CAPACITY_BYTES - startOffset).coerceAtMost(toRead)
        val secondPart = toRead - firstPart

        var dstPos = 0
        for (i in 0 until firstPart) {
            dst[dstPos++] = mapping.get(HEADER_BYTES + startOffset + i)
        }
        for (i in 0 until secondPart) {
            dst[dstPos++] = mapping.get(HEADER_BYTES + i)
        }

        mapping.putInt(4, r + toRead)
        return toRead
    }

    fun close() {
        if (closed) return
        closed = true
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            try {
                SharedMemory.unmap(mapping)
            } catch (_: Throwable) {
            }
            try {
                sharedMemory.close()
            } catch (_: Throwable) {
            }
        }
    }
}
