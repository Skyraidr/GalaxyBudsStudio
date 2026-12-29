using System;
using Android;
using Android.App;
using Android.Content;
using Android.Content.PM;
using Android.Net;
using Android.OS;
using AndroidX.Core.App;
using AndroidX.Core.Content;
using GalaxyBudsClient.Platform;
using Serilog;

namespace GalaxyBudsClient.Android.Impl;

public class DesktopServices(Context context) : BaseDesktopServices
{
    private const string BatteryAlertChannelId = "buds_battery_alerts";
    private int _nextNotifId = 4700;

    public override bool IsAutoStartEnabled { get; set; } = false;
    
    public override void OpenUri(string uri)
    {
        var intent = new Intent(Intent.ActionView, global::Android.Net.Uri.Parse(uri));
        // The context is the Application, not an Activity, so a new task is required.
        intent.AddFlags(ActivityFlags.NewTask);
        context.StartActivity(intent);
    }

    public override void ShowSystemNotification(string title, string message)
    {
        try
        {
            if (Build.VERSION.SdkInt >= BuildVersionCodes.Tiramisu)
            {
#pragma warning disable CA1416
                if (ContextCompat.CheckSelfPermission(context, Manifest.Permission.PostNotifications) != Permission.Granted)
                    return;
#pragma warning restore CA1416
            }

            if (Build.VERSION.SdkInt >= BuildVersionCodes.O)
            {
#pragma warning disable CA1416
                var nm = context.GetSystemService(Context.NotificationService) as NotificationManager;
                if (nm != null && nm.GetNotificationChannel(BatteryAlertChannelId) == null)
                {
                    var channel = new NotificationChannel(
                        BatteryAlertChannelId,
                        "Battery & Charging Alerts",
                        NotificationImportance.Default)
                    {
                        Description = "Alerts for low earbud battery, uneven L/R charging pins, and full case charge"
                    };
                    nm.CreateNotificationChannel(channel);
                }
#pragma warning restore CA1416
            }

            var launchIntent = context.PackageManager?.GetLaunchIntentForPackage(context.PackageName ?? string.Empty);
            var pending = launchIntent != null
                ? PendingIntent.GetActivity(context, 0, launchIntent, PendingIntentFlags.Immutable)
                : null;

            var builder = new NotificationCompat.Builder(context, BatteryAlertChannelId)
                .SetContentTitle(title)
                .SetContentText(message)
                .SetStyle(new NotificationCompat.BigTextStyle().BigText(message))
                .SetSmallIcon(Resource.Mipmap.ic_launcher)
                .SetAutoCancel(true);

            if (pending != null)
                builder.SetContentIntent(pending);

            var manager = NotificationManagerCompat.From(context);
            manager.Notify(_nextNotifId++, builder.Build());
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "Android DesktopServices.ShowSystemNotification skipped");
        }
    }
}