using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json;
using System.Threading.Tasks;
using FluentAssertions;
using GalaxyBudsClient.Interface.ViewModels.Dialogs;
using GalaxyBudsClient.Interface.ViewModels.Pages;
using GalaxyBudsClient.Message;
using GalaxyBudsClient.Model;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;

namespace GalaxyBudsClient.Tests.MicStudio;

[TestFixture]
public class AndroidPhase4Tests
{
    private sealed class FakeAndroidMicStudioHost : IAndroidMicStudioHost
    {
        public bool IsSupported => true;
        public AndroidMicStudioCapabilities Capabilities { get; set; } = new(
            SdkInt: 36,
            SupportsCommDeviceApi: true,
            SupportsLeAudio: true,
            SupportsShizukuAudioPolicy: true,
            SupportsA2dpCodecRestorer: true,
            SupportsAuracastSettings: false,
            ShizukuState: AndroidShizukuState.Ready,
            OemFamily: AndroidOemFamily.Samsung,
            Manufacturer: "samsung",
            OemHint: "Samsung One UI hint");

        public AndroidMicStudioStatus NextAndroidStatus { get; set; } = new(
            RoutingState: AndroidOnDemandState.IdleMediaProtected,
            ActiveMode: AndroidMicRoutingMode.Tier1NonCallHybrid,
            CaptureActive: false,
            PolicyRegistered: true,
            PcmVerified: true,
            ClientSilenced: false,
            ActiveSampleRateHz: 16_000,
            BtProfileKind: BluetoothMicProfileKind.HfpMsbc16k,
            ActiveTier: MicStudioEngineTier.Rnnoise,
            FallbackToRnnoise: false,
            CellularHandoffActive: false,
            LocalRecordingActive: false,
            LastRecordedPath: string.Empty,
            A2dpCodecSummary: "AAC • 48 kHz • 16-bit");

        public AndroidMicRoutingMode LastConfiguredMode { get; private set; }
        public bool LastForceClassicSco { get; private set; }
        public int LastGracePeriodSec { get; private set; }
        public int PreWarmCalls { get; private set; }
        public bool RecordingActive { get; private set; }

        public AndroidMicStudioCapabilities GetCapabilities() => Capabilities;
        public bool TryGetAndroidStatus(out AndroidMicStudioStatus status)
        {
            status = NextAndroidStatus;
            return true;
        }
        public void ConfigureAndroidRouting(AndroidMicRoutingMode routingMode, bool forceClassicSco, int gracePeriodSec, bool monitorEnabled)
        {
            LastConfiguredMode = routingMode;
            LastForceClassicSco = forceClassicSco;
            LastGracePeriodSec = gracePeriodSec;
        }
        public bool DeveloperOptionsEnabled { get; set; }
        public bool WirelessDebuggingEnabled { get; set; }
        public int InstallShizukuCalls { get; private set; }
        public int OpenDevOptionsCalls { get; private set; }
        public int OpenShizukuCalls { get; private set; }
        public int RequestPermissionCalls { get; private set; }

        public bool RequestShizukuPermission()
        {
            RequestPermissionCalls++;
            return true;
        }
        public bool OpenShizukuAppOrGuide()
        {
            OpenShizukuCalls++;
            return true;
        }
        public bool OpenShizukuInstallPage()
        {
            InstallShizukuCalls++;
            return true;
        }
        public bool IsDeveloperOptionsEnabled() => DeveloperOptionsEnabled;
        public bool IsWirelessDebuggingEnabled() => WirelessDebuggingEnabled;
        public bool OpenDeveloperOrDeviceInfoSettings()
        {
            OpenDevOptionsCalls++;
            return true;
        }
        public bool OpenAuracastSettings() => true;
        public string? StartLocalRecording()
        {
            RecordingActive = true;
            return "/cache/mic_studio_recordings/buds_studio_test.wav";
        }
        public string? StopLocalRecording(bool exportM4a = true)
        {
            RecordingActive = false;
            return exportM4a
                ? "/cache/mic_studio_recordings/buds_studio_test.m4a"
                : "/cache/mic_studio_recordings/buds_studio_test.wav";
        }
        public bool PlayLastRecording() => true;
        public bool ShareLastRecording(bool preferM4a) => true;
        public bool ApplyA2dpCodecPreference(int codecType, int sampleRateMask, int bitsPerSampleMask) => true;
        public bool SetAbsoluteVolumeEnabled(bool enabled) => true;

