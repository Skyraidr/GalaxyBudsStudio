using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Linq;
using System.Threading.Tasks;
using Avalonia.Controls;
using Avalonia.Data.Converters;
using Avalonia.Threading;
using FluentIcons.Common;
using GalaxyBudsClient.Interface.Dialogs;
using GalaxyBudsClient.Interface.Pages;
using GalaxyBudsClient.Message;
using GalaxyBudsClient.Message.Encoder;
using GalaxyBudsClient.MicStudio;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Platform;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;
using ReactiveUI;
using Serilog;

namespace GalaxyBudsClient.Interface.ViewModels.Pages;

public sealed record MicTierOption(int Index, string Label, string Description)
{
    public override string ToString() => Label;
}

public sealed record NoiseControlChoice(NoiseControlModes Mode, string Label)
{
    public override string ToString() => Label;
}

public sealed record AndroidRoutingModeChoice(AndroidMicRoutingMode Mode, string Label)
{
    public override string ToString() => Label;
}

public sealed record AndroidA2dpCodecChoice(int CodecType, string Label)
{
    public override string ToString() => Label;
}

public static class MicStudioConverters
{
    public static readonly IValueConverter StartStopText =
        new FuncValueConverter<bool, string>(running => running ? "Stop Mic Studio" : "Start Mic Studio");

    public static readonly IValueConverter RecordStopText =
        new FuncValueConverter<bool, string>(recording => recording ? "Stop Recording" : "Record Voice Memo");
}

public partial class MicStudioPageViewModel : MainPageViewModelBase, IAppProfileActionTarget, IDisposable
{
    private readonly IMicStudioAudioHost _audioHost;
    private readonly IAndroidMicStudioHost? _androidHost;
    private readonly IAppProfileWatcher _profileWatcher;
    private readonly AppProfileCoordinator _profileCoordinator;
    private readonly MicStudioSettings _settings;
    private readonly ObservableCollection<AppProfileRule> _rules;
    private readonly DispatcherTimer? _telemetryTimer;
    private bool _syncingFromSettings;
    private bool _wizardAutoPrompted;
    private int _androidCapPollCounter;
    private bool _disposed;

    public MicStudioPageViewModel()
        : this(
            PlatformImpl.MicStudioAudioHost,
            PlatformImpl.AppProfileWatcher,
            Settings.Data.MicStudio,
            Settings.Data.AppProfileRules,
            enableUiTimer: true,
            subscribeBluetooth: true)
    {
    }

    internal MicStudioPageViewModel(
        IMicStudioAudioHost audioHost,
        IAppProfileWatcher profileWatcher,
        MicStudioSettings settings,
        ObservableCollection<AppProfileRule> rules,
        bool enableUiTimer = false,
        bool subscribeBluetooth = false)
    {
        _audioHost = audioHost;
        _androidHost = audioHost as IAndroidMicStudioHost;
        _profileWatcher = profileWatcher;
        _settings = settings;
        _rules = rules;

        AppProfileRules = _rules;

        LoadFromSettings();
        PropertyChanged += OnSelfPropertyChanged;

        _profileCoordinator = new AppProfileCoordinator(
            _profileWatcher,
            () => _rules.ToList(),
            () => AutoProfilesEnabled,
            this);
        _profileCoordinator.ActiveRuleChanged += (_, ruleName) =>
        {
            void Update()
            {
                ActiveAutoProfileLabel = string.IsNullOrWhiteSpace(ruleName)
                    ? "Default / Baseline"
                    : $"Active Rule: {ruleName}";
            }

            if (Dispatcher.UIThread.CheckAccess())
                Update();
            else
                Dispatcher.UIThread.Post(Update);
        };

        if (subscribeBluetooth)
        {
            BluetoothImpl.Instance.Connected += OnBudsConnected;
            BluetoothImpl.Instance.BluetoothError += (_, ex) => UpdateSppContentionFromError(ex.ErrorMessage ?? ex.Message);
            BluetoothImpl.Instance.Connected += (_, _) => IsSppContentionWarningActive = false;
        }

        if (_profileWatcher.IsSupported)
        {
            _profileCoordinator.Start();
        }

        if (enableUiTimer)
        {
            _telemetryTimer = new DispatcherTimer
            {
                Interval = TimeSpan.FromMilliseconds(33) // ~30 Hz
            };
            _telemetryTimer.Tick += (_, _) => PollTelemetryAndStatus();
        }

        RefreshAndroidCapabilities();
        RefreshEndpoints();
    }

    public override Control CreateView() => new MicStudioPage { DataContext = this };
    public override string TitleKey => "mic_studio";
    public override string FallbackTitle => "Mic Studio";
    public override Symbol IconKey => Symbol.Mic;
    public override bool ShowsInFooter => false;

    public bool IsHostSupported => _audioHost.IsSupported;
    public bool IsAndroidHost => _androidHost != null;
    public bool IsDesktopHost => _androidHost == null;
    public bool IsAdvancedMode => !IsSimpleMode;
    public bool IsAdvancedAndroidControlsVisible => IsAndroidHost && IsAdvancedMode;
    public bool IsAdvancedDesktopControlsVisible => IsDesktopHost && IsAdvancedMode;
    public bool IsAdvancedProfileWatcherVisible => IsProfileWatcherSupported && IsAdvancedMode;
    public bool IsAdvancedA2dpVisible => SupportsA2dpCodecRestorer && IsAdvancedMode;
    public bool IsStudioVoiceSimpleEnabled
    {
        get => VocalCompressorEnabled && EqEnabled;
        set
        {
            if (value)
            {
                ApplyStudioVoicePreset();
            }
            else
            {
                VocalCompressorEnabled = false;
                EqEnabled = false;
                MakeupGainDb = 0.0;
            }
            this.RaisePropertyChanged();
        }
    }
    public bool IsSimpleLightActive => SuppressionStrengthPercent <= 45.0;
    public bool IsSimpleBalancedActive => SuppressionStrengthPercent > 45.0 && SuppressionStrengthPercent <= 75.0;
    public bool IsSimpleMaxActive => SuppressionStrengthPercent > 75.0;
    public string SimpleNoiseLevelSummary => SuppressionStrengthPercent switch
    {
        <= 45.0 => $"Light ({SuppressionReadout})",
        <= 75.0 => $"Balanced — Recommended ({SuppressionReadout})",
        _ => $"Maximum ({SuppressionReadout})"
    };
    public double ComboBoxMaxWidth => IsAndroidHost ? 295.0 : 360.0;
    public bool ShowDesktopNoVirtualCableBanner => IsDesktopHost && !HasVirtualCableDetected;
    public bool IsProfileWatcherSupported => _profileWatcher.IsSupported;
    public string AutoProfilesTitle => IsAndroidHost ? "Android Per-App Auto-Profiles" : "Windows Per-App Auto-Profiles";
    public string AutoProfilesDescription => IsAndroidHost
        ? "Monitors foreground apps (UsageStatsManager) and active mic sessions (AudioRecordingCallback) to switch ANC and Mic Studio automatically"
        : "Monitors foreground apps (SetWinEventHook) and background mic sessions (IAudioSessionManager2) to switch ANC, optional EQ, and Mic Studio automatically";
    public string ProcessPlaceholderText => IsAndroidHost
        ? "Package (e.g. com.discord)"
        : "Process (e.g. Discord.exe)";

    public ObservableCollection<AndroidRoutingModeChoice> AndroidRoutingModeChoices { get; } =
    [
        new(AndroidMicRoutingMode.Tier0Local, "Tier 0 — Local (No Shizuku)"),
        new(AndroidMicRoutingMode.Tier1NonCallHybrid, "Tier 1 — Shizuku Hybrid Boost")
    ];

    public ObservableCollection<AndroidA2dpCodecChoice> AndroidA2dpCodecChoices { get; } =
    [
        new(-1, "Auto / Device Default"),
        new(0, "SBC"),
        new(1, "AAC"),
        new(2, "aptX"),
        new(3, "aptX HD"),
        new(4, "LDAC"),
        new(5, "LC3 (LE Audio)")
    ];

