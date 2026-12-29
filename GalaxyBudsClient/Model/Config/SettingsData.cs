using System.Collections.ObjectModel;
using System.ComponentModel;
using GalaxyBudsClient.Model.Constants;
using ReactiveUI;

namespace GalaxyBudsClient.Model.Config;

/*
 * These types are serialized by the System.Text.Json source generator (SettingsSerializerContext)
 * for AOT support (Android). ReactiveUI.SourceGenerators output is not visible to the STJ source
 * generator (source generators cannot chain), and ReactiveUI.Fody is incompatible with ReactiveUI 26.
 * The reactive properties are therefore implemented manually with RaiseAndSetIfChanged so the STJ
 * source generator sees them as regular properties.
 */


public class TouchAction : ReactiveObject
{
    private CustomActions _action;
    public CustomActions Action { get => _action; set => this.RaiseAndSetIfChanged(ref _action, value); }
    private string _parameter = string.Empty;
    public string Parameter { get => _parameter; set => this.RaiseAndSetIfChanged(ref _parameter, value); }
}

public class Device : ReactiveObject
{
    private Models _model = Models.NULL;
    public Models Model { get => _model; set => this.RaiseAndSetIfChanged(ref _model, value); }
    private string _macAddress = string.Empty;
    public string MacAddress { get => _macAddress; set => this.RaiseAndSetIfChanged(ref _macAddress, value); }
    private string _name = string.Empty;
    public string Name { get => _name; set => this.RaiseAndSetIfChanged(ref _name, value); }
    private DeviceIds? _deviceColor;
    public DeviceIds? DeviceColor { get => _deviceColor; set => this.RaiseAndSetIfChanged(ref _deviceColor, value); }

    // Custom EQ band table is not retained by the firmware across power cycles, so persist it
    // here and re-apply on connect (see App.OnExtendedStatusUpdate). CustomEqualizerBands holds the
    // currently-active slot's curve (what gets re-pushed). The firmware has only one custom table,
    // so multiple "Custom" slots are stored app-side here and the active one is pushed on selection.
    private bool _customEqualizerEnabled;
    public bool CustomEqualizerEnabled { get => _customEqualizerEnabled; set => this.RaiseAndSetIfChanged(ref _customEqualizerEnabled, value); }
    private int[]? _customEqualizerBands;
    public int[]? CustomEqualizerBands { get => _customEqualizerBands; set => this.RaiseAndSetIfChanged(ref _customEqualizerBands, value); }
    private int _customEqualizerActiveSlot;
    public int CustomEqualizerActiveSlot { get => _customEqualizerActiveSlot; set => this.RaiseAndSetIfChanged(ref _customEqualizerActiveSlot, value); }
    private int[][]? _customEqualizerSlots;
    public int[][]? CustomEqualizerSlots { get => _customEqualizerSlots; set => this.RaiseAndSetIfChanged(ref _customEqualizerSlots, value); }
}

