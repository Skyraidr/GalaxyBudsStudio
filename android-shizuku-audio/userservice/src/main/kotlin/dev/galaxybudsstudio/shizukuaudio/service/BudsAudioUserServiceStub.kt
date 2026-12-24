package dev.galaxybudsstudio.shizukuaudio.service

/**
 * Phase 1 stub for the Shizuku UserService (UID 2000).
 *
 * Phase 4 will implement:
 * - verifyCaller() signing-certificate pinning
 * - FakeContext (com.android.shell AttributionSource + Android 14-16 reflective fallback)
 * - Dual-mode AudioPolicy anti-loopback routing (Non-Call default + Experimental VoIP)
 * - Direct JNI loading of libbuds_mic_dsp.so
 * - Mandatory CALL_STATE_OFFHOOK teardown guard
 */
class BudsAudioUserServiceStub {
    fun getAbiVersion(): Int = 1
}