    public ObservableCollection<MicStudioAudioEndpoint> CaptureEndpoints { get; } = [];
    public ObservableCollection<MicStudioAudioEndpoint> RenderEndpoints { get; } = [];
    public ObservableCollection<MicStudioAudioEndpoint> MonitorEndpoints { get; } = [];
    public ObservableCollection<AppProfileRule> AppProfileRules { get; }

    public ObservableCollection<MicTierOption> TierOptions { get; } =
    [
        new(0, "Tier 1 — RNNoise (Low Latency)", "Pure-Rust nnnoiseless (48 kHz, 10 ms hop, embedded BSD-3 weights)."),
        new(1, "Tier 2 — GTCRN (Bundled AI)", "Bundled MIT streaming ONNX model (16 kHz, 257-bin complex STFT, 16 ms hop) — ready out-of-the-box on Android & Windows."),
        new(2, "Tier 3 — DeepFilterNet3 (Custom)", "Zero-lookahead 48 kHz studio slot (user-supplied external weights with license prompt).")
    ];

    public NoiseControlChoice[] NoiseControlChoices { get; } =
    [
        new(NoiseControlModes.Off, "Off"),
        new(NoiseControlModes.NoiseReduction, "ANC (Active Noise Cancelling)"),
        new(NoiseControlModes.AmbientSound, "Ambient Sound"),
        new(NoiseControlModes.Adaptive, "Adaptive")
    ];

    // -------------------------------------------------------------------------
    // Pure, Unit-Testable Math & HUD Helpers
    // -------------------------------------------------------------------------

    /// <summary>Exact PLAN.md §3.4 perceptual attenuation limit: `atten_lim_db(s) = 60 * s^1.5`.</summary>
    public static double ComputeAttenuationLimitDb(double strengthPercent)
    {
        var s = Math.Clamp(strengthPercent / 100.0, 0.0, 1.0);
        return 60.0 * Math.Pow(s, 1.5);
    }

    public static string FormatSuppressionReadout(double strengthPercent)
    {
        var clamped = Math.Clamp(strengthPercent, 0.0, 100.0);
        var attenDb = ComputeAttenuationLimitDb(clamped);
        return $"{clamped:0}% — {attenDb:0.0} dB limit";
    }

    public static string FormatBtProfileHud(BluetoothMicProfileKind kind, uint sampleRateHz) => kind switch
    {
        BluetoothMicProfileKind.HfpCvsd8k => "8 kHz Classic HFP (CVSD Narrowband)",
        BluetoothMicProfileKind.HfpMsbc16k => "16 kHz Classic HFP (mSBC Wideband)",
        BluetoothMicProfileKind.LeAudio32k => "32 kHz LE Audio (LC3 Super Wideband)",
        BluetoothMicProfileKind.Fullband48k => $"{(sampleRateHz > 0 ? sampleRateHz / 1000.0 : 48.0):0.#} kHz Fullband",
        _ => sampleRateHz > 0 ? $"{sampleRateHz / 1000.0:0.#} kHz Active" : "Idle / Waiting for Capture"
    };

    public static MicStudioAudioEndpoint? PickRecommendedCapture(
        IReadOnlyList<MicStudioAudioEndpoint> captures,
        string? savedId)
    {
        if (!string.IsNullOrWhiteSpace(savedId))
        {
            var exact = captures.FirstOrDefault(e => string.Equals(e.Id, savedId, StringComparison.Ordinal));
            if (exact != null) return exact;
        }
        return captures.FirstOrDefault(e => e.IsGalaxyBuds)
               ?? captures.FirstOrDefault(e => e.IsDefault)
               ?? captures.FirstOrDefault();
    }

    public static MicStudioAudioEndpoint? PickRecommendedRender(
        IReadOnlyList<MicStudioAudioEndpoint> renders,
        string? savedId)
    {
        if (!string.IsNullOrWhiteSpace(savedId))
        {
            var exact = renders.FirstOrDefault(e => string.Equals(e.Id, savedId, StringComparison.Ordinal));
            if (exact != null) return exact;
        }
        return renders.FirstOrDefault(e => e.IsVirtualCable && e.Channels <= 2 &&
                                           !e.FriendlyName.Contains("16ch", StringComparison.OrdinalIgnoreCase))
               ?? renders.FirstOrDefault(e => e.IsVirtualCable &&
                                              !e.FriendlyName.Contains("16ch", StringComparison.OrdinalIgnoreCase))
               ?? renders.FirstOrDefault(e => e.IsVirtualCable)
               ?? renders.FirstOrDefault(e => e.IsDefault)
               ?? renders.FirstOrDefault();
    }

    // -------------------------------------------------------------------------
    // Lifecycle & Device Discovery
    // -------------------------------------------------------------------------

    public override void OnNavigatedTo()
    {
        base.OnNavigatedTo();
        RefreshAndroidCapabilities();
        RefreshEndpoints();
        _telemetryTimer?.Start();

        if (IsDesktopHost && IsHostSupported && !HasVirtualCableDetected && !_wizardAutoPrompted)
        {
            _wizardAutoPrompted = true;
            Dispatcher.UIThread.Post(async () => await OpenVirtualCableWizardAsync());
        }
    }

    public override void OnNavigatedFrom()
    {
        base.OnNavigatedFrom();
        _telemetryTimer?.Stop();
    }

    private void OnBudsConnected(object? sender, EventArgs e)
    {
        if (!AutoStartOnConnect || !IsHostSupported || IsEngineRunning)
            return;

        Dispatcher.UIThread.Post(() =>
        {
            RefreshEndpoints();
            StartEngine();
        });
    }

    public void RefreshEndpoints()
    {
        var scan = _audioHost.EnumerateEndpoints();
        var savedCapture = SelectedCaptureEndpoint?.Id ?? _settings.CaptureDeviceId;
        var savedRender = SelectedRenderEndpoint?.Id ?? _settings.RenderDeviceId;
        var savedMonitor = SelectedMonitorEndpoint?.Id ?? _settings.MonitorDeviceId;

        var prevSync = _syncingFromSettings;
        _syncingFromSettings = true;
        try
        {
            SelectedCaptureEndpoint = null;
            CaptureEndpoints.Clear();
            foreach (var ep in scan.CaptureEndpoints)
                CaptureEndpoints.Add(ep);

            SelectedRenderEndpoint = null;
            RenderEndpoints.Clear();
            foreach (var ep in scan.RenderEndpoints)
                RenderEndpoints.Add(ep);

            SelectedCaptureEndpoint = PickRecommendedCapture(scan.CaptureEndpoints, savedCapture);
            SelectedRenderEndpoint = PickRecommendedRender(scan.RenderEndpoints, savedRender);
            RebuildMonitorEndpointsCore(savedMonitor);
        }
        finally
        {
            _syncingFromSettings = prevSync;
        }

        _settings.CaptureDeviceId = SelectedCaptureEndpoint?.Id;
        _settings.RenderDeviceId = SelectedRenderEndpoint?.Id;
        _settings.MonitorDeviceId = SelectedMonitorEndpoint?.Id;

        HasVirtualCableDetected = scan.RenderEndpoints.Any(e => e.IsVirtualCable);
        this.RaisePropertyChanged(nameof(ShowDesktopNoVirtualCableBanner));
        IsDefaultRenderHijackedByVirtualCable = IsDesktopHost && scan.DefaultRenderIsVirtualCable;
        IsSysFxDoubleDenoiseWarningActive = IsDesktopHost && SelectedCaptureEndpoint?.SysFxEnabled == true;
    }

    // -------------------------------------------------------------------------
    // Android Tier 0 / Tier 1 Shizuku, Pre-Warm, Local Recorder & A2DP Controls
    // -------------------------------------------------------------------------

    public static string FormatAndroidOnDemandState(AndroidOnDemandState state) => state switch
    {
        AndroidOnDemandState.PreWarming => "Pre-Warming Bluetooth Link...",
        AndroidOnDemandState.ActiveCapture => "Active Capture",
        AndroidOnDemandState.GracePeriod => "Grace Period (Holding BT Link)",
        AndroidOnDemandState.CellularHandoff => "Cellular Call Handoff (SM-R640 Hardware)",
        _ => "Idle — Media Protected"
    };

