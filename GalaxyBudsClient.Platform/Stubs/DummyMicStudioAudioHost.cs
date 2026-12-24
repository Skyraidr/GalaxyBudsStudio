using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;

namespace GalaxyBudsClient.Platform.Stubs;

public sealed class DummyMicStudioAudioHost : IMicStudioAudioHost
{
    public bool IsSupported => false;
    public MicStudioEndpointScan EnumerateEndpoints() => MicStudioEndpointScan.Empty;
    public bool Start(string? captureDeviceId, string? renderDeviceId, string? monitorDeviceId) => false;
    public void Stop() { }
    public void UpdateParams(MicStudioDspConfig config) { }
    public bool LoadGtcrnModel(string modelPath, out bool fellBackToRnnoise)
    {
        fellBackToRnnoise = true;
        return false;
    }
    public bool TryGetTelemetry(out MicStudioTelemetrySnapshot telemetry)
    {
        telemetry = new MicStudioTelemetrySnapshot(
            0, 48_000, 0, MicStudioEngineTier.Rnnoise, false, -96f, -96f, 0f, 0f,
            new float[32], new float[32]);
        return false;
    }
    public bool TryGetStatus(out MicStudioEngineStatus status)
    {
        status = default;
        return false;
    }
    public void Dispose() { }
}