public class MicStudioSettings : ReactiveObject
{
    private bool _simpleMode = true;
    public bool SimpleMode { get => _simpleMode; set => this.RaiseAndSetIfChanged(ref _simpleMode, value); }
    private bool _autoStartOnConnect;
    public bool AutoStartOnConnect { get => _autoStartOnConnect; set => this.RaiseAndSetIfChanged(ref _autoStartOnConnect, value); }
    private string? _captureDeviceId;
    public string? CaptureDeviceId { get => _captureDeviceId; set => this.RaiseAndSetIfChanged(ref _captureDeviceId, value); }
    private string? _renderDeviceId;
    public string? RenderDeviceId { get => _renderDeviceId; set => this.RaiseAndSetIfChanged(ref _renderDeviceId, value); }
    private string? _monitorDeviceId;
    public string? MonitorDeviceId { get => _monitorDeviceId; set => this.RaiseAndSetIfChanged(ref _monitorDeviceId, value); }
    private bool _monitorEnabled;
    public bool MonitorEnabled { get => _monitorEnabled; set => this.RaiseAndSetIfChanged(ref _monitorEnabled, value); }
    private bool _bypass;
    public bool Bypass { get => _bypass; set => this.RaiseAndSetIfChanged(ref _bypass, value); }
    private double _suppressionStrengthPercent = 50.0;
    public double SuppressionStrengthPercent { get => _suppressionStrengthPercent; set => this.RaiseAndSetIfChanged(ref _suppressionStrengthPercent, value); }
    private bool _monitorResidual;
    public bool MonitorResidual { get => _monitorResidual; set => this.RaiseAndSetIfChanged(ref _monitorResidual, value); }
    private bool _hpfEnabled = true;
    public bool HpfEnabled { get => _hpfEnabled; set => this.RaiseAndSetIfChanged(ref _hpfEnabled, value); }
    private int _engineTier;
    public int EngineTier { get => _engineTier; set => this.RaiseAndSetIfChanged(ref _engineTier, value); }
    private string _gtcrnModelPath = string.Empty;
    public string GtcrnModelPath { get => _gtcrnModelPath; set => this.RaiseAndSetIfChanged(ref _gtcrnModelPath, value); }
    private string _dfn3ModelPath = string.Empty;
    public string Dfn3ModelPath { get => _dfn3ModelPath; set => this.RaiseAndSetIfChanged(ref _dfn3ModelPath, value); }
    private bool _gateEnabled;
    public bool GateEnabled { get => _gateEnabled; set => this.RaiseAndSetIfChanged(ref _gateEnabled, value); }
    private double _gateOpenThresholdDb = -42.0;
    public double GateOpenThresholdDb { get => _gateOpenThresholdDb; set => this.RaiseAndSetIfChanged(ref _gateOpenThresholdDb, value); }
    private double _gateCloseThresholdDb = -48.0;
    public double GateCloseThresholdDb { get => _gateCloseThresholdDb; set => this.RaiseAndSetIfChanged(ref _gateCloseThresholdDb, value); }
    private double _gateHoldMs = 80.0;
    public double GateHoldMs { get => _gateHoldMs; set => this.RaiseAndSetIfChanged(ref _gateHoldMs, value); }
    private double _gateReleaseMs = 120.0;
    public double GateReleaseMs { get => _gateReleaseMs; set => this.RaiseAndSetIfChanged(ref _gateReleaseMs, value); }
    private double _gateFloorDb = -40.0;
    public double GateFloorDb { get => _gateFloorDb; set => this.RaiseAndSetIfChanged(ref _gateFloorDb, value); }
    private bool _eqEnabled;
    public bool EqEnabled { get => _eqEnabled; set => this.RaiseAndSetIfChanged(ref _eqEnabled, value); }
    private bool _vocalCompressorEnabled;
    public bool VocalCompressorEnabled { get => _vocalCompressorEnabled; set => this.RaiseAndSetIfChanged(ref _vocalCompressorEnabled, value); }
    private double _eqBand0Db;
    public double EqBand0Db { get => _eqBand0Db; set => this.RaiseAndSetIfChanged(ref _eqBand0Db, value); }
    private double _eqBand1Db;
    public double EqBand1Db { get => _eqBand1Db; set => this.RaiseAndSetIfChanged(ref _eqBand1Db, value); }
    private double _eqBand2Db;
    public double EqBand2Db { get => _eqBand2Db; set => this.RaiseAndSetIfChanged(ref _eqBand2Db, value); }
    private double _eqBand3Db;
    public double EqBand3Db { get => _eqBand3Db; set => this.RaiseAndSetIfChanged(ref _eqBand3Db, value); }
    private double _eqBand4Db;
    public double EqBand4Db { get => _eqBand4Db; set => this.RaiseAndSetIfChanged(ref _eqBand4Db, value); }
    private double _makeupGainDb;
    public double MakeupGainDb { get => _makeupGainDb; set => this.RaiseAndSetIfChanged(ref _makeupGainDb, value); }
    private bool _autoProfilesEnabled = true;
    public bool AutoProfilesEnabled { get => _autoProfilesEnabled; set => this.RaiseAndSetIfChanged(ref _autoProfilesEnabled, value); }