    public static string FormatShizukuState(AndroidShizukuState state, bool supported) => !supported
        ? "Unavailable (Requires Android 13+ / API 33)"
        : state switch
        {
            AndroidShizukuState.Ready => "Shizuku Ready (UID 2000)",
            AndroidShizukuState.PermissionDenied => "Permission Needed — Tap 'Grant Shizuku'",
            AndroidShizukuState.NotRunning => "Shizuku Installed, Not Running (Start via Wireless Debugging)",
            _ => "Shizuku Not Installed (Tier 0 Local Mic Studio Ready)"
        };

    public static bool DetectSppContentionMessage(string? message)
    {
        if (string.IsNullOrWhiteSpace(message)) return false;
        return message.Contains("official manager", StringComparison.OrdinalIgnoreCase)
               || message.Contains("Wearable", StringComparison.OrdinalIgnoreCase)
               || message.Contains("in use", StringComparison.OrdinalIgnoreCase)
               || message.Contains("busy", StringComparison.OrdinalIgnoreCase)
               || message.Contains("socket", StringComparison.OrdinalIgnoreCase);
    }

    internal void UpdateSppContentionFromError(string? message)
    {
        if (!IsAndroidHost) return;
        IsSppContentionWarningActive = DetectSppContentionMessage(message);
    }

    public void RefreshAndroidCapabilities()
    {
        if (_androidHost == null)
            return;

        var caps = _androidHost.GetCapabilities();
        AndroidApiLevelLabel = caps.SdkInt > 0 ? $"Android API {caps.SdkInt} ({caps.Manufacturer})" : "Android";
        SupportsShizukuAudioPolicy = caps.SupportsShizukuAudioPolicy;
        SupportsA2dpCodecRestorer = caps.SupportsA2dpCodecRestorer;
        SupportsAuracastSettings = caps.SupportsAuracastSettings;
        IsShizukuInstalled = caps.ShizukuState != AndroidShizukuState.NotInstalled;
        IsShizukuReady = caps.SupportsShizukuAudioPolicy && caps.ShizukuState == AndroidShizukuState.Ready;
        CanRequestShizukuPermission = caps.SupportsShizukuAudioPolicy &&
                                      caps.ShizukuState == AndroidShizukuState.PermissionDenied;
        IsDeveloperOptionsEnabled = _androidHost.IsDeveloperOptionsEnabled();
        IsWirelessDebuggingEnabled = _androidHost.IsWirelessDebuggingEnabled();
        ShowPhoneOnlyShizukuWizard = caps.SupportsShizukuAudioPolicy && !IsShizukuReady;
        UpdateShizukuPhoneWizardCopy(caps.ShizukuState);
        IsConcurrentCaptureEnabled = _androidHost.IsConcurrentCaptureServiceEnabled();
        ShowEnableConcurrentCaptureButton = IsShizukuReady && !IsConcurrentCaptureEnabled;
        ShizukuStatusLabel = IsShizukuReady
            ? (IsConcurrentCaptureEnabled
                ? "Shizuku Ready (UID 2000) • Concurrent Capture Active"
                : "Shizuku Ready (UID 2000) • Enable Concurrent Capture for Voice Recorder")
            : FormatShizukuState(caps.ShizukuState, caps.SupportsShizukuAudioPolicy);
        AndroidOemHintText = caps.OemHint;

        PushAndroidRoutingConfig();
    }

    private void UpdateShizukuPhoneWizardCopy(AndroidShizukuState state)
    {
        var step1 = IsShizukuInstalled ? "[Done]" : "[Next]";
        var step2 = IsWirelessDebuggingEnabled
            ? "[Done]"
            : (IsShizukuInstalled ? "[Next]" : "[ ]");
        var step3 = state == AndroidShizukuState.Ready
            ? "[Done]"
            : (state == AndroidShizukuState.PermissionDenied ? "[Tap Grant]" : (IsWirelessDebuggingEnabled ? "[Next]" : "[ ]"));

        ShizukuWizardChecklistText =
            $"{step1} 1. Install Shizuku app\n" +
            $"{step2} 2. Turn on Wireless Debugging (on Wi-Fi — no PC needed)\n" +
            $"{step3} 3. Open Shizuku → Pair (first time only) → Start → return here";

        if (!IsShizukuInstalled)
        {
            ShizukuNextStepButtonLabel = "Step 1: Install Shizuku";
        }
        else if (state == AndroidShizukuState.PermissionDenied)
        {
            ShizukuNextStepButtonLabel = "Step 3: Grant Shizuku Permission";
        }
        else if (!IsDeveloperOptionsEnabled)
        {
            ShizukuNextStepButtonLabel = "Step 2: Unlock Developer Options";
        }
        else if (!IsWirelessDebuggingEnabled)
        {
            ShizukuNextStepButtonLabel = "Step 2: Turn On Wireless Debugging";
        }
        else
        {
            ShizukuNextStepButtonLabel = "Step 3: Open Shizuku & Tap Start";
        }
    }

    public void RunNextShizukuPhoneSetupStep()
    {
        if (_androidHost == null) return;
        RefreshAndroidCapabilities();
        if (IsShizukuReady) return;

        if (!IsShizukuInstalled)
        {
            _androidHost.OpenShizukuInstallPage();
        }
        else if (CanRequestShizukuPermission)
        {
            _androidHost.RequestShizukuPermission();
        }
        else if (!IsDeveloperOptionsEnabled || !IsWirelessDebuggingEnabled)
        {
            _androidHost.OpenDeveloperOrDeviceInfoSettings();
        }
        else
        {
            _androidHost.OpenShizukuAppOrGuide();
        }
    }

    public void OpenDeveloperOrDeviceInfoSettings() => _androidHost?.OpenDeveloperOrDeviceInfoSettings();

    public AndroidMicRoutingMode ResolveEffectiveAndroidRoutingMode()
    {
        if (!SupportsShizukuAudioPolicy || !IsShizukuReady)
            return AndroidMicRoutingMode.Tier0Local;

        if (AndroidExperimentalVoipMode)
            return AndroidMicRoutingMode.Tier1VoipExperimental;

        if (SelectedAndroidRoutingMode?.Mode == AndroidMicRoutingMode.Tier0Local)
            return AndroidMicRoutingMode.Tier0Local;

        return AndroidExperimentalRawLeAudio
            ? AndroidMicRoutingMode.Tier1NonCallRawLe
            : AndroidMicRoutingMode.Tier1NonCallHybrid;
    }

    private void PushAndroidRoutingConfig()
    {
        if (_androidHost == null) return;
        _androidHost.ConfigureAndroidRouting(
            ResolveEffectiveAndroidRoutingMode(),
            AndroidForceClassicSco,
            Math.Clamp(AndroidGracePeriodSec, 5, 30),
            MonitorEnabled);
    }

    public void RequestShizukuPermission()
    {
        _androidHost?.RequestShizukuPermission();
        RefreshAndroidCapabilities();
    }

    public void OpenShizukuApp() => _androidHost?.OpenShizukuAppOrGuide();

    public void OpenConcurrentCaptureSettings() => _androidHost?.OpenConcurrentCaptureSettings();

    public void OpenAuracastSettings() => _androidHost?.OpenAuracastSettings();

    public async Task TriggerPreWarmAsync()
    {
        if (_androidHost == null) return;
        PushAndroidRoutingConfig();
        PushParamsToHost();
        var ok = await _androidHost.PreWarmAsync(15);
        if (ok)
        {
            AndroidOnDemandStateLabel = FormatAndroidOnDemandState(AndroidOnDemandState.PreWarming);
            _telemetryTimer?.Start();
        }
    }

    public void ToggleLocalRecording()
    {
        if (_androidHost == null) return;
        if (IsLocalRecordingActive)
        {
            var path = _androidHost.StopLocalRecording(exportM4a: true);
            IsLocalRecordingActive = false;
            LastRecordedPathLabel = string.IsNullOrWhiteSpace(path)
                ? "No recording saved"
                : $"Saved: {System.IO.Path.GetFileName(path)}";
            HasLocalRecording = !string.IsNullOrWhiteSpace(path);
        }
        else
        {
            PushAndroidRoutingConfig();
            PushParamsToHost();
            var path = _androidHost.StartLocalRecording();
            IsLocalRecordingActive = !string.IsNullOrWhiteSpace(path);
            if (IsLocalRecordingActive)
            {
                LastRecordedPathLabel = "Recording denoised Buds audio...";
                _telemetryTimer?.Start();
            }
        }
    }

