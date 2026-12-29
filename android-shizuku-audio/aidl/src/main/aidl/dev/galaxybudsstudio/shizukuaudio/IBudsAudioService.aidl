package dev.galaxybudsstudio.shizukuaudio;

/**
 * Control-plane Binder contract between the Android host app (:client) and the
 * Shizuku UserService (:userservice, UID 2000).
 *
 * NON-NEGOTIABLE INVARIANT:
 * PCM audio buffers MUST NEVER cross AIDL/Binder. The UserService loads
 * `libbuds_mic_dsp.so` directly via JNI (`NativeBudsDsp`) and runs the full
 * capture -> DSP -> AudioPolicy virtual-mic injection loop in-process.
 */
interface IBudsAudioService {
    int getAbiVersion() = 1;
    boolean verifyCallerCertificate(String expectedSha256Hex) = 2;
    int configureSession(
        int hostUid,
        int routingMode,
        int sampleRateHz,
        int engineTier,
        String modelPath,
        boolean forceClassicSco,
        int gracePeriodSec,
        in String[] whitelistedPackages
    ) = 3;
    int startVirtualMic() = 4;
    int stopVirtualMic() = 5;
    int preWarm(int durationSec) = 6;
    int updateDspParams(
        boolean bypass,
        boolean monitorResidual,
        boolean hpfEnabled,
        boolean eqEnabled,
        boolean vocalCompressorEnabled,
        float suppressionStrength,
        float makeupGainDb,
        boolean gateEnabled,
        float gateOpenDb,
        float gateCloseDb,
        float gateHoldMs,
        float gateReleaseMs,
        float gateFloorDb,
        in float[] eqBandGains,
        int engineTier
    ) = 7;
    int reconfigureDsp(int sampleRateHz, int engineTier, String modelPath) = 8;
    int readMeters(out float[] outMeters73) = 9;
    int getStatusFlags(out int[] outStatus12) = 10;
    void notifyCellularCallState(int callState) = 11;
    boolean setAbsoluteVolumeEnabled(boolean enabled) = 12;
    int attachSharedPcmRing(in android.os.Bundle sharedRingBundle, int sampleRateHz) = 13;
    void setExternalFeederActive(boolean active) = 14;
    // Shizuku UserService protocol requires exact transaction code 16777114 (FIRST_CALL_TRANSACTION + 16777113)
    // so Shizuku invokes destroy() automatically whenever the host app unbinds, crashes, or is force-stopped.
    void destroy() = 16777114;
}
