using System.Collections.ObjectModel;
using FluentAssertions;
using GalaxyBudsClient.Interface.ViewModels.Pages;
using GalaxyBudsClient.MicStudio;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;

namespace GalaxyBudsClient.Tests.MicStudio;

[TestFixture]
public class MicStudioPhase3Tests
{
    private sealed class FakeAudioHost : IMicStudioAudioHost
    {
        public bool IsSupported { get; set; } = true;
        public MicStudioEndpointScan ScanResult { get; set; } = MicStudioEndpointScan.Empty;
        public MicStudioEngineStatus NextStatus { get; set; }
        public MicStudioTelemetrySnapshot NextTelemetry { get; set; } = new(
            32_000, 48_000, 560, MicStudioEngineTier.Rnnoise, false, -18.0f, -24.0f, 19.5f, 0.8f,
            new float[32], new float[32]);
        public MicStudioDspConfig? LastConfig { get; private set; }
        public bool Started { get; private set; }

        public MicStudioEndpointScan EnumerateEndpoints() => ScanResult;
        public bool Start(string? captureDeviceId, string? renderDeviceId, string? monitorDeviceId)
        {
            Started = true;
            return true;
        }
        public void Stop() => Started = false;
        public void UpdateParams(MicStudioDspConfig config) => LastConfig = config;
        public bool LoadGtcrnModel(string modelPath, out bool fellBackToRnnoise)
        {
            fellBackToRnnoise = !modelPath.EndsWith("valid.onnx", StringComparison.OrdinalIgnoreCase);
            return !fellBackToRnnoise;
        }
        public bool TryGetTelemetry(out MicStudioTelemetrySnapshot telemetry)
        {
            telemetry = NextTelemetry;
            return true;
        }
        public bool TryGetStatus(out MicStudioEngineStatus status)
        {
            status = NextStatus;
            return true;
        }
        public void Dispose() { }
    }

    private sealed class FakeProfileWatcher : IAppProfileWatcher
    {
        public bool IsSupported => true;
        public event EventHandler<AppProfileActivityEvent>? ActivityChanged;
        public void Start() { }
        public void Stop() { }
        public void Emit(AppProfileActivityEvent ev) => ActivityChanged?.Invoke(this, ev);
        public void Dispose() { }
    }

    private sealed class FakeActionTarget : IAppProfileActionTarget
    {
        public ProfileBaselineSnapshot Baseline { get; set; } = new(
            NoiseControlModes.AmbientSound, true, true, 1, false, 40.0, 0, false, false);

        public List<NoiseControlModes> NoiseControlsApplied { get; } = [];
        public List<(bool Enabled, int Preset)> EqualizersApplied { get; } = [];
        public List<(bool Enabled, double Strength, int Tier)> MicStudioApplied { get; } = [];

        public ProfileBaselineSnapshot CaptureBaseline() => Baseline;

        public Task ApplyNoiseControlAsync(NoiseControlModes mode)
        {
            NoiseControlsApplied.Add(mode);
            return Task.CompletedTask;
        }

        public Task ApplyEqualizerPresetAsync(bool enabled, int preset)
        {
            EqualizersApplied.Add((enabled, preset));
            return Task.CompletedTask;
        }

        public void ApplyMicStudioPreset(bool enabled, double strengthPercent, int tier, bool gateEnabled, bool eqEnabled)
        {
            MicStudioApplied.Add((enabled, strengthPercent, tier));
        }
    }

    [Test]
    public void SliderAttenuationDbMapping_MatchesPlanFormula()
    {
        MicStudioPageViewModel.ComputeAttenuationLimitDb(0.0).Should().BeApproximately(0.0, 1e-4);
        MicStudioPageViewModel.ComputeAttenuationLimitDb(50.0).Should().BeApproximately(21.2132, 1e-3);
        MicStudioPageViewModel.ComputeAttenuationLimitDb(100.0).Should().BeApproximately(60.0, 1e-4);

        MicStudioPageViewModel.FormatSuppressionReadout(50.0).Should().Be("50% — 21.2 dB limit");
        MicStudioPageViewModel.FormatSuppressionReadout(100.0).Should().Be("100% — 60.0 dB limit");
    }

