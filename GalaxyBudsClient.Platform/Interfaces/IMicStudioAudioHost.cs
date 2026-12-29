using System;
using System.Threading.Tasks;
using GalaxyBudsClient.Platform.Model;

namespace GalaxyBudsClient.Platform.Interfaces;

/// <summary>
/// Platform-neutral host contract for the real-time Mic Studio audio bridge.
/// Windows implements this via Rust `dsp-win-wasapi` inside `buds_mic_dsp.dll` (zero PCM across FFI);
/// Android implements Tier 0 Local Mic Studio + Tier 1 Shizuku AudioPolicy via `IAndroidMicStudioHost`.
/// </summary>
public interface IMicStudioAudioHost : IDisposable
{
    bool IsSupported { get; }
    MicStudioEndpointScan EnumerateEndpoints();
    bool Start(string? captureDeviceId, string? renderDeviceId, string? monitorDeviceId);
    void Stop();
    void UpdateParams(MicStudioDspConfig config);
    bool LoadGtcrnModel(string modelPath, out bool fellBackToRnnoise);
    bool TryGetTelemetry(out MicStudioTelemetrySnapshot telemetry);
    bool TryGetStatus(out MicStudioEngineStatus status);
    Task<bool> PreWarmAsync(int durationSec = 15) => Task.FromResult(false);
}

/// <summary>
/// Android-specific Mic Studio host extensions covering Tier 0 zero-Shizuku local voice memos,
/// Tier 1 Shizuku AudioPolicy on-demand routing, runtime API 24–37 capability detection, and
/// Codecobo-style A2DP codec restoration. Zero PCM buffers ever cross into C#.
/// </summary>
public interface IAndroidMicStudioHost : IMicStudioAudioHost
{
    AndroidMicStudioCapabilities GetCapabilities();
    bool TryGetAndroidStatus(out AndroidMicStudioStatus status);
    void ConfigureAndroidRouting(
        AndroidMicRoutingMode routingMode,
        bool forceClassicSco,
        int gracePeriodSec,
        bool monitorEnabled);
    bool RequestShizukuPermission();
    bool OpenShizukuAppOrGuide();
    bool OpenShizukuInstallPage() => OpenShizukuAppOrGuide();
    bool IsDeveloperOptionsEnabled() => false;
    bool IsWirelessDebuggingEnabled() => false;
    bool OpenDeveloperOrDeviceInfoSettings() => false;
    bool OpenAuracastSettings();
    bool IsConcurrentCaptureServiceEnabled() => false;
    bool OpenConcurrentCaptureSettings() => false;
    string? StartLocalRecording();
    string? StopLocalRecording(bool exportM4a = true);
    bool PlayLastRecording();
    bool ShareLastRecording(bool preferM4a);
    bool ApplyA2dpCodecPreference(int codecType, int sampleRateMask, int bitsPerSampleMask);
    bool SetAbsoluteVolumeEnabled(bool enabled);
}
