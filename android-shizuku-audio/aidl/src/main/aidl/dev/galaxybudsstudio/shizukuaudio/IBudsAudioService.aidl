package dev.galaxybudsstudio.shizukuaudio;

/**
 * Control-plane Binder contract between the Android client and the Shizuku UserService.
 *
 * INVARIANT: PCM audio buffers MUST NEVER cross AIDL/Binder. The UserService loads
 * libbuds_mic_dsp.so directly via JNI and executes DSP in-process.
 *
 * Phase 1 stub — full lifecycle, telemetry, and mode-switching methods will be added in Phase 4.
 */
interface IBudsAudioService {
    int getAbiVersion();
    void updateSuppressionStrength(float strength);
    void preWarmLink();
    void stopService();
}