    /* Android Mic Studio & A2DP Restorer (AOT-safe primitives) */
    private int _androidRoutingMode = 1; // 0=Tier0Local, 1=Tier1NonCallHybrid, 2=Tier1RawLe, 3=Tier1Voip
    public int AndroidRoutingMode { get => _androidRoutingMode; set => this.RaiseAndSetIfChanged(ref _androidRoutingMode, value); }
    private bool _androidForceClassicSco;
    public bool AndroidForceClassicSco { get => _androidForceClassicSco; set => this.RaiseAndSetIfChanged(ref _androidForceClassicSco, value); }
    private int _androidGracePeriodSec = 12;
    public int AndroidGracePeriodSec { get => _androidGracePeriodSec; set => this.RaiseAndSetIfChanged(ref _androidGracePeriodSec, value); }
    private bool _androidExperimentalRawLeAudio;
    public bool AndroidExperimentalRawLeAudio { get => _androidExperimentalRawLeAudio; set => this.RaiseAndSetIfChanged(ref _androidExperimentalRawLeAudio, value); }
    private bool _androidExperimentalVoipMode;
    public bool AndroidExperimentalVoipMode { get => _androidExperimentalVoipMode; set => this.RaiseAndSetIfChanged(ref _androidExperimentalVoipMode, value); }
    private int _androidA2dpPreferredCodec = -1;
    public int AndroidA2dpPreferredCodec { get => _androidA2dpPreferredCodec; set => this.RaiseAndSetIfChanged(ref _androidA2dpPreferredCodec, value); }
    private int _androidA2dpPreferredSampleRate;
    public int AndroidA2dpPreferredSampleRate { get => _androidA2dpPreferredSampleRate; set => this.RaiseAndSetIfChanged(ref _androidA2dpPreferredSampleRate, value); }
    private int _androidA2dpPreferredBitsPerSample;
    public int AndroidA2dpPreferredBitsPerSample { get => _androidA2dpPreferredBitsPerSample; set => this.RaiseAndSetIfChanged(ref _androidA2dpPreferredBitsPerSample, value); }
    private bool _androidAbsoluteVolumeEnabled = true;
    public bool AndroidAbsoluteVolumeEnabled { get => _androidAbsoluteVolumeEnabled; set => this.RaiseAndSetIfChanged(ref _androidAbsoluteVolumeEnabled, value); }
}

public class AppProfileRule : ReactiveObject
{
    private string _id = System.Guid.NewGuid().ToString("N");
    public string Id { get => _id; set => this.RaiseAndSetIfChanged(ref _id, value); }
    private string _name = string.Empty;
    public string Name { get => _name; set => this.RaiseAndSetIfChanged(ref _name, value); }
    private string _processName = string.Empty;
    public string ProcessName { get => _processName; set => this.RaiseAndSetIfChanged(ref _processName, value); }
    private bool _enabled = true;
    public bool Enabled { get => _enabled; set => this.RaiseAndSetIfChanged(ref _enabled, value); }
    private bool _matchMicSessionOnly;
    public bool MatchMicSessionOnly { get => _matchMicSessionOnly; set => this.RaiseAndSetIfChanged(ref _matchMicSessionOnly, value); }
    private bool _applyNoiseControl = true;
    public bool ApplyNoiseControl { get => _applyNoiseControl; set => this.RaiseAndSetIfChanged(ref _applyNoiseControl, value); }
    private NoiseControlModes _noiseControlMode = NoiseControlModes.NoiseReduction;
    public NoiseControlModes NoiseControlMode { get => _noiseControlMode; set => this.RaiseAndSetIfChanged(ref _noiseControlMode, value); }
    private bool _applyEqualizer;
    public bool ApplyEqualizer { get => _applyEqualizer; set => this.RaiseAndSetIfChanged(ref _applyEqualizer, value); }
    private int _equalizerPreset = 2;
    public int EqualizerPreset { get => _equalizerPreset; set => this.RaiseAndSetIfChanged(ref _equalizerPreset, value); }
    private bool _applyMicStudio = true;
    public bool ApplyMicStudio { get => _applyMicStudio; set => this.RaiseAndSetIfChanged(ref _applyMicStudio, value); }
    private bool _micStudioEnabled = true;
    public bool MicStudioEnabled { get => _micStudioEnabled; set => this.RaiseAndSetIfChanged(ref _micStudioEnabled, value); }
    private double _micStudioStrengthPercent = 65.0;
    public double MicStudioStrengthPercent { get => _micStudioStrengthPercent; set => this.RaiseAndSetIfChanged(ref _micStudioStrengthPercent, value); }
    private int _micStudioTier;
    public int MicStudioTier { get => _micStudioTier; set => this.RaiseAndSetIfChanged(ref _micStudioTier, value); }
    private bool _micStudioGateEnabled;
    public bool MicStudioGateEnabled { get => _micStudioGateEnabled; set => this.RaiseAndSetIfChanged(ref _micStudioGateEnabled, value); }
    private bool _micStudioEqEnabled;
    public bool MicStudioEqEnabled { get => _micStudioEqEnabled; set => this.RaiseAndSetIfChanged(ref _micStudioEqEnabled, value); }
}
    
