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
    int getAbiVersion();
    boolean verifyCallerCertificate(String expectedSha256Hex);
    int configureSession(
        int hostUid,
        int routingMode,
        int sampleRateHz,
        int engineTier,
        String modelPath,
        boolean forceClassicSco,
        int gracePeriodSec,
        in String[] whitelistedPackages
    );
    int startVirtualMic();
    int stopVirtualMic();
    int preWarm(int durationSec);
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
    );
    int reconfigureDsp(int sampleRateHz, int engineTier, String modelPath);
    int readMeters(out float[] outMeters73);
    int getStatusFlags(out int[] outStatus12);
    void notifyCellularCallState(int callState);
    boolean setAbsoluteVolumeEnabled(boolean enabled);
    int attachSharedPcmRing(in android.os.Bundle sharedRingBundle, int sampleRateHz);
    void setExternalFeederActive(boolean active);
    void destroy();
}
