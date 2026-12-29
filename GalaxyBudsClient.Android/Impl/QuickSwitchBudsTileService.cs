using System;
using System.Threading.Tasks;
using Android.App;
using Android.Content;
using Android.Service.QuickSettings;
using GalaxyBudsClient.Platform;
using Serilog;

namespace GalaxyBudsClient.Android.Impl;

/// <summary>
/// Android Quick Settings Tile (API 24+) to pull Galaxy Buds back to this phone in one tap
/// from a Windows PC or tablet without needing Samsung Auto Switch.
/// </summary>
[Service(
    Name = "dev.galaxybudsstudio.android.QuickSwitchBudsTileService",
    Label = "Switch Buds Here",
    Icon = "@mipmap/ic_launcher",
    Permission = "android.permission.BIND_QUICK_SETTINGS_TILE",
    Exported = true)]
[IntentFilter(["android.service.quicksettings.action.QS_TILE"])]
public sealed class QuickSwitchBudsTileService : TileService
{
    public override void OnStartListening()
    {
        base.OnStartListening();
        var connected = BluetoothImpl.Instance.IsConnected;
        UpdateTile(
            connected ? TileState.Active : TileState.Inactive,
            connected ? "Connected here" : "Tap to pull Buds");
    }

    public override void OnClick()
    {
        base.OnClick();
        if (!BluetoothImpl.HasValidDevice)
        {
            UpdateTile(TileState.Inactive, "Pair Buds in app");
            return;
        }

        UpdateTile(TileState.Active, "Pulling Buds here...");
        _ = Task.Run(async () =>
        {
            try
            {
                BudsStudioForegroundService.StartOrUpdate(this, withMicrophone: false);
                if (BluetoothImpl.Instance.IsConnected)
                {
                    await BluetoothImpl.Instance.DisconnectAsync();
                    await Task.Delay(250);
                }
                var ok = await BluetoothImpl.Instance.ConnectAsync();
                UpdateTile(
                    ok ? TileState.Active : TileState.Inactive,
                    ok ? "Connected here" : "Tap to retry");
            }
            catch (Exception ex)
            {
                Log.Warning(ex, "QuickSwitchBudsTileService: OnClick failed");
                UpdateTile(TileState.Inactive, "Tap to retry");
            }
        });
    }

    private void UpdateTile(TileState state, string subtitle)
    {
        var tile = QsTile;
        if (tile == null) return;
        tile.State = state;
        if (OperatingSystem.IsAndroidVersionAtLeast(29))
        {
            tile.Subtitle = subtitle;
        }
        tile.UpdateTile();
    }
}
