using System;
using System.Collections.Generic;

namespace GalaxyBudsClient.Platform.Model;

public enum AudioEndpointDirection
{
    Capture = 0,
    Render = 1
}

public enum BluetoothMicProfileKind
{
    Unknown = 0,
    HfpCvsd8k = 1,
    HfpMsbc16k = 2,
    LeAudio32k = 3,
    Fullband48k = 4
}

public enum MicStudioEngineState
{
    Stopped = 0,
    Running = 1,
    RecoveringCapture = 2,
    Error = 3
}

public enum MicStudioEngineTier
{
    Rnnoise = 0,
    Gtcrn = 1,
    DeepFilterNet3Ll = 2
}

public sealed record MicStudioAudioEndpoint(
    string Id,
    string FriendlyName,
    AudioEndpointDirection Direction,
    bool IsDefault,
    uint SampleRateHz,
    ushort Channels,
    bool IsGalaxyBuds,
    bool IsVirtualCable,
    bool SysFxEnabled)
{
    public string DisplayLabel => ToString();

    public override string ToString()
    {
        var tags = string.Empty;
        if (IsGalaxyBuds) tags += " [Galaxy Buds]";
        if (IsVirtualCable) tags += " [Virtual Cable]";
        if (IsDefault) tags += " (Default)";
        return $"{FriendlyName} ({SampleRateHz / 1000.0:0.#} kHz){tags}";
    }
}

public sealed record MicStudioEndpointScan(
    IReadOnlyList<MicStudioAudioEndpoint> CaptureEndpoints,
    IReadOnlyList<MicStudioAudioEndpoint> RenderEndpoints,
    bool DefaultRenderIsVirtualCable)
{
    public static MicStudioEndpointScan Empty { get; } = new([], [], false);
}

public readonly record struct MicStudioEqBandConfig(
    float FreqHz,
    float Q,
    float GainDb,
    bool Enabled = true);

public readonly record struct MicStudioGateConfig(
    bool Enabled,
    float OpenThresholdDb,
    float CloseThresholdDb,
    float HoldMs,
    float ReleaseMs,
    float FloorDb);

public sealed record MicStudioDspConfig(
    bool Bypass,
    float SuppressionStrength,
    bool MonitorResidual,
    bool HpfEnabled,
    bool EqEnabled,
    float MakeupGainDb,
    MicStudioEngineTier Tier,
    MicStudioGateConfig Gate,
    MicStudioEqBandConfig[] EqBands,
    bool VocalCompressorEnabled = false);

public sealed record MicStudioTelemetrySnapshot(
    uint InputSampleRateHz,
    uint OutputSampleRateHz,
    uint LatencySamples,
    MicStudioEngineTier ActiveTier,
    bool GtcrnModelLoaded,
    float InputPeakDbfs,
    float OutputPeakDbfs,
    float NoiseReductionDb,
    float VadProbability,
    float[] PreFftDb,
    float[] PostFftDb)
{
    public float LatencyMs => OutputSampleRateHz > 0
        ? (LatencySamples * 1000.0f) / OutputSampleRateHz
        : 0.0f;
}

public readonly record struct MicStudioEngineStatus(
    MicStudioEngineState EngineState,
    uint ActiveSampleRateHz,
    BluetoothMicProfileKind BtProfileKind,
    bool SysFxWarningActive,
    uint HotSwapCount,
    uint UnderrunCount,
    bool CaptureActive,
    bool RenderActive,
    bool MonitorActive,
    MicStudioEngineTier ActiveTier,
    bool FallbackToRnnoise,
    bool DefaultRenderIsVirtualCable);

public sealed class AppProfileActivityEvent : EventArgs
{
    public string? ForegroundProcessName { get; init; }
    public IReadOnlyList<string> ActiveCaptureProcesses { get; init; } = [];
}

public enum AndroidShizukuState
{
    NotInstalled = 0,
    NotRunning = 1,
    PermissionDenied = 2,
    Ready = 3
}

public enum AndroidOemFamily
{
    Samsung = 0,
    PixelAosp = 1,
    OtherOem = 2
}

public enum AndroidMicRoutingMode
{
    Tier0Local = 0,
    Tier1NonCallHybrid = 1,
    Tier1NonCallRawLe = 2,
    Tier1VoipExperimental = 3
}

public enum AndroidOnDemandState
{
    IdleMediaProtected = 0,
    PreWarming = 1,
    ActiveCapture = 2,
    GracePeriod = 3,
    CellularHandoff = 4
}

public sealed record AndroidMicStudioCapabilities(
    int SdkInt,
    bool SupportsCommDeviceApi,
    bool SupportsLeAudio,
    bool SupportsShizukuAudioPolicy,
    bool SupportsA2dpCodecRestorer,
    bool SupportsAuracastSettings,
    AndroidShizukuState ShizukuState,
    AndroidOemFamily OemFamily,
    string Manufacturer,
    string OemHint)
{
    public static AndroidMicStudioCapabilities Unsupported { get; } = new(
        0, false, false, false, false, false,
        AndroidShizukuState.NotInstalled, AndroidOemFamily.OtherOem, string.Empty, string.Empty);
}

public sealed record AndroidMicStudioStatus(
    AndroidOnDemandState RoutingState,
    AndroidMicRoutingMode ActiveMode,
    bool CaptureActive,
    bool PolicyRegistered,
    bool PcmVerified,
    bool ClientSilenced,
    uint ActiveSampleRateHz,
    BluetoothMicProfileKind BtProfileKind,
    MicStudioEngineTier ActiveTier,
    bool FallbackToRnnoise,
    bool CellularHandoffActive,
    bool LocalRecordingActive,
    string LastRecordedPath,
    string A2dpCodecSummary);