    public void PlayLastLocalRecording() => _androidHost?.PlayLastRecording();

    public void ShareLastLocalRecording(bool preferM4a) => _androidHost?.ShareLastRecording(preferM4a);

    public void ApplyA2dpCodecPreference()
    {
        if (_androidHost == null) return;
        var codec = SelectedA2dpCodec?.CodecType ?? -1;
        if (codec >= 0)
        {
            _androidHost.ApplyA2dpCodecPreference(codec, _settings.AndroidA2dpPreferredSampleRate, _settings.AndroidA2dpPreferredBitsPerSample);
        }
        PollTelemetryAndStatus();
    }

    /// <summary>
    /// Rebuilds the Local Monitor output list while enforcing the acoustic loopback guard:
    /// excludes virtual cables (e.g. `CABLE Input`) AND the currently selected Virtual Mic render endpoint.
    /// </summary>
    private void RebuildMonitorEndpoints()
    {
        var preferredMonitorId = SelectedMonitorEndpoint?.Id ?? _settings.MonitorDeviceId;
        var prevSync = _syncingFromSettings;
        _syncingFromSettings = true;
        try
        {
            RebuildMonitorEndpointsCore(preferredMonitorId);
        }
        finally
        {
            _syncingFromSettings = prevSync;
        }
        _settings.MonitorDeviceId = SelectedMonitorEndpoint?.Id;
    }

    private void RebuildMonitorEndpointsCore(string? preferredMonitorId)
    {
        var activeRenderId = SelectedRenderEndpoint?.Id;

        SelectedMonitorEndpoint = null;
        MonitorEndpoints.Clear();
        foreach (var ep in RenderEndpoints)
        {
            if (ep.IsVirtualCable)
                continue;
            if (!string.IsNullOrEmpty(activeRenderId) &&
                string.Equals(ep.Id, activeRenderId, StringComparison.Ordinal))
                continue;
            MonitorEndpoints.Add(ep);
        }

        SelectedMonitorEndpoint = !string.IsNullOrWhiteSpace(preferredMonitorId)
            ? MonitorEndpoints.FirstOrDefault(e => string.Equals(e.Id, preferredMonitorId, StringComparison.Ordinal))
              ?? MonitorEndpoints.FirstOrDefault(e => e.IsDefault)
              ?? MonitorEndpoints.FirstOrDefault()
            : MonitorEndpoints.FirstOrDefault(e => e.IsDefault)
              ?? MonitorEndpoints.FirstOrDefault();
    }

    public void ToggleEngine()
    {
        if (IsEngineRunning)
            StopEngine();
        else
            StartEngine();
    }

    public void StartEngine()
    {
        if (!_audioHost.IsSupported)
            return;

        PushParamsToHost();
        if (SelectedTierOption?.Index == 1)
        {
            var effectiveModelPath = !string.IsNullOrWhiteSpace(GtcrnModelPath)
                ? GtcrnModelPath
                : ResolveBundledGtcrnModelPath();
            if (!string.IsNullOrWhiteSpace(effectiveModelPath) || _androidHost != null)
            {
                ApplyGtcrnModelPath(effectiveModelPath ?? string.Empty);
            }
        }

        if (_androidHost != null)
        {
            PushAndroidRoutingConfig();
        }

        var monitorCandidate = MonitorEnabled ? SelectedMonitorEndpoint : null;
        var monitorId = monitorCandidate != null
                        && !monitorCandidate.IsVirtualCable
                        && !string.Equals(monitorCandidate.Id, SelectedRenderEndpoint?.Id, StringComparison.Ordinal)
            ? monitorCandidate.Id
            : null;
        var captureId = SelectedCaptureEndpoint?.Id;
        var renderId = SelectedRenderEndpoint?.Id;

        if (_androidHost != null)
        {
            // Run Android start off the Main Looper so Shizuku UserService binding
            // (whose ServiceConnection.onServiceConnected delivers on the Main Looper) never deadlocks/ANRs.
            EngineStateLabel = "Arming Mic Studio...";
            _ = Task.Run(() =>
            {
                var started = _audioHost.Start(captureId, renderId, monitorId);
                Dispatcher.UIThread.Post(() =>
                {
                    IsEngineRunning = started;
                    EngineStateLabel = started ? "Running" : "Failed to Start (Check Shizuku / Audio Permissions)";
                    if (started)
                        _telemetryTimer?.Start();
                });
            });
            return;
        }

        var startedDesktop = _audioHost.Start(captureId, renderId, monitorId);
        IsEngineRunning = startedDesktop;
        EngineStateLabel = startedDesktop ? "Running" : "Failed to Start (Check Audio Endpoints)";
        if (startedDesktop)
            _telemetryTimer?.Start();
    }

    public void StopEngine()
    {
        _audioHost.Stop();
        IsEngineRunning = false;
        EngineStateLabel = "Stopped";
        ResetIdleMeters();
    }

    private void ResetIdleMeters()
    {
        InputPeakDbfs = -96.0f;
        OutputPeakDbfs = -96.0f;
        InputMeterNormalized = 0.0;
        OutputMeterNormalized = 0.0;
        NoiseReductionDb = 0.0f;
        VadProbabilityPercent = 0.0;
        LatencyMs = 0.0f;
        IsLimiterActive = false;
        PreSpectrumDb = CreateFloorSpectrum();
        PostSpectrumDb = CreateFloorSpectrum();
    }

    private static float[] CreateFloorSpectrum()
    {
        var arr = new float[32];
        Array.Fill(arr, -96.0f);
        return arr;
    }

    public static string? ResolveBundledGtcrnModelPath()
    {
        var baseDir = AppContext.BaseDirectory;
        string[] candidates =
        [
            System.IO.Path.Combine(baseDir, "Resources", "Models", "gtcrn_simple.onnx"),
            System.IO.Path.Combine(baseDir, "gtcrn_simple.onnx")
        ];
        foreach (var path in candidates)
        {
            if (System.IO.File.Exists(path))
                return path;
        }
        return null;
    }

    public void ApplyGtcrnModelPath(string path)
    {
        var customPath = path?.Trim() ?? string.Empty;
        if (!string.Equals(GtcrnModelPath, customPath, StringComparison.Ordinal))
        {
            GtcrnModelPath = customPath;
        }

        var effectivePath = !string.IsNullOrWhiteSpace(customPath)
            ? customPath
            : ResolveBundledGtcrnModelPath() ?? string.Empty;

        // On Android, empty path instructs Kotlin `GtcrnModelBundler` to load the bundled APK asset.
        if (string.IsNullOrWhiteSpace(effectivePath) && _androidHost == null)
        {
            IsFallbackToRnnoiseBannerVisible = SelectedTierOption?.Index is 1 or 2;
            FallbackBannerMessage = "GTCRN .onnx weights not found — running Tier 1 RNNoise so noise cancellation remains active.";
            return;
        }

        var loaded = _audioHost.LoadGtcrnModel(effectivePath, out var fellBack);
        IsFallbackToRnnoiseBannerVisible = fellBack || !loaded;
        FallbackBannerMessage = loaded && !fellBack
            ? (string.IsNullOrWhiteSpace(customPath)
                ? "Bundled MIT GTCRN ONNX model active (16 kHz, 257-bin complex STFT)."
                : $"GTCRN ONNX model staged: {customPath}")
            : "GTCRN .onnx weights or ONNX Runtime unavailable — automatically fell back to Tier 1 RNNoise.";
    }

    public void ApplyStudioVoicePreset()
    {
        VocalCompressorEnabled = true;
        EqEnabled = true;
        EqBand0Db = -2.0; // 100 Hz: trim low proximity/wind rumble
        EqBand1Db = -3.0; // 300 Hz: de-muddy nasal/boxy earbud coloration
        EqBand2Db = 0.0;  // 1 kHz: natural vocal core
        EqBand3Db = 3.0;  // 3 kHz: vocal clarity & consonant presence
        EqBand4Db = 2.0;  // 8 kHz: smooth broadcast air without over-boosting residual hiss
        MakeupGainDb = 2.0; // pairs with Compressor's +2.5 dB auto-makeup for clean +4.5 dB presence
    }

