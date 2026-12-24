using System;
using GalaxyBudsClient.Platform.Model;

namespace GalaxyBudsClient.Platform.Interfaces;

/// <summary>
/// Platform-neutral host contract for the real-time Mic Studio audio bridge.
/// Windows implements this via Rust `dsp-win-wasapi` inside `buds_mic_dsp.dll` (zero PCM across FFI);
/// Android will implement Tier-0 local recorder + Shizuku AudioPolicy in Phase 4.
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
}