/*
 * Properties annotated with [ReadOnly] should not be re-assigned after initialization.
 * They cannot be marked as init-only because the JSON source generator doesn't support it.
 */
public class SettingsData : ReactiveObject
{
    /* Appearance */
    private Themes _theme = Settings.DefaultTheme;
    public Themes Theme { get => _theme; set => this.RaiseAndSetIfChanged(ref _theme, value); }
    private uint _accentColor = Avalonia.Media.Colors.Orange.ToUInt32();
    public uint AccentColor { get => _accentColor; set => this.RaiseAndSetIfChanged(ref _accentColor, value); }
    private int _blurStrength = 144;
    public int BlurStrength { get => _blurStrength; set => this.RaiseAndSetIfChanged(ref _blurStrength, value); }
    private Locales _locale = Locales.en;
    public Locales Locale { get => _locale; set => this.RaiseAndSetIfChanged(ref _locale, value); }
    private TemperatureUnits _temperatureUnit = TemperatureUnits.Celsius;
    public TemperatureUnits TemperatureUnit { get => _temperatureUnit; set => this.RaiseAndSetIfChanged(ref _temperatureUnit, value); }
    private bool _realisticEarbudImages = true;
    public bool RealisticEarbudImages { get => _realisticEarbudImages; set => this.RaiseAndSetIfChanged(ref _realisticEarbudImages, value); }
    private bool _showSidebar = Settings.DefaultShowSidebar;
    public bool ShowSidebar { get => _showSidebar; set => this.RaiseAndSetIfChanged(ref _showSidebar, value); }
    private DeviceIds? _colorOverride;
    public DeviceIds? ColorOverride { get => _colorOverride; set => this.RaiseAndSetIfChanged(ref _colorOverride, value); }
    
    /* Connections */
    private bool _useBluetoothWinRt = true;
    public bool UseBluetoothWinRt { get => _useBluetoothWinRt; set => this.RaiseAndSetIfChanged(ref _useBluetoothWinRt, value); }
    [ReadOnly(true)] public ObservableCollection<Device> Devices { set; get; } = [];
    private string? _lastDeviceMac;
    public string? LastDeviceMac { get => _lastDeviceMac; set => this.RaiseAndSetIfChanged(ref _lastDeviceMac, value); }
    private bool _autoEnableMultipoint;
    public bool AutoEnableMultipoint { get => _autoEnableMultipoint; set => this.RaiseAndSetIfChanged(ref _autoEnableMultipoint, value); }
    private bool _reapplyCustomEqOnNoiseControlChange;
    public bool ReapplyCustomEqOnNoiseControlChange { get => _reapplyCustomEqOnNoiseControlChange; set => this.RaiseAndSetIfChanged(ref _reapplyCustomEqOnNoiseControlChange, value); }

    
    /* Touch actions */
    [ReadOnly(true)] public TouchAction CustomActionLeft { set; get; } = new();
    [ReadOnly(true)] public TouchAction CustomActionRight { set; get; } = new();

    /* Tray icon */
    private bool _minimizeToTray = true;
    public bool MinimizeToTray { get => _minimizeToTray; set => this.RaiseAndSetIfChanged(ref _minimizeToTray, value); }
    private DynamicTrayIconModes _dynamicTrayIconMode;
    public DynamicTrayIconModes DynamicTrayIconMode { get => _dynamicTrayIconMode; set => this.RaiseAndSetIfChanged(ref _dynamicTrayIconMode, value); }
    /* Only used by the Flatpak build, which cannot read the autostart state back from the system */
    private bool _flatpakAutoStartEnabled;
    public bool FlatpakAutoStartEnabled { get => _flatpakAutoStartEnabled; set => this.RaiseAndSetIfChanged(ref _flatpakAutoStartEnabled, value); }