    /// <summary>
    /// One-click turnkey configuration for users who don't want to tune individual DSP knobs:
    /// configures Tier 2 Bundled MIT GTCRN at 65% (31.4 dB limit + progressive post-filter),
    /// 120 Hz wind HPF, gentle hysteresis gate, 0 ms Broadcast Vocal Compressor &amp; De-Esser,
    /// refined Studio Voice EQ, optimal platform routing, and auto-starts Mic Studio if ready.
    /// </summary>
    public void ApplyRecommendedOneClickSetup(bool autoStartIfReady = true)
    {
        Bypass = false;
        MonitorResidual = false;
        HpfEnabled = true;
        SuppressionStrengthPercent = 65.0; // 31.4 dB limit + engages GTCRN progressive post-filter against speech static

        GateEnabled = true;
        GateOpenThresholdDb = -40.0;
        GateCloseThresholdDb = -46.0;
        GateHoldMs = 100.0;
        GateReleaseMs = 120.0;
        GateFloorDb = -45.0;

        ApplyStudioVoicePreset();

        if (TierOptions.Count > 1)
        {
            SelectedTierOption = TierOptions[1]; // Tier 2 — Bundled MIT GTCRN
        }

        if (_androidHost != null)
        {
            RefreshAndroidCapabilities();
            SelectedAndroidRoutingMode = IsShizukuReady
                ? AndroidRoutingModeChoices.FirstOrDefault(x => x.Mode == AndroidMicRoutingMode.Tier1NonCallHybrid) ?? AndroidRoutingModeChoices[0]
                : AndroidRoutingModeChoices.FirstOrDefault(x => x.Mode == AndroidMicRoutingMode.Tier0Local) ?? AndroidRoutingModeChoices[0];
            AndroidExperimentalRawLeAudio = false;
            AndroidExperimentalVoipMode = false;
            AndroidForceClassicSco = false;
            AndroidGracePeriodSec = 12;
            PushAndroidRoutingConfig();
        }
        else
        {
            AutoStartOnConnect = true;
            RefreshEndpoints();
        }

        PushParamsToHost();

        if (autoStartIfReady && IsHostSupported && !IsEngineRunning)
        {
            var canAutoStart = _androidHost == null || IsShizukuReady || SelectedAndroidRoutingMode?.Mode == AndroidMicRoutingMode.Tier0Local;
            if (canAutoStart)
            {
                StartEngine();
            }
        }

        RecommendedSetupBannerMessage = _androidHost != null
            ? (IsShizukuReady
                ? (IsConcurrentCaptureEnabled
                    ? "Recommended Broadcast Setup applied (Tier 2 GTCRN 65% + Vocal Compressor + Studio EQ + Shizuku 32 kHz Hybrid)."
                    : "Recommended Setup applied — turn ON 'Galaxy Buds Studio Concurrent Mic' in Accessibility Settings, then tap Stop & Start Mic Studio so Voice Recorder never cuts out.")
                : "Recommended Broadcast Setup applied (Tier 2 GTCRN 65% + Vocal Compressor + Studio EQ). Start Shizuku for system-wide Voice Recorder & Gemini routing.")
            : "Recommended Broadcast Setup applied (Tier 2 GTCRN 65% + Vocal Compressor + Studio EQ + Auto-Start on Connect).";
        IsRecommendedSetupBannerVisible = true;
    }

    public void ApplySimpleNoiseLevel(double strengthPercent)
    {
        Bypass = false;
        MonitorResidual = false;
        HpfEnabled = true;
        SuppressionStrengthPercent = Math.Clamp(strengthPercent, 0.0, 100.0);
        if (TierOptions.Count > 1 && SelectedTierOption?.Index != 1)
        {
            SelectedTierOption = TierOptions[1]; // Bundled MIT GTCRN
        }
        PushParamsToHost();
        this.RaisePropertyChanged(nameof(SimpleNoiseLevelSummary));
    }

    public void ResetMicEq()
    {
        EqBand0Db = 0.0;
        EqBand1Db = 0.0;
        EqBand2Db = 0.0;
        EqBand3Db = 0.0;
        EqBand4Db = 0.0;
    }

    public async Task OpenVirtualCableWizardAsync()
    {
        if (MainView.Instance == null)
            return;
        await VirtualCableWizardDialog.ShowDialogAsync(_audioHost);
        RefreshEndpoints();
    }

    public void PollTelemetryAndStatus()
    {
        if (_androidHost != null)
        {
            // Auto-refresh Shizuku / Concurrent Capture readiness every ~1.5 s so users never need to tap Refresh
            if ((!IsShizukuReady || !IsConcurrentCaptureEnabled) && ++_androidCapPollCounter >= 45)
            {
                _androidCapPollCounter = 0;
                RefreshAndroidCapabilities();
            }

            if (_androidHost.TryGetAndroidStatus(out var androidStatus))
            {
                ApplyAndroidStatus(androidStatus);
            }
        }
        else if (_audioHost.TryGetStatus(out var status))
        {
            ApplyEngineStatus(status);
        }

        if (_audioHost.TryGetTelemetry(out var tel))
        {
            ApplyTelemetrySnapshot(tel);
        }
    }

    internal void ApplyAndroidStatus(AndroidMicStudioStatus st)
    {
        IsEngineRunning = st.CaptureActive || st.PolicyRegistered || st.RoutingState == AndroidOnDemandState.PreWarming;
        EngineStateLabel = st.CellularHandoffActive
            ? "Cellular Call Handoff (SM-R640)"
            : st.PolicyRegistered
                ? "Shizuku Virtual Mic Armed"
                : st.CaptureActive
                    ? "Local Mic Studio Active"
                    : "Stopped";
        AndroidOnDemandStateLabel = FormatAndroidOnDemandState(st.RoutingState);
        IsAndroidClientSilencedWarning = st.ClientSilenced;
        IsAndroidCellularHandoffActive = st.CellularHandoffActive;
        IsAndroidPcmVerified = st.PcmVerified;
        IsLocalRecordingActive = st.LocalRecordingActive;
        if (!string.IsNullOrWhiteSpace(st.LastRecordedPath))
        {
            HasLocalRecording = true;
            LastRecordedPathLabel = $"Last clip: {System.IO.Path.GetFileName(st.LastRecordedPath)}";
        }
        if (!string.IsNullOrWhiteSpace(st.A2dpCodecSummary))
        {
            A2dpCodecSummaryLabel = st.A2dpCodecSummary;
        }
        BtProfileHudLabel = FormatBtProfileHud(st.BtProfileKind, st.ActiveSampleRateHz);
        var requestedNonRnnoise = (SelectedTierOption?.Index ?? 0) != 0;
        IsFallbackToRnnoiseBannerVisible = st.FallbackToRnnoise ||
                                           (requestedNonRnnoise && st.ActiveTier == MicStudioEngineTier.Rnnoise);
    }

    internal void ApplyEngineStatus(MicStudioEngineStatus status)
    {
        IsEngineRunning = status.EngineState is MicStudioEngineState.Running or MicStudioEngineState.RecoveringCapture;
        EngineStateLabel = status.EngineState switch
        {
            MicStudioEngineState.Running => "Running (MMCSS Pro Audio)",
            MicStudioEngineState.RecoveringCapture => "Hot-Swapping Bluetooth Capture (200 ms Debounce)...",
            MicStudioEngineState.Error => "Audio Device Error",
            _ => "Stopped"
        };
        BtProfileHudLabel = FormatBtProfileHud(status.BtProfileKind, status.ActiveSampleRateHz);
        HotSwapCount = status.HotSwapCount;
        UnderrunCount = status.UnderrunCount;
        IsSysFxDoubleDenoiseWarningActive = status.SysFxWarningActive || SelectedCaptureEndpoint?.SysFxEnabled == true;
        IsDefaultRenderHijackedByVirtualCable = status.DefaultRenderIsVirtualCable;

        var requestedNonRnnoise = (SelectedTierOption?.Index ?? 0) != 0;
        if (status.FallbackToRnnoise || (requestedNonRnnoise && status.ActiveTier == MicStudioEngineTier.Rnnoise))
        {
            IsFallbackToRnnoiseBannerVisible = true;
            FallbackBannerMessage = (SelectedTierOption?.Index ?? 0) == 2
                ? "Tier 3 DeepFilterNet3_ll requires optional desktop weights — automatically running Tier 1 RNNoise."
                : "GTCRN .onnx weights or ONNX Runtime unavailable — automatically running Tier 1 RNNoise.";
        }
        else if (!requestedNonRnnoise)
        {
            IsFallbackToRnnoiseBannerVisible = false;
        }
    }

