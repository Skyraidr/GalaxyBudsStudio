using System;
using Android.App;
using Android.Content;
using Android.Service.QuickSettings;
using GalaxyBudsClient.Platform;
using Serilog;

namespace GalaxyBudsClient.Android.Impl;

/// <summary>
/// Android Quick Settings Tile (API 24+) to pre-warm the Galaxy Buds Bluetooth microphone link
/// directly from the notification shade so the first word in Gemini or Voice Recorder is never clipped.
/// </summary>
[Service(
    Name = "dev.galaxybudsstudio.android.PreWarmMicTileService",
    Label = "Pre-Warm Buds Mic",
    Icon = "@mipmap/ic_launcher",
    Permission = "android.permission.BIND_QUICK_SETTINGS_TILE",
    Exported = true)]
[IntentFilter(["android.service.quicksettings.action.QS_TILE"])]
public sealed class PreWarmMicTileService : TileService
{
    public override void OnStartListening()
    {
        base.OnStartListening();
        UpdateTile(TileState.Inactive, "Tap to pre-warm");
    }

    public override void OnClick()
    {
        base.OnClick();
        try
        {
            UpdateTile(TileState.Active, "Pre-warming (15 s)...");
            BudsStudioForegroundService.TriggerPreWarm(this);
            _ = PlatformImpl.MicStudioAudioHost.PreWarmAsync(15);
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "PreWarmMicTileService: OnClick failed");
            UpdateTile(TileState.Inactive, "Tap to retry");
        }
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