        public MicStudioEndpointScan EnumerateEndpoints() => MicStudioEndpointScan.Empty;
        public bool Start(string? captureDeviceId, string? renderDeviceId, string? monitorDeviceId) => true;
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
                16_000, 16_000, 320, MicStudioEngineTier.Rnnoise, false, -20f, -25f, 18f, 0.7f,
                new float[32], new float[32]);
            return true;
        }
        public bool TryGetStatus(out MicStudioEngineStatus status)
        {
            status = default;
            return false;
        }
        public Task<bool> PreWarmAsync(int durationSec = 15)
        {
            PreWarmCalls++;
            return Task.FromResult(true);
        }
        public void Dispose() { }
    }

    private sealed class StubWatcher : IAppProfileWatcher
    {
        public bool IsSupported => true;
        public event EventHandler<AppProfileActivityEvent>? ActivityChanged;
        public void Start() { }
        public void Stop() { }
        public void Dispose() { }
    }

    [Test]
    public void SmR640PinchHold_0x93_MapsCleanlyToPreWarmMicStudioEvent()
    {
        // Verified SM-R640 R640XXU0AZK3 captures: Left = 01 00, Right = 00 00
        var leftMsg = new SppMessage(MsgIds.SET_TOUCHPAD_OTHER_OPTION, MsgTypes.Response, [0x01, 0x00], Models.Buds4Pro);
        var rightMsg = new SppMessage(MsgIds.SET_TOUCHPAD_OTHER_OPTION, MsgTypes.Response, [0x00, 0x00], Models.Buds4Pro);

        leftMsg.CreateDecoder()!.ToStringMap()["OptionType"].Should().Be(TouchOptions.OtherL.ToString());
        rightMsg.CreateDecoder()!.ToStringMap()["OptionType"].Should().Be(TouchOptions.OtherR.ToString());

        EventDispatcher.CheckTouchOptionEligibility(Event.PreWarmMicStudio).Should().BeTrue();
        EventDispatcher.CheckDeviceSupport(Event.PreWarmMicStudio).Should().BeTrue();

        var action = new CustomAction(Event.PreWarmMicStudio);
        action.Action.Should().Be(CustomActions.Event);
        action.Event.Should().Be(Event.PreWarmMicStudio);
        EventExtensions.TryParse(action.Parameter, out var parsed, true).Should().BeTrue();
        parsed.Should().Be(Event.PreWarmMicStudio);
    }

    [Test]
    public void AndroidTouchpad_UnlocksCustomEventActions_WhileBlockingDesktopOnlyHotkeysAndPrograms()
    {
        TouchpadPageViewModel.IsCustomTouchActionsSupported(isDesktop: false, isAndroid: true).Should().BeTrue();
        TouchpadPageViewModel.IsCustomTouchActionsSupported(isDesktop: true, isAndroid: false).Should().BeTrue();
        TouchpadPageViewModel.IsCustomTouchActionsSupported(isDesktop: false, isAndroid: false).Should().BeFalse();

        var androidModes = TouchActionEditorDialogViewModel
            .FilterActionModes(isDesktop: false, isAndroid: true, supportsHotkeysBroadcast: false)
            .ToArray();
        androidModes.Should().Equal(CustomActions.Event);

        var desktopModes = TouchActionEditorDialogViewModel
            .FilterActionModes(isDesktop: true, isAndroid: false, supportsHotkeysBroadcast: true)
            .ToArray();
        desktopModes.Should().Contain(CustomActions.Event);
        desktopModes.Should().Contain(CustomActions.RunExternalProgram);
        desktopModes.Should().Contain(CustomActions.TriggerHotkey);
    }

    [Test]
    public async Task AndroidMicStudioViewModel_CapabilityGating_Api32vs36vs37_AndLocalRecorder()
    {
        // API 32 device: Shizuku AudioPolicy MUST be disabled, forced cleanly to Tier 0 Local
        var api32Host = new FakeAndroidMicStudioHost
        {
            Capabilities = new AndroidMicStudioCapabilities(
                SdkInt: 32,
                SupportsCommDeviceApi: true,
                SupportsLeAudio: false,
                SupportsShizukuAudioPolicy: false,
                SupportsA2dpCodecRestorer: false,
                SupportsAuracastSettings: false,
                ShizukuState: AndroidShizukuState.NotInstalled,
                OemFamily: AndroidOemFamily.OtherOem,
                Manufacturer: "Xiaomi",
                OemHint: "API 32 hint")
        };

        using (var vm32 = new MicStudioPageViewModel(api32Host, new StubWatcher(), new MicStudioSettings(), []))
        {
            vm32.IsAndroidHost.Should().BeTrue();
            vm32.IsDesktopHost.Should().BeFalse();
            vm32.ShowDesktopNoVirtualCableBanner.Should().BeFalse();
            vm32.SupportsShizukuAudioPolicy.Should().BeFalse();
            vm32.SupportsA2dpCodecRestorer.Should().BeFalse();
            vm32.SupportsAuracastSettings.Should().BeFalse();
            vm32.ResolveEffectiveAndroidRoutingMode().Should().Be(AndroidMicRoutingMode.Tier0Local);

            // Tier 0 Local Voice Memo Recorder still works without Shizuku
            vm32.ToggleLocalRecording();
            vm32.IsLocalRecordingActive.Should().BeTrue();
            vm32.ToggleLocalRecording();
            vm32.IsLocalRecordingActive.Should().BeFalse();
            vm32.HasLocalRecording.Should().BeTrue();
            vm32.LastRecordedPathLabel.Should().Contain(".m4a");
        }

        // API 37 Samsung device with Shizuku Ready: full Hybrid Boost, VoIP warning, Cellular handoff, Auracast
        var api37Host = new FakeAndroidMicStudioHost
        {
            Capabilities = new AndroidMicStudioCapabilities(
                SdkInt: 37,
                SupportsCommDeviceApi: true,
                SupportsLeAudio: true,
                SupportsShizukuAudioPolicy: true,
                SupportsA2dpCodecRestorer: true,
                SupportsAuracastSettings: true,
                ShizukuState: AndroidShizukuState.Ready,
                OemFamily: AndroidOemFamily.Samsung,
                Manufacturer: "samsung",
                OemHint: "One UI hint")
        };

        using var vm37 = new MicStudioPageViewModel(api37Host, new StubWatcher(), new MicStudioSettings(), []);
        vm37.SupportsShizukuAudioPolicy.Should().BeTrue();
        vm37.IsShizukuReady.Should().BeTrue();
        vm37.SupportsA2dpCodecRestorer.Should().BeTrue();
        vm37.SupportsAuracastSettings.Should().BeTrue();
        vm37.ResolveEffectiveAndroidRoutingMode().Should().Be(AndroidMicRoutingMode.Tier1NonCallHybrid);

        await vm37.TriggerPreWarmAsync();
        api37Host.PreWarmCalls.Should().Be(1);
        vm37.AndroidOnDemandStateLabel.Should().Contain("Pre-Warming");

        // Verify VoIP silenced + Cellular handoff telemetry flags surface cleanly
        api37Host.NextAndroidStatus = api37Host.NextAndroidStatus with
        {
            RoutingState = AndroidOnDemandState.CellularHandoff,
            CellularHandoffActive = true,
            ClientSilenced = true
        };
        vm37.PollTelemetryAndStatus();
        vm37.IsAndroidCellularHandoffActive.Should().BeTrue();
        vm37.IsAndroidClientSilencedWarning.Should().BeTrue();
        vm37.AndroidOnDemandStateLabel.Should().Contain("Cellular Call Handoff");

        // Verify SPP contention banner detection
        vm37.UpdateSppContentionFromError("SPP socket busy — close Galaxy Wearable and retry.");
        vm37.IsSppContentionWarningActive.Should().BeTrue();
    }

    [Test]
    public void AotSettingsSerializerContext_RoundTripsAllPhase4AndroidMicStudioSettings()
    {
        var original = new SettingsData();
        original.MicStudio.AndroidRoutingMode = (int)AndroidMicRoutingMode.Tier1NonCallRawLe;
        original.MicStudio.AndroidForceClassicSco = true;
        original.MicStudio.AndroidGracePeriodSec = 18;
        original.MicStudio.AndroidExperimentalRawLeAudio = true;
        original.MicStudio.AndroidExperimentalVoipMode = true;
        original.MicStudio.AndroidA2dpPreferredCodec = 4; // LDAC
        original.MicStudio.AndroidA2dpPreferredSampleRate = 0x02;
        original.MicStudio.AndroidA2dpPreferredBitsPerSample = 0x02;
        original.MicStudio.VocalCompressorEnabled = true;
        original.MicStudio.AndroidAbsoluteVolumeEnabled = false;

        var ctx = new SettingsSerializerContext();
        var json = JsonSerializer.Serialize(original, typeof(SettingsData), ctx);
        var restored = JsonSerializer.Deserialize(json, typeof(SettingsData), ctx) as SettingsData;

        restored.Should().NotBeNull();
        restored!.MicStudio.VocalCompressorEnabled.Should().BeTrue();
        restored!.MicStudio.AndroidRoutingMode.Should().Be((int)AndroidMicRoutingMode.Tier1NonCallRawLe);
        restored.MicStudio.AndroidForceClassicSco.Should().BeTrue();
        restored.MicStudio.AndroidGracePeriodSec.Should().Be(18);
        restored.MicStudio.AndroidExperimentalRawLeAudio.Should().BeTrue();
        restored.MicStudio.AndroidExperimentalVoipMode.Should().BeTrue();
        restored.MicStudio.AndroidA2dpPreferredCodec.Should().Be(4);
        restored.MicStudio.AndroidA2dpPreferredSampleRate.Should().Be(0x02);
        restored.MicStudio.AndroidA2dpPreferredBitsPerSample.Should().Be(0x02);
        restored.MicStudio.AndroidAbsoluteVolumeEnabled.Should().BeFalse();
    }

    [Test]
    public void PhoneOnlyShizukuWizard_GuidesEveryStepWithoutPcAndAutoHidesWhenReady()
    {
        var host = new FakeAndroidMicStudioHost
        {
            Capabilities = new AndroidMicStudioCapabilities(
                36, true, true, true, true, false,
                AndroidShizukuState.NotInstalled, AndroidOemFamily.Samsung, "samsung", "hint"),
            DeveloperOptionsEnabled = false,
            WirelessDebuggingEnabled = false
        };

        using var vm = new MicStudioPageViewModel(host, new StubWatcher(), new MicStudioSettings(), []);

        // Step 1: Not installed -> opens Shizuku install page
        vm.ShowPhoneOnlyShizukuWizard.Should().BeTrue();
        vm.ShizukuNextStepButtonLabel.Should().Contain("Install Shizuku");
        vm.RunNextShizukuPhoneSetupStep();
        host.InstallShizukuCalls.Should().Be(1);

        // Step 2: Installed, Dev Options enabled, Wireless Debugging off -> opens Developer Options
        host.Capabilities = host.Capabilities with { ShizukuState = AndroidShizukuState.NotRunning };
        host.DeveloperOptionsEnabled = true;
        vm.RefreshAndroidCapabilities();
        vm.ShizukuNextStepButtonLabel.Should().Contain("Wireless Debugging");
        vm.RunNextShizukuPhoneSetupStep();
        host.OpenDevOptionsCalls.Should().Be(1);

        // Step 3: Wireless Debugging on -> opens Shizuku directly to tap Start
        host.WirelessDebuggingEnabled = true;
        vm.RefreshAndroidCapabilities();
        vm.ShizukuNextStepButtonLabel.Should().Contain("Open Shizuku");
        vm.RunNextShizukuPhoneSetupStep();
        host.OpenShizukuCalls.Should().Be(1);

        // Step 4: Shizuku running, permission needed -> triggers 1-tap permission prompt
        host.Capabilities = host.Capabilities with { ShizukuState = AndroidShizukuState.PermissionDenied };
        vm.RefreshAndroidCapabilities();
        vm.ShizukuNextStepButtonLabel.Should().Contain("Grant Shizuku");
        vm.RunNextShizukuPhoneSetupStep();
        host.RequestPermissionCalls.Should().Be(1);

        // Ready: wizard auto-hides cleanly
        host.Capabilities = host.Capabilities with { ShizukuState = AndroidShizukuState.Ready };
        vm.RefreshAndroidCapabilities();
        vm.ShowPhoneOnlyShizukuWizard.Should().BeFalse();
    }
}