    /* Connection popup */
    private bool _popupEnabled;
    public bool PopupEnabled { get => _popupEnabled; set => this.RaiseAndSetIfChanged(ref _popupEnabled, value); }
    private bool _popupCompact;
    public bool PopupCompact { get => _popupCompact; set => this.RaiseAndSetIfChanged(ref _popupCompact, value); }
    private PopupPlacement _popupPlacement = PopupPlacement.BottomRight;
    public PopupPlacement PopupPlacement { get => _popupPlacement; set => this.RaiseAndSetIfChanged(ref _popupPlacement, value); }
    
    /* Hotkey actions */
    [ReadOnly(true)] public ObservableCollection<Hotkey> Hotkeys { set; get; } = [];
    
    /* Crowdsourcing */
    private bool _experimentsDisabled;
    public bool ExperimentsDisabled { get => _experimentsDisabled; set => this.RaiseAndSetIfChanged(ref _experimentsDisabled, value); }
    [ReadOnly(true)] public ObservableCollection<long> ExperimentsFinishedIds { set; get; } = [];
    private bool _disableCrashReporting;
    public bool DisableCrashReporting { get => _disableCrashReporting; set => this.RaiseAndSetIfChanged(ref _disableCrashReporting, value); }
    
    /* Developer */
    private bool _openDevToolsOnStartup;
    public bool OpenDevToolsOnStartup { get => _openDevToolsOnStartup; set => this.RaiseAndSetIfChanged(ref _openDevToolsOnStartup, value); }
    
    /* Battery stats & smart health alerts */
    private bool _collectBatteryHistory = true;
    public bool CollectBatteryHistory { get => _collectBatteryHistory; set => this.RaiseAndSetIfChanged(ref _collectBatteryHistory, value); }
    private bool _batteryHealthAlertsEnabled = true;
    public bool BatteryHealthAlertsEnabled { get => _batteryHealthAlertsEnabled; set => this.RaiseAndSetIfChanged(ref _batteryHealthAlertsEnabled, value); }
    private int _lowBatteryAlertThreshold = 20;
    public int LowBatteryAlertThreshold { get => _lowBatteryAlertThreshold; set => this.RaiseAndSetIfChanged(ref _lowBatteryAlertThreshold, value); }
    private bool _caseFullAlertEnabled;
    public bool CaseFullAlertEnabled { get => _caseFullAlertEnabled; set => this.RaiseAndSetIfChanged(ref _caseFullAlertEnabled, value); }

    /* Mic Studio & Per-App Auto-Profiles */
    [ReadOnly(true)] public MicStudioSettings MicStudio { set; get; } = new();
    [ReadOnly(true)] public ObservableCollection<AppProfileRule> AppProfileRules { set; get; } = [];

    /* Other */
    private bool _firmwareWarningAccepted;
    public bool FirmwareWarningAccepted { get => _firmwareWarningAccepted; set => this.RaiseAndSetIfChanged(ref _firmwareWarningAccepted, value); }
    private Event _bixbyRemapEvent;
    public Event BixbyRemapEvent { get => _bixbyRemapEvent; set => this.RaiseAndSetIfChanged(ref _bixbyRemapEvent, value); }
    private bool _resumePlaybackOnSensor;
    public bool ResumePlaybackOnSensor { get => _resumePlaybackOnSensor; set => this.RaiseAndSetIfChanged(ref _resumePlaybackOnSensor, value); }
    private bool _pausePlaybackOnSensor;
    public bool PausePlaybackOnSensor { get => _pausePlaybackOnSensor; set => this.RaiseAndSetIfChanged(ref _pausePlaybackOnSensor, value); }
    private bool _isUsageReportHintHidden;
    public bool IsUsageReportHintHidden { get => _isUsageReportHintHidden; set => this.RaiseAndSetIfChanged(ref _isUsageReportHintHidden, value); }
    private bool _isBatteryHistoryHintHidden;
    public bool IsBatteryHistoryHintHidden { get => _isBatteryHistoryHintHidden; set => this.RaiseAndSetIfChanged(ref _isBatteryHistoryHintHidden, value); }
}