    internal void ApplyTelemetrySnapshot(MicStudioTelemetrySnapshot tel)
    {
        InputPeakDbfs = tel.InputPeakDbfs;
        OutputPeakDbfs = tel.OutputPeakDbfs;
        InputMeterNormalized = Math.Clamp((tel.InputPeakDbfs + 96.0) / 96.0 * 100.0, 0.0, 100.0);
        OutputMeterNormalized = Math.Clamp((tel.OutputPeakDbfs + 96.0) / 96.0 * 100.0, 0.0, 100.0);
        NoiseReductionDb = tel.NoiseReductionDb;
        VadProbabilityPercent = Math.Clamp(tel.VadProbability * 100.0, 0.0, 100.0);
        LatencyMs = tel.LatencyMs;
        IsLimiterActive = tel.OutputPeakDbfs >= -1.25f;
        PreSpectrumDb = tel.PreFftDb;
        PostSpectrumDb = tel.PostFftDb;
    }

    // -------------------------------------------------------------------------
    // Per-App Auto-Profile Management
    // -------------------------------------------------------------------------

    public void AddQuickRule(string name, string processName, bool matchMicOnly, double strengthPercent)
    {
        if (_rules.Any(r => AppProfileCoordinator.ProcessMatches(r.ProcessName, processName)))
            return;

        _rules.Add(new AppProfileRule
        {
            Name = name,
            ProcessName = processName,
            Enabled = true,
            MatchMicSessionOnly = matchMicOnly,
            ApplyNoiseControl = true,
            NoiseControlMode = NoiseControlModes.NoiseReduction,
            ApplyEqualizer = false, // Issue #720: never touch earbud EQ unless user explicitly opts in
            ApplyMicStudio = true,
            MicStudioEnabled = true,
            MicStudioStrengthPercent = strengthPercent,
            MicStudioTier = 0
        });
        _profileCoordinator.ReevaluateNow();
    }

    public void AddCustomRule()
    {
        if (string.IsNullOrWhiteSpace(NewRuleProcessName))
            return;

        var proc = NewRuleProcessName.Trim();
        var displayName = string.IsNullOrWhiteSpace(NewRuleName) ? proc : NewRuleName.Trim();

        _rules.Add(new AppProfileRule
        {
            Name = displayName,
            ProcessName = proc,
            Enabled = true,
            MatchMicSessionOnly = NewRuleMatchMicOnly,
            ApplyNoiseControl = true,
            NoiseControlMode = NewRuleNoiseControl?.Mode ?? NoiseControlModes.NoiseReduction,
            ApplyEqualizer = NewRuleApplyEqualizer,
            EqualizerPreset = Math.Clamp(NewRuleEqPreset, 0, 4),
            ApplyMicStudio = true,
            MicStudioEnabled = true,
            MicStudioStrengthPercent = NewRuleMicStrengthPercent,
            MicStudioTier = SelectedTierOption?.Index ?? 0,
            MicStudioGateEnabled = GateEnabled,
            MicStudioEqEnabled = EqEnabled
        });

        NewRuleName = string.Empty;
        NewRuleProcessName = string.Empty;
    }

    public void RemoveRule(AppProfileRule? rule)
    {
        if (rule != null)
        {
            _rules.Remove(rule);
            _profileCoordinator.ReevaluateNow();
        }
    }

    // -------------------------------------------------------------------------
    // IAppProfileActionTarget (SM-R640 + Mic Studio execution)
    // -------------------------------------------------------------------------

    public ProfileBaselineSnapshot CaptureBaseline()
    {
        var cache = DeviceMessageCache.Instance.ExtendedStatusUpdate;
        return new ProfileBaselineSnapshot(
            NoiseControlMode: cache?.NoiseControlMode,
            EqualizerCaptured: cache != null,
            EqualizerEnabled: cache != null && cache.EqualizerMode != 0,
            EqualizerPreset: cache != null && cache.EqualizerMode > 0 ? Math.Clamp(cache.EqualizerMode - 1, 0, 4) : 2,
            MicStudioRunning: IsEngineRunning,
            MicStudioStrengthPercent: SuppressionStrengthPercent,
            MicStudioTier: SelectedTierOption?.Index ?? 0,
            MicStudioGateEnabled: GateEnabled,
            MicStudioEqEnabled: EqEnabled);
    }

    public async Task ApplyNoiseControlAsync(NoiseControlModes mode)
    {
        try
        {
            if (BluetoothImpl.Instance.IsConnected)
            {
                await BluetoothImpl.Instance.SendRequestAsync(MsgIds.NOISE_CONTROLS, (byte)mode);
            }
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AppProfile: failed applying NoiseControlMode {Mode}", mode);
        }
    }

    public async Task ApplyEqualizerPresetAsync(bool enabled, int preset)
    {
        try
        {
            if (BluetoothImpl.Instance.IsConnected)
            {
                await BluetoothImpl.Instance.SendAsync(new SetEqualizerEncoder
                {
                    IsEnabled = enabled,
                    Preset = Math.Clamp(preset, 0, 4)
                });
            }
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AppProfile: failed applying EQ preset {Preset}", preset);
        }
    }

    public void ApplyMicStudioPreset(bool enabled, double strengthPercent, int tier, bool gateEnabled, bool eqEnabled)
    {
        void Apply()
        {
            SuppressionStrengthPercent = Math.Clamp(strengthPercent, 0.0, 100.0);
            SelectedTierOption = TierOptions.FirstOrDefault(t => t.Index == tier) ?? TierOptions[0];
            GateEnabled = gateEnabled;
            EqEnabled = eqEnabled;
            if (enabled && !IsEngineRunning && IsHostSupported)
                StartEngine();
            else if (!enabled && IsEngineRunning)
                StopEngine();
            else
                PushParamsToHost();
        }

        if (Dispatcher.UIThread.CheckAccess())
            Apply();
        else
            Dispatcher.UIThread.Post(Apply);
    }

    // -------------------------------------------------------------------------
    // Settings Sync & Real-Time Atomic Parameter Push
    // -------------------------------------------------------------------------

    private void LoadFromSettings()
    {
        _syncingFromSettings = true;
        try
        {
            IsSimpleMode = _settings.SimpleMode;
            AutoStartOnConnect = _settings.AutoStartOnConnect;
            MonitorEnabled = _settings.MonitorEnabled;
            Bypass = _settings.Bypass;
            SuppressionStrengthPercent = _settings.SuppressionStrengthPercent;
            MonitorResidual = _settings.MonitorResidual;
            HpfEnabled = _settings.HpfEnabled;
            SelectedTierOption = TierOptions.FirstOrDefault(t => t.Index == _settings.EngineTier) ?? TierOptions[0];
            GtcrnModelPath = _settings.GtcrnModelPath;
            Dfn3ModelPath = _settings.Dfn3ModelPath;
            GateEnabled = _settings.GateEnabled;
            GateOpenThresholdDb = _settings.GateOpenThresholdDb;
            GateCloseThresholdDb = _settings.GateCloseThresholdDb;
            GateHoldMs = _settings.GateHoldMs;
            GateReleaseMs = _settings.GateReleaseMs;
            GateFloorDb = _settings.GateFloorDb;
            EqEnabled = _settings.EqEnabled;
            VocalCompressorEnabled = _settings.VocalCompressorEnabled;
            EqBand0Db = _settings.EqBand0Db;
            EqBand1Db = _settings.EqBand1Db;
            EqBand2Db = _settings.EqBand2Db;
            EqBand3Db = _settings.EqBand3Db;
            EqBand4Db = _settings.EqBand4Db;
            MakeupGainDb = _settings.MakeupGainDb;
            AutoProfilesEnabled = _settings.AutoProfilesEnabled;
            NewRuleNoiseControl = NoiseControlChoices[1]; // ANC default
            SuppressionReadout = FormatSuppressionReadout(SuppressionStrengthPercent);

            SelectedAndroidRoutingMode = AndroidRoutingModeChoices
                .FirstOrDefault(x => (int)x.Mode == _settings.AndroidRoutingMode)
                ?? AndroidRoutingModeChoices[1];
            AndroidForceClassicSco = _settings.AndroidForceClassicSco;
            AndroidGracePeriodSec = Math.Clamp(_settings.AndroidGracePeriodSec, 5, 30);
            AndroidExperimentalRawLeAudio = _settings.AndroidExperimentalRawLeAudio;
            AndroidExperimentalVoipMode = _settings.AndroidExperimentalVoipMode;
            SelectedA2dpCodec = AndroidA2dpCodecChoices
                .FirstOrDefault(x => x.CodecType == _settings.AndroidA2dpPreferredCodec)
                ?? AndroidA2dpCodecChoices[0];
            AndroidAbsoluteVolumeEnabled = _settings.AndroidAbsoluteVolumeEnabled;
        }
        finally
        {
            _syncingFromSettings = false;
        }
    }

