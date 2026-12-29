using System;
using System.Threading.Tasks;
using Avalonia.Controls;
using Avalonia.Threading;
using FluentIcons.Common;
using GalaxyBudsClient.Generated.I18N;
using GalaxyBudsClient.Interface.Pages;
using GalaxyBudsClient.Message;
using GalaxyBudsClient.Message.Decoder;
using GalaxyBudsClient.Platform;
using GalaxyBudsClient.Utils;
using ReactiveUI;

namespace GalaxyBudsClient.Interface.ViewModels.Pages;

public partial class HomePageViewModel : MainPageViewModelBase
{
    public override Control CreateView() => new HomePage { DataContext = this };
    public override string TitleKey => BreadcrumbViewModel.DeviceNameKey;
    public override string? FallbackTitle => Strings.Home;
    public override Symbol IconKey => Symbol.Home;
    public override bool ShowsInFooter => false;

    private readonly DispatcherTimer _refreshTimer = new();

    public HomePageViewModel()
    {
        // Low refresh rate since we rely on status updates as cues
        _refreshTimer.Interval = new TimeSpan(0, 0, 12);
        _refreshTimer.Tick += async (_, _) =>
        {
            if (BluetoothImpl.Instance.IsConnected)
                await BluetoothImpl.Instance.SendRequestAsync(MsgIds.DEBUG_GET_ALL_DATA);
        };

        SppMessageReceiver.Instance.StatusUpdate += OnStatusUpdateReceived;
        BluetoothImpl.Instance.Connected += async (_, _) =>
        {
            Dispatcher.UIThread.Post(() =>
            {
                IsSwitchInProgress = false;
                QuickSwitchLabel = "Connected to This Device";
                CanQuickSwitchHere = BluetoothImpl.HasValidDevice;
            });
            await Task.Delay(1000);
            await BluetoothImpl.Instance.SendRequestAsync(MsgIds.DEBUG_GET_ALL_DATA);
        };
        BluetoothImpl.Instance.Disconnected += (_, _) =>
        {
            Dispatcher.UIThread.Post(() =>
            {
                IsSwitchInProgress = false;
                QuickSwitchLabel = "Switch Buds Here";
                CanQuickSwitchHere = BluetoothImpl.HasValidDevice;
            });
        };
        BluetoothImpl.Instance.Device.DeviceChanged += (_, _) =>
        {
            Dispatcher.UIThread.Post(() => CanQuickSwitchHere = BluetoothImpl.HasValidDevice);
        };

        CanQuickSwitchHere = BluetoothImpl.HasValidDevice;
        QuickSwitchLabel = BluetoothImpl.Instance.IsConnected ? "Connected to This Device" : "Switch Buds Here";

        BatteryHealthMonitor.Instance.AlertRaised += (_, alert) =>
        {
            Dispatcher.UIThread.Post(() =>
            {
                BatteryAlertTitle = alert.Title;
                BatteryAlertMessage = alert.Message;
                IsBatteryAlertVisible = true;
            });
        };
    }

    public async Task SwitchBudsHereAsync()
    {
        if (!BluetoothImpl.HasValidDevice || IsSwitchInProgress)
            return;

        IsSwitchInProgress = true;
        QuickSwitchLabel = "Pulling Buds here...";
        try
        {
            if (BluetoothImpl.Instance.IsConnected)
            {
                await BluetoothImpl.Instance.DisconnectAsync();
                await Task.Delay(250);
            }
            var ok = await BluetoothImpl.Instance.ConnectAsync();
            QuickSwitchLabel = ok ? "Connected to This Device" : "Switch Buds Here (Retry)";
        }
        catch
        {
            QuickSwitchLabel = "Switch Buds Here (Retry)";
        }
        finally
        {
            IsSwitchInProgress = false;
        }
    }

    private void OnStatusUpdateReceived(object? sender, StatusUpdateDecoder e)
    {
        /* Status updates are only sent if something has changed.
           We use this knowledge to request updated debug data. */
        _ = BluetoothImpl.Instance.SendRequestAsync(MsgIds.DEBUG_GET_ALL_DATA);
    }

    public override void OnNavigatedTo() => _refreshTimer.Start();
    public override void OnNavigatedFrom() => _refreshTimer.Stop();

    [Reactive] private bool _canQuickSwitchHere;
    [Reactive] private bool _isSwitchInProgress;
    [Reactive] private string _quickSwitchLabel = "Switch Buds Here";
    [Reactive] private bool _isBatteryAlertVisible;
    [Reactive] private string _batteryAlertTitle = string.Empty;
    [Reactive] private string _batteryAlertMessage = string.Empty;
}


