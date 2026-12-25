using System;
using Android;
using Android.App;
using Android.Content;
using Android.Content.PM;
using Android.OS;
using AndroidX.Core.App;
using AndroidX.Core.Content;
using GalaxyBudsClient.Platform;
using Serilog;

namespace GalaxyBudsClient.Android.Impl;

/// <summary>
/// Resilient Foreground Service keeping Galaxy Buds SPP + Mic Studio audio alive across
/// Android 7–17, declaring `connectedDevice|microphone` foreground service types on Android 14+
/// and degrading gracefully if `RECORD_AUDIO` has not yet been granted.
/// </summary>
[Service(
    Name = "dev.galaxybudsstudio.android.BudsStudioForegroundService",
    Exported = false,
    ForegroundServiceType = ForegroundService.TypeConnectedDevice | ForegroundService.TypeMicrophone)]
public sealed class BudsStudioForegroundService : Service
{
    public const string ChannelId = "buds_studio_service";
    public const int NotificationId = 4640;
    public const string ActionStart = "dev.galaxybudsstudio.action.START";
    public const string ActionPreWarm = "dev.galaxybudsstudio.action.PREWARM";
    public const string ActionStop = "dev.galaxybudsstudio.action.STOP";
    public const string ExtraWithMicrophone = "with_microphone";

    public static void StartOrUpdate(Context context, bool withMicrophone)
    {
        try
        {
            var intent = new Intent(context, typeof(BudsStudioForegroundService));
            intent.SetAction(ActionStart);
            intent.PutExtra(ExtraWithMicrophone, withMicrophone);
            if (Build.VERSION.SdkInt >= BuildVersionCodes.O)
            {
#pragma warning disable CA1416
                context.StartForegroundService(intent);
#pragma warning restore CA1416
            }
            else
            {
                context.StartService(intent);
            }
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "BudsStudioForegroundService: StartOrUpdate failed");
        }
    }

    public static void TriggerPreWarm(Context context)
    {
        try
        {
            var intent = new Intent(context, typeof(BudsStudioForegroundService));
            intent.SetAction(ActionPreWarm);
            intent.PutExtra(ExtraWithMicrophone, true);
            if (Build.VERSION.SdkInt >= BuildVersionCodes.O)
            {
#pragma warning disable CA1416
                context.StartForegroundService(intent);
#pragma warning restore CA1416
            }
            else
            {
                context.StartService(intent);
            }
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "BudsStudioForegroundService: TriggerPreWarm failed");
        }
    }

    public static void StopService(Context context)
    {
        try
        {
            var intent = new Intent(context, typeof(BudsStudioForegroundService));
            intent.SetAction(ActionStop);
            context.StopService(intent);
        }
        catch { }
    }

    public override IBinder? OnBind(Intent? intent) => null;

    public override StartCommandResult OnStartCommand(Intent? intent, StartCommandFlags flags, int startId)
    {
        var action = intent?.Action ?? ActionStart;
        if (action == ActionStop)
        {
            StopForeground(StopForegroundFlags.Remove);
            StopSelf();
            return StartCommandResult.NotSticky;
        }

        var wantsMic = intent?.GetBooleanExtra(ExtraWithMicrophone, false) == true;
        EnsureChannel();
        var notification = BuildNotification(action == ActionPreWarm
            ? "Pre-warming Galaxy Buds microphone link..."
            : "Galaxy Buds Studio Mic & SPP bridge active");

        PromoteToForeground(notification, wantsMic);

        if (action == ActionPreWarm)
        {
            _ = PlatformImpl.MicStudioAudioHost.PreWarmAsync(15);
        }

        return StartCommandResult.Sticky;
    }

    private void PromoteToForeground(Notification notification, bool wantsMic)
    {
        try
        {
            if (Build.VERSION.SdkInt >= BuildVersionCodes.UpsideDownCake)
            {
                var hasMicPerm = ContextCompat.CheckSelfPermission(this, Manifest.Permission.RecordAudio) == Permission.Granted;
                var svcType = wantsMic && hasMicPerm
                    ? ForegroundService.TypeConnectedDevice | ForegroundService.TypeMicrophone
                    : ForegroundService.TypeConnectedDevice;
#pragma warning disable CA1416
                StartForeground(NotificationId, notification, svcType);
#pragma warning restore CA1416
            }
            else
            {
                StartForeground(NotificationId, notification);
            }
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "BudsStudioForegroundService: StartForeground fallback without mic type");
            try
            {
                StartForeground(NotificationId, notification);
            }
            catch { }
        }
    }

    private void EnsureChannel()
    {
        if (Build.VERSION.SdkInt < BuildVersionCodes.O) return;
#pragma warning disable CA1416
        var nm = GetSystemService(NotificationService) as NotificationManager;
        if (nm == null || nm.GetNotificationChannel(ChannelId) != null) return;
        var channel = new NotificationChannel(ChannelId, "Galaxy Buds Studio Service", NotificationImportance.Low)
        {
            Description = "Keeps Galaxy Buds Bluetooth SPP and Mic Studio audio active in background"
        };
        nm.CreateNotificationChannel(channel);
#pragma warning restore CA1416
    }

    private Notification BuildNotification(string contentText)
    {
        var launchIntent = PackageManager?.GetLaunchIntentForPackage(PackageName ?? string.Empty);
        var pending = launchIntent != null
            ? PendingIntent.GetActivity(this, 0, launchIntent, PendingIntentFlags.Immutable)
            : null;

        var builder = new NotificationCompat.Builder(this, ChannelId);
        builder.SetContentTitle("Galaxy Buds Studio");
        builder.SetContentText(contentText);
        builder.SetSmallIcon(Resource.Mipmap.ic_launcher);
        builder.SetOngoing(true);
        builder.SetSilent(true);
        if (pending != null)
            builder.SetContentIntent(pending);
        return builder.Build();
    }
}