    private void OnSelfPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_syncingFromSettings)
            return;

        switch (e.PropertyName)
        {
            case nameof(IsSimpleMode):
                _settings.SimpleMode = IsSimpleMode;
                this.RaisePropertyChanged(nameof(IsAdvancedMode));
                this.RaisePropertyChanged(nameof(IsAdvancedAndroidControlsVisible));
                this.RaisePropertyChanged(nameof(IsAdvancedDesktopControlsVisible));
                this.RaisePropertyChanged(nameof(IsAdvancedProfileWatcherVisible));
                this.RaisePropertyChanged(nameof(IsAdvancedA2dpVisible));
                break;
            case nameof(SuppressionStrengthPercent):
                SuppressionReadout = FormatSuppressionReadout(SuppressionStrengthPercent);
                _settings.SuppressionStrengthPercent = SuppressionStrengthPercent;
                this.RaisePropertyChanged(nameof(SimpleNoiseLevelSummary));
                this.RaisePropertyChanged(nameof(IsSimpleLightActive));
                this.RaisePropertyChanged(nameof(IsSimpleBalancedActive));
                this.RaisePropertyChanged(nameof(IsSimpleMaxActive));
                PushParamsToHost();
                break;
            case nameof(AutoStartOnConnect):
                _settings.AutoStartOnConnect = AutoStartOnConnect;
                break;
            case nameof(SelectedCaptureEndpoint):
                _settings.CaptureDeviceId = SelectedCaptureEndpoint?.Id;
                IsSysFxDoubleDenoiseWarningActive = SelectedCaptureEndpoint?.SysFxEnabled == true;
                break;
            case nameof(SelectedRenderEndpoint):
                _settings.RenderDeviceId = SelectedRenderEndpoint?.Id;
                RebuildMonitorEndpoints();
                break;
            case nameof(SelectedMonitorEndpoint):
                _settings.MonitorDeviceId = SelectedMonitorEndpoint?.Id;
                break;
            case nameof(MonitorEnabled):
                _settings.MonitorEnabled = MonitorEnabled;
                if (IsAndroidHost)
                    PushAndroidRoutingConfig();
                if (IsEngineRunning) StartEngine(); // Rebind optional monitor thread
                break;
            case nameof(Bypass):
                _settings.Bypass = Bypass;
                PushParamsToHost();
                break;
            case nameof(MonitorResidual):
                _settings.MonitorResidual = MonitorResidual;
                PushParamsToHost();
                break;
            case nameof(HpfEnabled):
                _settings.HpfEnabled = HpfEnabled;
                PushParamsToHost();
                break;
            case nameof(SelectedTierOption):
                var idx = SelectedTierOption?.Index ?? 0;
                _settings.EngineTier = idx;
                IsGtcrnSelected = idx == 1;
                IsDfn3Selected = idx == 2;
                if (idx == 0) IsFallbackToRnnoiseBannerVisible = false;
                PushParamsToHost();
                if (idx == 1 && _audioHost.IsSupported)
                {
                    ApplyGtcrnModelPath(GtcrnModelPath);
                }
                break;
            case nameof(GtcrnModelPath):
                _settings.GtcrnModelPath = GtcrnModelPath;
                break;
            case nameof(Dfn3ModelPath):
                _settings.Dfn3ModelPath = Dfn3ModelPath;
                break;
            case nameof(GateEnabled):
                _settings.GateEnabled = GateEnabled;
                PushParamsToHost();
                break;
            case nameof(GateOpenThresholdDb):
                _settings.GateOpenThresholdDb = GateOpenThresholdDb;
                PushParamsToHost();
                break;
            case nameof(GateCloseThresholdDb):
                _settings.GateCloseThresholdDb = GateCloseThresholdDb;
                PushParamsToHost();
                break;
            case nameof(GateHoldMs):
                _settings.GateHoldMs = GateHoldMs;
                PushParamsToHost();
                break;
            case nameof(GateReleaseMs):
                _settings.GateReleaseMs = GateReleaseMs;
                PushParamsToHost();
                break;
            case nameof(GateFloorDb):
                _settings.GateFloorDb = GateFloorDb;
                PushParamsToHost();
                break;
            case nameof(EqEnabled):
                _settings.EqEnabled = EqEnabled;
                this.RaisePropertyChanged(nameof(IsStudioVoiceSimpleEnabled));
                PushParamsToHost();
                break;
            case nameof(VocalCompressorEnabled):
                _settings.VocalCompressorEnabled = VocalCompressorEnabled;
                this.RaisePropertyChanged(nameof(IsStudioVoiceSimpleEnabled));
                PushParamsToHost();
                break;
            case nameof(EqBand0Db):
                _settings.EqBand0Db = EqBand0Db;
                PushParamsToHost();
                break;
            case nameof(EqBand1Db):
                _settings.EqBand1Db = EqBand1Db;
                PushParamsToHost();
                break;
            case nameof(EqBand2Db):
                _settings.EqBand2Db = EqBand2Db;
                PushParamsToHost();
                break;
            case nameof(EqBand3Db):
                _settings.EqBand3Db = EqBand3Db;
                PushParamsToHost();
                break;
            case nameof(EqBand4Db):
                _settings.EqBand4Db = EqBand4Db;
                PushParamsToHost();
                break;
            case nameof(MakeupGainDb):
                _settings.MakeupGainDb = MakeupGainDb;
                PushParamsToHost();
                break;
            case nameof(AutoProfilesEnabled):
                _settings.AutoProfilesEnabled = AutoProfilesEnabled;
                break;
            case nameof(SelectedAndroidRoutingMode):
                _settings.AndroidRoutingMode = (int)(SelectedAndroidRoutingMode?.Mode ?? AndroidMicRoutingMode.Tier0Local);
                PushAndroidRoutingConfig();
                break;
            case nameof(AndroidForceClassicSco):
                _settings.AndroidForceClassicSco = AndroidForceClassicSco;
                PushAndroidRoutingConfig();
                break;
            case nameof(AndroidGracePeriodSec):
                _settings.AndroidGracePeriodSec = Math.Clamp(AndroidGracePeriodSec, 5, 30);
                PushAndroidRoutingConfig();
                break;
            case nameof(AndroidExperimentalRawLeAudio):
                _settings.AndroidExperimentalRawLeAudio = AndroidExperimentalRawLeAudio;
                PushAndroidRoutingConfig();
                break;
            case nameof(AndroidExperimentalVoipMode):
                _settings.AndroidExperimentalVoipMode = AndroidExperimentalVoipMode;
                PushAndroidRoutingConfig();
                break;
            case nameof(SelectedA2dpCodec):
                _settings.AndroidA2dpPreferredCodec = SelectedA2dpCodec?.CodecType ?? -1;
                break;
            case nameof(AndroidAbsoluteVolumeEnabled):
                _settings.AndroidAbsoluteVolumeEnabled = AndroidAbsoluteVolumeEnabled;
                _androidHost?.SetAbsoluteVolumeEnabled(AndroidAbsoluteVolumeEnabled);
                break;
        }
    }

    public MicStudioDspConfig BuildCurrentDspConfig() => new(
        Bypass: Bypass,
        SuppressionStrength: (float)Math.Clamp(SuppressionStrengthPercent / 100.0, 0.0, 1.0),
        MonitorResidual: MonitorResidual,
        HpfEnabled: HpfEnabled,
        EqEnabled: EqEnabled,
        MakeupGainDb: (float)MakeupGainDb,
        Tier: (MicStudioEngineTier)(SelectedTierOption?.Index ?? 0),
        Gate: new MicStudioGateConfig(
            Enabled: GateEnabled,
            OpenThresholdDb: (float)GateOpenThresholdDb,
            CloseThresholdDb: (float)GateCloseThresholdDb,
            HoldMs: (float)GateHoldMs,
            ReleaseMs: (float)GateReleaseMs,
            FloorDb: (float)GateFloorDb),
        EqBands:
        [
            new MicStudioEqBandConfig(100.0f, 0.707f, (float)EqBand0Db, true),
            new MicStudioEqBandConfig(300.0f, 1.0f, (float)EqBand1Db, true),
            new MicStudioEqBandConfig(1000.0f, 1.0f, (float)EqBand2Db, true),
            new MicStudioEqBandConfig(3000.0f, 1.0f, (float)EqBand3Db, true),
            new MicStudioEqBandConfig(8000.0f, 0.707f, (float)EqBand4Db, true)
        ],
        VocalCompressorEnabled: VocalCompressorEnabled);

    private void PushParamsToHost()
    {
        if (!_audioHost.IsSupported)
            return;
        _audioHost.UpdateParams(BuildCurrentDspConfig());
    }

    public void Dispose()
    {
        if (_disposed)
            return;
        _disposed = true;
        _telemetryTimer?.Stop();
        _profileCoordinator.Dispose();
        _audioHost.Stop();
    }

    // -------------------------------------------------------------------------
    // Reactive Properties
    // -------------------------------------------------------------------------

    [Reactive] private bool _isSimpleMode = true;
    [Reactive] private bool _isEngineRunning;
    [Reactive] private string _engineStateLabel = "Stopped";
    [Reactive] private string _btProfileHudLabel = "Idle / Waiting for Capture";
    [Reactive] private uint _hotSwapCount;
    [Reactive] private uint _underrunCount;
    [Reactive] private bool _hasVirtualCableDetected;
    [Reactive] private bool _isDefaultRenderHijackedByVirtualCable;
    [Reactive] private bool _isSysFxDoubleDenoiseWarningActive;
    [Reactive] private bool _isFallbackToRnnoiseBannerVisible;
    [Reactive] private string _fallbackBannerMessage = string.Empty;
    [Reactive] private bool _isRecommendedSetupBannerVisible;
    [Reactive] private string _recommendedSetupBannerMessage = string.Empty;

    [Reactive] private bool _autoStartOnConnect;
    [Reactive] private MicStudioAudioEndpoint? _selectedCaptureEndpoint;
    [Reactive] private MicStudioAudioEndpoint? _selectedRenderEndpoint;
    [Reactive] private MicStudioAudioEndpoint? _selectedMonitorEndpoint;
    [Reactive] private bool _monitorEnabled;

    [Reactive] private bool _bypass;
    [Reactive] private double _suppressionStrengthPercent = 50.0;
    [Reactive] private string _suppressionReadout = "50% — 21.2 dB limit";
    [Reactive] private bool _monitorResidual;
    [Reactive] private bool _hpfEnabled = true;

    [Reactive] private MicTierOption? _selectedTierOption;
    [Reactive] private bool _isGtcrnSelected;
    [Reactive] private bool _isDfn3Selected;
    [Reactive] private string _gtcrnModelPath = string.Empty;
    [Reactive] private string _dfn3ModelPath = string.Empty;

    [Reactive] private bool _gateEnabled;
    [Reactive] private double _gateOpenThresholdDb = -42.0;
    [Reactive] private double _gateCloseThresholdDb = -48.0;
    [Reactive] private double _gateHoldMs = 80.0;
    [Reactive] private double _gateReleaseMs = 120.0;
    [Reactive] private double _gateFloorDb = -40.0;

    [Reactive] private bool _eqEnabled;
    [Reactive] private bool _vocalCompressorEnabled;
    [Reactive] private double _eqBand0Db;
    [Reactive] private double _eqBand1Db;
    [Reactive] private double _eqBand2Db;
    [Reactive] private double _eqBand3Db;
    [Reactive] private double _eqBand4Db;
    [Reactive] private double _makeupGainDb;

    [Reactive] private float _inputPeakDbfs = -96.0f;
    [Reactive] private float _outputPeakDbfs = -96.0f;
    [Reactive] private double _inputMeterNormalized;
    [Reactive] private double _outputMeterNormalized;
    [Reactive] private float _noiseReductionDb;
    [Reactive] private double _vadProbabilityPercent;
    [Reactive] private float _latencyMs;
    [Reactive] private bool _isLimiterActive;
    [Reactive] private float[] _preSpectrumDb = CreateFloorSpectrum();
    [Reactive] private float[] _postSpectrumDb = CreateFloorSpectrum();

    [Reactive] private bool _autoProfilesEnabled = true;
    [Reactive] private string _activeAutoProfileLabel = "Default / Baseline";
    [Reactive] private string _newRuleName = string.Empty;
    [Reactive] private string _newRuleProcessName = string.Empty;
    [Reactive] private bool _newRuleMatchMicOnly = true;
    [Reactive] private NoiseControlChoice? _newRuleNoiseControl;
    [Reactive] private bool _newRuleApplyEqualizer;
    [Reactive] private int _newRuleEqPreset = 2;
    [Reactive] private double _newRuleMicStrengthPercent = 65.0;

    // Android Capability, Routing, On-Demand, Local Recorder & A2DP Properties
    [Reactive] private string _androidApiLevelLabel = "Android";
    [Reactive] private string _shizukuStatusLabel = "Checking Shizuku...";
    [Reactive] private string _androidOemHintText = string.Empty;
    [Reactive] private bool _supportsShizukuAudioPolicy;
    [Reactive] private bool _supportsA2dpCodecRestorer;
    [Reactive] private bool _supportsAuracastSettings;
    [Reactive] private bool _isShizukuInstalled;
    [Reactive] private bool _isShizukuReady;
    [Reactive] private bool _canRequestShizukuPermission;
    [Reactive] private bool _isDeveloperOptionsEnabled;
    [Reactive] private bool _isWirelessDebuggingEnabled;
    [Reactive] private bool _showPhoneOnlyShizukuWizard;
    [Reactive] private string _shizukuWizardChecklistText = string.Empty;
    [Reactive] private string _shizukuNextStepButtonLabel = "Setup Shizuku (Phone Only)";
    [Reactive] private bool _isConcurrentCaptureEnabled;
    [Reactive] private bool _showEnableConcurrentCaptureButton;
    [Reactive] private bool _isSppContentionWarningActive;
    [Reactive] private AndroidRoutingModeChoice? _selectedAndroidRoutingMode;
    [Reactive] private bool _androidExperimentalRawLeAudio;
    [Reactive] private bool _androidExperimentalVoipMode;
    [Reactive] private bool _androidForceClassicSco;
    [Reactive] private int _androidGracePeriodSec = 12;
    [Reactive] private string _androidOnDemandStateLabel = "Idle — Media Protected";
    [Reactive] private bool _isAndroidClientSilencedWarning;
    [Reactive] private bool _isAndroidCellularHandoffActive;
    [Reactive] private bool _isAndroidPcmVerified;
    [Reactive] private bool _isLocalRecordingActive;
    [Reactive] private bool _hasLocalRecording;
    [Reactive] private string _lastRecordedPathLabel = "No voice memo recorded yet";
    [Reactive] private string _a2dpCodecSummaryLabel = "A2DP codec status pending...";
    [Reactive] private AndroidA2dpCodecChoice? _selectedA2dpCodec;
    [Reactive] private bool _androidAbsoluteVolumeEnabled = true;
}
