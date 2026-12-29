using System;
using System.Collections.ObjectModel;
using System.Linq;
using System.Text.Json;
using System.Threading.Tasks;
using FluentAssertions;
using GalaxyBudsClient.Interface.ViewModels.Pages;
using GalaxyBudsClient.Model;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;
using GalaxyBudsClient.Utils;

namespace GalaxyBudsClient.Tests.MicStudio;

[TestFixture]
public class EverydayExperienceTests
{
    private sealed class DummyHost : IMicStudioAudioHost
    {
        public bool IsSupported => true;
        public bool StopCalled { get; private set; }
        public MicStudioDspConfig? LastConfig { get; private set; }
        public MicStudioEndpointScan EnumerateEndpoints() => MicStudioEndpointScan.Empty;
        public bool Start(string? captureDeviceId, string? renderDeviceId, string? monitorDeviceId) => true;
        public void Stop() => StopCalled = true;
        public void UpdateParams(MicStudioDspConfig config) => LastConfig = config;
        public bool LoadGtcrnModel(string modelPath, out bool fellBackToRnnoise) { fellBackToRnnoise = false; return true; }
        public bool TryGetTelemetry(out MicStudioTelemetrySnapshot telemetry)
        {
            telemetry = new MicStudioTelemetrySnapshot(16_000, 16_000, 320, MicStudioEngineTier.Gtcrn, true, -30, -30, 20, 0.5f, new float[32], new float[32]);
            return true;
        }
        public bool TryGetStatus(out MicStudioEngineStatus status) { status = default; return false; }
        public void Dispose() { }
    }

    private sealed class DummyWatcher : IAppProfileWatcher
    {
        public bool IsSupported => true;
        public event EventHandler<AppProfileActivityEvent>? ActivityChanged { add { } remove { } }
        public void Start() { }
        public void Stop() { }
        public void Dispose() { }
    }

    [Test]
    public void Feature2_SimpleModeToggle_ControlsVisibilityAndQuickPresets()
    {
        var host = new DummyHost();
        var settings = new MicStudioSettings();
        using var watcher = new DummyWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, settings, []);

        // Default is Simple Mode for everyday friendliness
        vm.IsSimpleMode.Should().BeTrue();
        vm.IsAdvancedMode.Should().BeFalse();

        // Simple noise pills select GTCRN + exact percentage
        vm.ApplySimpleNoiseLevel(35.0);
        vm.SuppressionStrengthPercent.Should().Be(35.0);
        vm.SimpleNoiseLevelSummary.Should().Contain("Light");
        vm.SelectedTierOption!.Index.Should().Be(1);

        vm.ApplySimpleNoiseLevel(65.0);
        vm.SimpleNoiseLevelSummary.Should().Contain("Balanced");

        vm.ApplySimpleNoiseLevel(85.0);
        vm.SimpleNoiseLevelSummary.Should().Contain("Maximum");

        // Simple Studio Voice toggle flips both Vocal Compressor + Studio EQ
        vm.IsStudioVoiceSimpleEnabled = true;
        vm.VocalCompressorEnabled.Should().BeTrue();
        vm.EqEnabled.Should().BeTrue();

        vm.IsStudioVoiceSimpleEnabled = false;
        vm.VocalCompressorEnabled.Should().BeFalse();
        vm.EqEnabled.Should().BeFalse();

