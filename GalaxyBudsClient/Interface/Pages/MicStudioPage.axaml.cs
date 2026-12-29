using System.Linq;
using Avalonia.Controls;
using Avalonia.Interactivity;
using Avalonia.Platform.Storage;
using GalaxyBudsClient.Interface.ViewModels.Pages;
using GalaxyBudsClient.Model.Config;

namespace GalaxyBudsClient.Interface.Pages;

public partial class MicStudioPage : UserControl
{
    public MicStudioPage()
    {
        InitializeComponent();
    }

    private MicStudioPageViewModel? Vm => DataContext as MicStudioPageViewModel;

    private void OnToggleEngineClicked(object? sender, RoutedEventArgs e) => Vm?.ToggleEngine();

    private void OnRecommendedSetupClicked(object? sender, RoutedEventArgs e) => Vm?.ApplyRecommendedOneClickSetup();

    private void OnSimpleNcLightClicked(object? sender, RoutedEventArgs e) => Vm?.ApplySimpleNoiseLevel(35.0);

    private void OnSimpleNcBalancedClicked(object? sender, RoutedEventArgs e) => Vm?.ApplySimpleNoiseLevel(65.0);

    private void OnSimpleNcMaxClicked(object? sender, RoutedEventArgs e) => Vm?.ApplySimpleNoiseLevel(85.0);

    private void OnRefreshEndpointsClicked(object? sender, RoutedEventArgs e) => Vm?.RefreshEndpoints();

    private async void OnOpenWizardClicked(object? sender, RoutedEventArgs e)
    {
        if (Vm != null)
            await Vm.OpenVirtualCableWizardAsync();
    }

    private async void OnBrowseGtcrnClicked(object? sender, RoutedEventArgs e)
    {
        var topLevel = TopLevel.GetTopLevel(this);
        if (topLevel?.StorageProvider == null || Vm == null)
            return;

        var files = await topLevel.StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
        {
            Title = "Select External GTCRN ONNX Model (.onnx)",
            AllowMultiple = false,
            FileTypeFilter =
            [
                new FilePickerFileType("ONNX Models") { Patterns = ["*.onnx"] },
                FilePickerFileTypes.All
            ]
        });

        var selected = files.FirstOrDefault()?.TryGetLocalPath();
        if (!string.IsNullOrWhiteSpace(selected))
        {
            Vm.ApplyGtcrnModelPath(selected);
        }
    }

    private void OnApplyGtcrnClicked(object? sender, RoutedEventArgs e)
    {
        if (Vm != null)
            Vm.ApplyGtcrnModelPath(Vm.GtcrnModelPath);
    }

    private void OnStudioVoicePresetClicked(object? sender, RoutedEventArgs e) => Vm?.ApplyStudioVoicePreset();

    private void OnResetEqClicked(object? sender, RoutedEventArgs e) => Vm?.ResetMicEq();

    private void OnQuickAddDiscordClicked(object? sender, RoutedEventArgs e)
    {
        if (Vm == null) return;
        var proc = Vm.IsAndroidHost ? "com.discord" : "Discord.exe";
        Vm.AddQuickRule("Discord Voice", proc, matchMicOnly: true, strengthPercent: 65.0);
    }

    private void OnQuickAddVoiceRecorderClicked(object? sender, RoutedEventArgs e) =>
        Vm?.AddQuickRule("Samsung Voice Recorder", "com.sec.android.app.voicenote", matchMicOnly: true, strengthPercent: 50.0);

    private void OnQuickAddGeminiClicked(object? sender, RoutedEventArgs e) =>
        Vm?.AddQuickRule("Google Gemini", "com.google.android.googlequicksearchbox", matchMicOnly: true, strengthPercent: 55.0);

    private void OnQuickAddTeamsClicked(object? sender, RoutedEventArgs e) =>
        Vm?.AddQuickRule("Microsoft Teams", "ms-teams.exe", matchMicOnly: true, strengthPercent: 70.0);

    private void OnQuickAddZoomClicked(object? sender, RoutedEventArgs e) =>
        Vm?.AddQuickRule("Zoom Meeting", "Zoom.exe", matchMicOnly: true, strengthPercent: 65.0);

    private void OnAddRuleClicked(object? sender, RoutedEventArgs e) => Vm?.AddCustomRule();

    private void OnRemoveRuleClicked(object? sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: AppProfileRule rule })
            Vm?.RemoveRule(rule);
    }

    private async void OnPreWarmClicked(object? sender, RoutedEventArgs e)
    {
        if (Vm != null)
            await Vm.TriggerPreWarmAsync();
    }

    private void OnGrantShizukuClicked(object? sender, RoutedEventArgs e) => Vm?.RequestShizukuPermission();

    private void OnShizukuNextStepClicked(object? sender, RoutedEventArgs e) => Vm?.RunNextShizukuPhoneSetupStep();

    private void OnOpenDeveloperOptionsClicked(object? sender, RoutedEventArgs e) => Vm?.OpenDeveloperOrDeviceInfoSettings();

    private void OnOpenShizukuClicked(object? sender, RoutedEventArgs e) => Vm?.OpenShizukuApp();

    private void OnOpenConcurrentCaptureClicked(object? sender, RoutedEventArgs e) => Vm?.OpenConcurrentCaptureSettings();

    private void OnRefreshAndroidCapsClicked(object? sender, RoutedEventArgs e) => Vm?.RefreshAndroidCapabilities();

    private void OnToggleLocalRecordingClicked(object? sender, RoutedEventArgs e) => Vm?.ToggleLocalRecording();

    private void OnPlayLocalRecordingClicked(object? sender, RoutedEventArgs e) => Vm?.PlayLastLocalRecording();

    private void OnShareM4aClicked(object? sender, RoutedEventArgs e) => Vm?.ShareLastLocalRecording(preferM4a: true);

    private void OnShareWavClicked(object? sender, RoutedEventArgs e) => Vm?.ShareLastLocalRecording(preferM4a: false);

    private void OnApplyA2dpCodecClicked(object? sender, RoutedEventArgs e) => Vm?.ApplyA2dpCodecPreference();

    private void OnOpenAuracastClicked(object? sender, RoutedEventArgs e) => Vm?.OpenAuracastSettings();
}
