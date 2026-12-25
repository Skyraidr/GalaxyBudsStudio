using System;
using System.Collections.Generic;
using Android;
using Android.App;
using Android.Bluetooth;
using Android.Content;
using Android.Content.PM;
using Android.OS;
using Android.Runtime;
using Android.Widget;
using AndroidX.Core.App;
using AndroidX.Core.Content;
using Avalonia;
using Avalonia.Android;
using GalaxyBudsClient.Android.Impl;
using GalaxyBudsClient.Platform;
using ReactiveUI.Avalonia;
using AlertDialog = AndroidX.AppCompat.App.AlertDialog;

namespace GalaxyBudsClient.Android;

// Avalonia 12 moved app initialization from AvaloniaMainActivity<TApp> to a dedicated
// AvaloniaAndroidApplication<TApp> subclass; the activity is now non-generic.
#if DEBUG && !NotDebuggable
[Application(Debuggable = true)]
#else
[Application(Debuggable = false)]
#endif
public class AndroidApp : AvaloniaAndroidApplication<App>
{
    protected AndroidApp(IntPtr javaReference, JniHandleOwnership transfer) : base(javaReference, transfer)
    {
    }

    protected override AppBuilder CustomizeAppBuilder(AppBuilder builder)
    {
        Program.Startup(false, new LogcatSink("GbClient"));
        PlatformImpl.InjectExternalBackend(new AndroidPlatformImplCreator(this));

        return base.CustomizeAppBuilder(builder)
            .WithInterFont()
            .LogToTrace()
            .UseReactiveUI(_ => { });
    }
}

[Activity(
    Label = "Galaxy Buds Studio",
    Theme = "@style/MyTheme.NoActionBar",
    Icon = "@mipmap/ic_launcher",
    MainLauncher = true,
    ConfigurationChanges = ConfigChanges.Orientation | ConfigChanges.ScreenSize | ConfigChanges.UiMode)]
public class MainActivity : AvaloniaMainActivity
{
    private const int RequestCorePermissions = 1;
    private BluetoothAclReceiver? _aclReceiver;

    protected override void OnCreate(Bundle? savedInstanceState)
    {
        base.OnCreate(savedInstanceState);

        var permissions = new List<string>();
        if (Build.VERSION.SdkInt >= BuildVersionCodes.S)
        {
#pragma warning disable CA1416
            if (ContextCompat.CheckSelfPermission(this, Manifest.Permission.BluetoothConnect) != Permission.Granted)
                permissions.Add(Manifest.Permission.BluetoothConnect);
#pragma warning restore CA1416
        }
        else if (Build.VERSION.SdkInt >= BuildVersionCodes.M &&
                 ContextCompat.CheckSelfPermission(this, Manifest.Permission.AccessFineLocation) != Permission.Granted)
        {
            Toast.MakeText(this, "Location permission required to scan for Bluetooth devices nearby.", ToastLength.Long)?.Show();
            permissions.Add(Manifest.Permission.AccessFineLocation);
        }

        if (ContextCompat.CheckSelfPermission(this, Manifest.Permission.RecordAudio) != Permission.Granted)
            permissions.Add(Manifest.Permission.RecordAudio);

        if (ContextCompat.CheckSelfPermission(this, Manifest.Permission.ReadPhoneState) != Permission.Granted)
            permissions.Add(Manifest.Permission.ReadPhoneState);

        if (Build.VERSION.SdkInt >= BuildVersionCodes.Tiramisu)
        {
#pragma warning disable CA1416
            if (ContextCompat.CheckSelfPermission(this, Manifest.Permission.PostNotifications) != Permission.Granted)
                permissions.Add(Manifest.Permission.PostNotifications);
#pragma warning restore CA1416
        }

        if (permissions.Count > 0)
        {
            ActivityCompat.RequestPermissions(this, permissions.ToArray(), RequestCorePermissions);
        }

        RegisterAclReceiver();
    }

    protected override void OnDestroy()
    {
        if (_aclReceiver != null)
        {
            try { UnregisterReceiver(_aclReceiver); } catch { }
            _aclReceiver = null;
        }
        base.OnDestroy();
    }

    private void RegisterAclReceiver()
    {
        try
        {
            _aclReceiver = new BluetoothAclReceiver();
            var filter = new IntentFilter();
            filter.AddAction(BluetoothDevice.ActionAclConnected);
            filter.AddAction(BluetoothDevice.ActionAclDisconnected);
            if (Build.VERSION.SdkInt >= BuildVersionCodes.Tiramisu)
            {
#pragma warning disable CA1416
                RegisterReceiver(_aclReceiver, filter, ReceiverFlags.Exported);
#pragma warning restore CA1416
            }
            else
            {
                RegisterReceiver(_aclReceiver, filter);
            }
        }
        catch { }
    }

    public override void OnRequestPermissionsResult(int requestCode, string[] permissions, Permission[] grantResults)
    {
        if (requestCode == RequestCorePermissions)
        {
            // Only Bluetooth permission is hard-required to open the app; Mic/Phone/Notification
            // permissions degrade cleanly if declined.
            var btPerm = Build.VERSION.SdkInt >= BuildVersionCodes.S
                ? Manifest.Permission.BluetoothConnect
                : Manifest.Permission.AccessFineLocation;

            var btIndex = Array.IndexOf(permissions, btPerm);
            if (btIndex >= 0 && btIndex < grantResults.Length && grantResults[btIndex] != Permission.Granted)
            {
                new AlertDialog.Builder(this)?
                    .SetTitle("Required Bluetooth permission not granted")?
                    .SetMessage("Cannot connect to Galaxy Buds without Bluetooth permission. Please grant it in Android app settings.")?
                    .SetNegativeButton("Close app", (_, _) => Finish())
                    .Show();
            }
        }
        else
        {
            base.OnRequestPermissionsResult(requestCode, permissions, grantResults);
        }
    }
}