        // Switching to Advanced persists and exposes full controls
        vm.IsSimpleMode = false;
        vm.IsAdvancedMode.Should().BeTrue();
        settings.SimpleMode.Should().BeFalse();
    }

    [Test]
    public void Feature4_AutoEqParser_ParsesGraphicEqAndParametricEqAccurately()
    {
        // 1. Curated presets all have exact 9 hardware bands within [-10, 10]
        AutoEqParser.CuratedPresets.Should().HaveCountGreaterThanOrEqualTo(5);
        foreach (var preset in AutoEqParser.CuratedPresets)
        {
            preset.Bands9.Should().HaveCount(9);
            preset.Bands9.All(b => b is >= -10 and <= 10).Should().BeTrue();
        }

        // 2. GraphicEQ format
        const string graphicEq = "GraphicEQ: 25 4.0; 63 3.2; 125 1.8; 250 -1.4; 500 0.0; 1000 0.6; 2000 2.4; 4000 3.1; 8000 -2.6; 16000 1.2";
        AutoEqParser.TryParseTo9Bands(graphicEq, out var gBands, out var gSummary).Should().BeTrue();
        gSummary.Should().Contain("GraphicEQ");
        gBands.Should().Equal(3, 2, -1, 0, 1, 2, 3, -3, 1);

        // 3. ParametricEQ format (Peaking + Low-Shelf + High-Shelf)
        const string parametricEq = """
            Preamp: -3.5 dB
            Filter 1: ON LSC Fc 105 Hz Gain 3.0 dB Q 0.70
            Filter 2: ON PK Fc 250 Hz Gain -2.5 dB Q 1.41
            Filter 3: ON PK Fc 4000 Hz Gain 4.0 dB Q 1.50
            Filter 4: ON HSC Fc 10000 Hz Gain -2.0 dB Q 0.70
            """;
        AutoEqParser.TryParseTo9Bands(parametricEq, out var pBands, out var pSummary).Should().BeTrue();
        pSummary.Should().Contain("Parametric");
        pBands[0].Should().BeGreaterThan(0, "63 Hz should reflect the +3 dB low-shelf");
        pBands[2].Should().BeLessThan(0, "250 Hz should reflect the -2.5 dB cut");
        pBands[6].Should().BeGreaterThanOrEqualTo(3, "4 kHz should reflect the +4 dB peak");
        pBands[8].Should().BeLessThan(0, "16 kHz should reflect the -2 dB high-shelf");

        // 4. Rejects garbage input gracefully
        AutoEqParser.TryParseTo9Bands("not an autoeq file", out _, out _).Should().BeFalse();
    }

    [Test]
    public void Feature5_BatteryHealthMonitor_DetectsLowBattery_UnbalancedPins_CaseFull_WithHysteresis()
    {
        var mon = new BatteryHealthMonitor();

        // Healthy balanced battery: no alerts
        mon.Evaluate(85, 84, 70, alertsEnabled: true, lowThresholdPercent: 20, notifyCaseFull: true)
            .Should().BeEmpty();

        // Left drops to 18% and diverges by 22% from Right (40%) -> BOTH LowBatteryLeft + UnbalancedDrainOrPins
        var alerts = mon.Evaluate(18, 40, 70, alertsEnabled: true, lowThresholdPercent: 20, notifyCaseFull: true);
        alerts.Select(a => a.Kind).Should().Contain([
            BatteryHealthAlertKind.LowBatteryLeft,
            BatteryHealthAlertKind.UnbalancedDrainOrPins
        ]);

        // Repeat at 17% / 40%: hysteresis prevents spam!
        mon.Evaluate(17, 40, 70, alertsEnabled: true, lowThresholdPercent: 20, notifyCaseFull: true)
            .Should().BeEmpty();

        // Case reaches 100% after having been 70% -> CaseFullyCharged fires once
        var fullAlerts = mon.Evaluate(35, 36, 100, alertsEnabled: true, lowThresholdPercent: 20, notifyCaseFull: true);
        fullAlerts.Should().ContainSingle(a => a.Kind == BatteryHealthAlertKind.CaseFullyCharged);

        // Repeat at 100%: does not spam
        mon.Evaluate(35, 36, 100, alertsEnabled: true, lowThresholdPercent: 20, notifyCaseFull: true)
            .Should().BeEmpty();

        // After charging Left above 28% (rearm), dropping back to 19% triggers LowBatteryLeft again
        var rearmed = mon.Evaluate(19, 25, 100, alertsEnabled: true, lowThresholdPercent: 20, notifyCaseFull: true);
        rearmed.Should().ContainSingle(a => a.Kind == BatteryHealthAlertKind.LowBatteryLeft);
    }

    [Test]
    public async Task Feature6_SamsungDefaultsRestorer_UndoesAllAppOverridesCleanly()
    {
        var settings = new SettingsData();
        settings.MicStudio.SimpleMode = false;
        settings.MicStudio.VocalCompressorEnabled = true;
        settings.MicStudio.EqEnabled = true;
        settings.MicStudio.EngineTier = 1;
        settings.MicStudio.SuppressionStrengthPercent = 80.0;
        settings.AppProfileRules.Add(new AppProfileRule { Name = "Discord", ProcessName = "Discord.exe" });
        settings.ReapplyCustomEqOnNoiseControlChange = true;
        settings.AutoEnableMultipoint = true;
        settings.CustomActionLeft.Action = CustomActions.Event;
        settings.CustomActionLeft.Parameter = Event.PreWarmMicStudio.ToString();
        settings.BixbyRemapEvent = Event.AncToggle;

        var device = new Device
        {
            Model = Models.Buds4Pro,
            CustomEqualizerEnabled = true,
            CustomEqualizerBands = [3, 2, 0, -1, 0, 2, 3, 2, 1]
        };

        var host = new DummyHost();
        var hwResetCalled = false;

        var summary = await SamsungDefaultsRestorer.RestoreAsync(
            settings,
            device,
            host,
            () => { hwResetCalled = true; return Task.CompletedTask; });

        host.StopCalled.Should().BeTrue();
        hwResetCalled.Should().BeTrue();
        settings.MicStudio.SimpleMode.Should().BeTrue();
        settings.MicStudio.VocalCompressorEnabled.Should().BeFalse();
        settings.MicStudio.EqEnabled.Should().BeFalse();
        settings.MicStudio.EngineTier.Should().Be(0);
        settings.AppProfileRules.Should().BeEmpty();
        settings.ReapplyCustomEqOnNoiseControlChange.Should().BeFalse();
        settings.AutoEnableMultipoint.Should().BeFalse();
        device.CustomEqualizerEnabled.Should().BeFalse();
        device.CustomEqualizerBands.Should().BeNull();
        settings.CustomActionLeft.Parameter.Should().Be(Event.None.ToString());
        settings.BixbyRemapEvent.Should().Be(Event.None);
        summary.Should().Contain("Restored Samsung defaults");
    }

    [Test]
    public void AotSettingsSerializerContext_RoundTripsEverydayUpgradeSettings()
    {
        var original = new SettingsData
        {
            BatteryHealthAlertsEnabled = false,
            LowBatteryAlertThreshold = 25,
            CaseFullAlertEnabled = true
        };
        original.MicStudio.SimpleMode = false;

        var ctx = new SettingsSerializerContext();
        var json = JsonSerializer.Serialize(original, typeof(SettingsData), ctx);
        var restored = JsonSerializer.Deserialize(json, typeof(SettingsData), ctx) as SettingsData;

        restored.Should().NotBeNull();
        restored!.BatteryHealthAlertsEnabled.Should().BeFalse();
        restored.LowBatteryAlertThreshold.Should().Be(25);
        restored.CaseFullAlertEnabled.Should().BeTrue();
        restored.MicStudio.SimpleMode.Should().BeFalse();
    }
}