    [Test]
    public void EndpointDetection_AutoSelectsGalaxyBuds_VirtualCable_AndFlagsHijackAndSysFx()
    {
        var host = new FakeAudioHost
        {
            ScanResult = new MicStudioEndpointScan(
                CaptureEndpoints:
                [
                    new MicStudioAudioEndpoint("cap-realtek", "Microphone (Realtek)", AudioEndpointDirection.Capture, true, 48_000, 2, false, false, false),
                    new MicStudioAudioEndpoint("cap-buds4", "Headset (Galaxy Buds4 Pro LE Audio)", AudioEndpointDirection.Capture, false, 32_000, 1, true, false, SysFxEnabled: true)
                ],
                RenderEndpoints:
                [
                    new MicStudioAudioEndpoint("ren-speakers", "Speakers (Realtek)", AudioEndpointDirection.Render, false, 48_000, 2, false, false, false),
                    new MicStudioAudioEndpoint("ren-vbcable", "CABLE Input (VB-Audio Virtual Cable)", AudioEndpointDirection.Render, true, 48_000, 2, false, true, false)
                ],
                DefaultRenderIsVirtualCable: true)
        };

        using var watcher = new FakeProfileWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, new MicStudioSettings(), []);

        vm.SelectedCaptureEndpoint!.Id.Should().Be("cap-buds4");
        vm.SelectedRenderEndpoint!.Id.Should().Be("ren-vbcable");
        vm.HasVirtualCableDetected.Should().BeTrue();
        vm.IsDefaultRenderHijackedByVirtualCable.Should().BeTrue();
        vm.IsSysFxDoubleDenoiseWarningActive.Should().BeTrue();
        vm.MonitorEndpoints.Should().NotContain(e => e.Id == "ren-vbcable",
            "Local Monitor must exclude VB-Cable / selected Virtual Mic render sink to prevent loopback");
    }

    [Test]
    public void EndpointDetection_PrefersStereoCableInputOverCableIn16Ch()
    {
        var host = new FakeAudioHost
        {
            ScanResult = new MicStudioEndpointScan(
                CaptureEndpoints:
                [
                    new MicStudioAudioEndpoint("cap-buds4", "Headset (Isaac's Buds4 Pro)", AudioEndpointDirection.Capture, true, 16_000, 1, true, false, false)
                ],
                RenderEndpoints:
                [
                    new MicStudioAudioEndpoint("ren-16ch", "CABLE In 16ch (VB-Audio Virtual Cable)", AudioEndpointDirection.Render, false, 48_000, 16, false, true, false),
                    new MicStudioAudioEndpoint("ren-2ch", "CABLE Input (VB-Audio Virtual Cable)", AudioEndpointDirection.Render, false, 48_000, 2, false, true, false),
                    new MicStudioAudioEndpoint("ren-buds", "Headphones (Isaac's Buds4 Pro)", AudioEndpointDirection.Render, true, 48_000, 2, true, false, false)
                ],
                DefaultRenderIsVirtualCable: false)
        };

        using var watcher = new FakeProfileWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, new MicStudioSettings(), []);

        vm.SelectedRenderEndpoint!.Id.Should().Be("ren-2ch");
        vm.MonitorEndpoints.Select(e => e.Id).Should().Equal("ren-buds");
    }

    [Test]
    public void LocalMonitorDropdown_ExcludesCurrentlySelectedRenderEndpointEvenIfNotTaggedVirtualCable()
    {
        var host = new FakeAudioHost
        {
            ScanResult = new MicStudioEndpointScan(
                CaptureEndpoints:
                [
                    new MicStudioAudioEndpoint("cap-buds4", "Galaxy Buds4 Pro", AudioEndpointDirection.Capture, true, 32_000, 1, true, false, false)
                ],
                RenderEndpoints:
                [
                    new MicStudioAudioEndpoint("ren-custom-sink", "Custom Audio Sink", AudioEndpointDirection.Render, false, 48_000, 2, false, false, false),
                    new MicStudioAudioEndpoint("ren-headphones", "Headphones (DAC)", AudioEndpointDirection.Render, true, 48_000, 2, false, false, false)
                ],
                DefaultRenderIsVirtualCable: false)
        };

        using var watcher = new FakeProfileWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, new MicStudioSettings(), []);

        // User picks "ren-custom-sink" as the Virtual Mic Output sink:
        vm.SelectedRenderEndpoint = vm.RenderEndpoints.Single(e => e.Id == "ren-custom-sink");

        vm.MonitorEndpoints.Select(e => e.Id).Should().Equal("ren-headphones");
        vm.SelectedMonitorEndpoint!.Id.Should().Be("ren-headphones");
    }

    [Test]
    public void DoubleDenoiseAndBtProfileHud_UpdatesFromNativeStatus()
    {
        var host = new FakeAudioHost
        {
            NextStatus = new MicStudioEngineStatus(
                EngineState: MicStudioEngineState.Running,
                ActiveSampleRateHz: 32_000,
                BtProfileKind: BluetoothMicProfileKind.LeAudio32k,
                SysFxWarningActive: true,
                HotSwapCount: 3,
                UnderrunCount: 1,
                CaptureActive: true,
                RenderActive: true,
                MonitorActive: false,
                ActiveTier: MicStudioEngineTier.Rnnoise,
                FallbackToRnnoise: true,
                DefaultRenderIsVirtualCable: false)
        };

        using var watcher = new FakeProfileWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, new MicStudioSettings(), []);
        vm.SelectedTierOption = vm.TierOptions[1]; // Request GTCRN

        vm.PollTelemetryAndStatus();

        vm.BtProfileHudLabel.Should().Contain("32 kHz LE Audio");
        vm.HotSwapCount.Should().Be(3u);
        vm.UnderrunCount.Should().Be(1u);
        vm.IsSysFxDoubleDenoiseWarningActive.Should().BeTrue();
        vm.IsFallbackToRnnoiseBannerVisible.Should().BeTrue();
        vm.NoiseReductionDb.Should().BeApproximately(19.5f, 0.01f);
        vm.LatencyMs.Should().BeApproximately(11.67f, 0.1f);
    }

    [Test]
    public async Task AppProfileCoordinator_PrioritizesMicSessions_RespectsEqSafety_AndRestoresBaseline()
    {
        using var watcher = new FakeProfileWatcher();
        var target = new FakeActionTarget();
        var rules = new List<AppProfileRule>
        {
            new()
            {
                Id = "r-game",
                Name = "Game",
                ProcessName = "Cyberpunk2077.exe",
                Enabled = true,
                MatchMicSessionOnly = false,
                ApplyNoiseControl = true,
                NoiseControlMode = NoiseControlModes.Off,
                ApplyEqualizer = false,
                ApplyMicStudio = true,
                MicStudioEnabled = false,
                MicStudioStrengthPercent = 20.0
            },
            new()
            {
                Id = "r-discord",
                Name = "Discord Call",
                ProcessName = "Discord.exe",
                Enabled = true,
                MatchMicSessionOnly = true,
                ApplyNoiseControl = true,
                NoiseControlMode = NoiseControlModes.NoiseReduction,
                ApplyEqualizer = false, // Issue #720: must NOT send EQ when false
                ApplyMicStudio = true,
                MicStudioEnabled = true,
                MicStudioStrengthPercent = 75.0
            }
        };

        using var coord = new AppProfileCoordinator(
            watcher, () => rules, () => true, target, debounceDuration: TimeSpan.FromMilliseconds(40));

        // Background Discord mic session overrides foreground game window.
        await coord.EvaluateAndApplyAsync(new AppProfileActivityEvent
        {
            ForegroundProcessName = "Cyberpunk2077.exe",
            ActiveCaptureProcesses = ["Discord.exe"]
        });

        coord.ActiveRuleId.Should().Be("r-discord");
        target.NoiseControlsApplied.Should().Equal(NoiseControlModes.NoiseReduction);
        target.EqualizersApplied.Should().BeEmpty("Issue #720 rule: EQ must remain untouched unless ApplyEqualizer is opted in");
        target.MicStudioApplied.Should().ContainSingle(x => x.Enabled && Math.Abs(x.Strength - 75.0) < 0.01);

        // When Discord mic closes and no rule matches, baseline must restore automatically.
        await coord.EvaluateAndApplyAsync(new AppProfileActivityEvent
        {
            ForegroundProcessName = "explorer.exe",
            ActiveCaptureProcesses = []
        });

        coord.ActiveRuleId.Should().BeNull();
        target.NoiseControlsApplied.Should().Equal(NoiseControlModes.NoiseReduction, NoiseControlModes.AmbientSound);
        target.MicStudioApplied.Last().Should().Be((false, 40.0, 0));
    }

    [Test]
    public async Task AppProfileCoordinator_DebouncesRapidAltTabThrashing()
    {
        using var watcher = new FakeProfileWatcher();
        var target = new FakeActionTarget();
        var rules = new List<AppProfileRule>
        {
            new()
            {
                Id = "r-app1",
                Name = "App1",
                ProcessName = "app1.exe",
                Enabled = true,
                ApplyNoiseControl = true,
                NoiseControlMode = NoiseControlModes.NoiseReduction,
                ApplyMicStudio = false
            },
            new()
            {
                Id = "r-app2",
                Name = "App2",
                ProcessName = "app2.exe",
                Enabled = true,
                ApplyNoiseControl = true,
                NoiseControlMode = NoiseControlModes.AmbientSound,
                ApplyMicStudio = false
            }
        };

        using var coord = new AppProfileCoordinator(
            watcher, () => rules, () => true, target, debounceDuration: TimeSpan.FromMilliseconds(80));

        // Rapidly alt-tab app1 -> app2 -> app1 within 20 ms: only final app1 should fire once!
        watcher.Emit(new AppProfileActivityEvent { ForegroundProcessName = "app1.exe" });
        await Task.Delay(10);
        watcher.Emit(new AppProfileActivityEvent { ForegroundProcessName = "app2.exe" });
        await Task.Delay(10);
        watcher.Emit(new AppProfileActivityEvent { ForegroundProcessName = "app1.exe" });

        await Task.Delay(180);

        coord.ActiveRuleId.Should().Be("r-app1");
        target.NoiseControlsApplied.Should().Equal(NoiseControlModes.NoiseReduction);
    }

    [Test]
    public void MicStudioPageViewModel_StudioVoicePresetEnablesEqAndAppliesBroadcastCurve()
    {
        var host = new FakeAudioHost();
        using var watcher = new FakeProfileWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, new MicStudioSettings(), []);

        vm.EqEnabled = false;
        vm.VocalCompressorEnabled = false;
        vm.ApplyStudioVoicePreset();

        vm.VocalCompressorEnabled.Should().BeTrue();
        vm.EqEnabled.Should().BeTrue();
        vm.EqBand0Db.Should().Be(-2.0);
        vm.EqBand1Db.Should().Be(-3.0);
        vm.EqBand2Db.Should().Be(0.0);
        vm.EqBand3Db.Should().Be(3.0);
        vm.EqBand4Db.Should().Be(2.0);
        vm.MakeupGainDb.Should().Be(2.0);
        host.LastConfig.Should().NotBeNull();
        host.LastConfig!.VocalCompressorEnabled.Should().BeTrue();

        vm.ResetMicEq();
        vm.EqBand0Db.Should().Be(0.0);
        vm.EqBand1Db.Should().Be(0.0);
        vm.EqBand2Db.Should().Be(0.0);
        vm.EqBand3Db.Should().Be(0.0);
        vm.EqBand4Db.Should().Be(0.0);
    }

    [Test]
    public void MicStudioPageViewModel_RecommendedOneClickSetup_ConfiguresOptimalLowStaticStackAndAutoStarts()
    {
        var host = new FakeAudioHost();
        using var watcher = new FakeProfileWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, new MicStudioSettings(), []);

        vm.ApplyRecommendedOneClickSetup();

        vm.Bypass.Should().BeFalse();
        vm.MonitorResidual.Should().BeFalse();
        vm.HpfEnabled.Should().BeTrue();
        vm.SuppressionStrengthPercent.Should().Be(65.0);
        vm.SelectedTierOption!.Index.Should().Be(1); // Bundled MIT GTCRN
        vm.GateEnabled.Should().BeTrue();
        vm.GateOpenThresholdDb.Should().Be(-40.0);
        vm.GateCloseThresholdDb.Should().Be(-46.0);
        vm.VocalCompressorEnabled.Should().BeTrue();
        vm.EqEnabled.Should().BeTrue();
        vm.EqBand3Db.Should().Be(3.0);
        vm.EqBand4Db.Should().Be(2.0);
        vm.MakeupGainDb.Should().Be(2.0);
        vm.IsEngineRunning.Should().BeTrue("1-Click Recommended Setup should auto-arm Mic Studio when host is ready");
        vm.IsRecommendedSetupBannerVisible.Should().BeTrue();
        host.Started.Should().BeTrue();
    }

    [Test]
    public void MicStudioPageViewModel_SelectingGtcrnTier_PropagatesTierAndResolvesBundledWeights()
    {
        var host = new FakeAudioHost();
        using var watcher = new FakeProfileWatcher();
        using var vm = new MicStudioPageViewModel(host, watcher, new MicStudioSettings(), []);

        vm.SelectedTierOption = vm.TierOptions[1];

        vm.IsGtcrnSelected.Should().BeTrue();
        host.LastConfig.Should().NotBeNull();
        host.LastConfig!.Tier.Should().Be(MicStudioEngineTier.Gtcrn);
        MicStudioPageViewModel.ResolveBundledGtcrnModelPath().Should().NotBeNullOrWhiteSpace(
            "Bundled MIT gtcrn_simple.onnx should be copied to build output next to the app");
    }
}
