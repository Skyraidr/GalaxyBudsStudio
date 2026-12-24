using System.Linq;
using System.Threading.Tasks;
using Avalonia.Controls;
using Avalonia.Interactivity;
using FluentAvalonia.UI.Controls;
using GalaxyBudsClient.Platform;
using GalaxyBudsClient.Platform.Interfaces;

namespace GalaxyBudsClient.Interface.Dialogs;

public partial class VirtualCableWizardDialog : UserControl
{
    public const string VbCableDownloadUrl = "https://vb-audio.com/Cable/";
    private readonly IMicStudioAudioHost _host;

    public VirtualCableWizardDialog() : this(PlatformImpl.MicStudioAudioHost)
    {
    }

    public VirtualCableWizardDialog(IMicStudioAudioHost host)
    {
        _host = host;
        InitializeComponent();
        RefreshDetectionStatus();
    }

    public static async Task ShowDialogAsync(IMicStudioAudioHost host)
    {
        var content = new VirtualCableWizardDialog(host);
        var dialog = new FAContentDialog
        {
            Title = "Virtual Audio Cable Setup Wizard",
            Content = content,
            CloseButtonText = "Done",
            DefaultButton = FAContentDialogButton.Close
        };

        await dialog.ShowAsync(TopLevel.GetTopLevel(MainView.Instance));
    }

    private void RefreshDetectionStatus()
    {
        var scan = _host.EnumerateEndpoints();
        var virtualRender = scan.RenderEndpoints.FirstOrDefault(e => e.IsVirtualCable);
        if (virtualRender != null)
        {
            DetectionInfoBar.Severity = FAInfoBarSeverity.Success;
            DetectionInfoBar.Title = "Virtual Audio Cable Detected";
            DetectionInfoBar.Message = $"Ready to route cleaned mic audio into '{virtualRender.FriendlyName}'.";
        }
        else
        {
            DetectionInfoBar.Severity = FAInfoBarSeverity.Warning;
            DetectionInfoBar.Title = "No Virtual Audio Cable Found";
            DetectionInfoBar.Message = "Install VB-Cable (or Voicemeeter / VAC) above, then click Re-scan Audio Devices.";
        }

        SpeakerHijackInfoBar.IsOpen = scan.DefaultRenderIsVirtualCable;
    }

    private void OnOpenVbCableClicked(object? sender, RoutedEventArgs e)
    {
        PlatformImpl.DesktopServices.OpenUri(VbCableDownloadUrl);
    }

    private void OnRescanClicked(object? sender, RoutedEventArgs e)
    {
        RefreshDetectionStatus();
    }
}
