using System;
using System.Linq;
using System.Threading.Tasks;
using Android.App;
using Android.Bluetooth;
using Android.Content;
using Android.OS;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Platform;
using Serilog;

namespace GalaxyBudsClient.Android.Impl;

/// <summary>
/// Auto-reconnects Bluetooth SPP (and re-triggers `MultipointPatcher` on `Connected`) whenever
/// the registered Galaxy Buds reconnect at the Android ACL layer after case redocking.
/// </summary>
[BroadcastReceiver(Enabled = true, Exported = true)]
[IntentFilter([BluetoothDevice.ActionAclConnected, BluetoothDevice.ActionAclDisconnected])]
public sealed class BluetoothAclReceiver : BroadcastReceiver
{
    public override void OnReceive(Context? context, Intent? intent)
    {
        if (context == null || intent == null) return;
        var action = intent.Action;
        if (action != BluetoothDevice.ActionAclConnected && action != BluetoothDevice.ActionAclDisconnected)
            return;

        BluetoothDevice? btDevice = null;
        try
        {
            if (Build.VERSION.SdkInt >= BuildVersionCodes.Tiramisu)
            {
#pragma warning disable CA1416
                btDevice = intent.GetParcelableExtra(BluetoothDevice.ExtraDevice, Java.Lang.Class.FromType(typeof(BluetoothDevice))) as BluetoothDevice;
#pragma warning restore CA1416
            }
            else
            {
#pragma warning disable CA1422
                btDevice = intent.GetParcelableExtra(BluetoothDevice.ExtraDevice) as BluetoothDevice;
#pragma warning restore CA1422
            }
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "BluetoothAclReceiver: Failed to read BluetoothDevice extra");
            return;
        }

        var mac = btDevice?.Address;
        if (string.IsNullOrWhiteSpace(mac)) return;

        var registered = Settings.Data.Devices.FirstOrDefault(
            d => string.Equals(d.MacAddress, mac, StringComparison.OrdinalIgnoreCase));
        if (registered == null) return;

        if (action == BluetoothDevice.ActionAclConnected)
        {
            Log.Information("BluetoothAclReceiver: Registered Galaxy Buds ACL connected ({Mac}); scheduling SPP auto-reconnect", mac);
            Task.Run(async () =>
            {
                await Task.Delay(800); // Let Bluetooth stack settle after case undock
                if (!BluetoothImpl.Instance.IsConnected)
                {
                    await BluetoothImpl.Instance.ConnectAsync(registered);
                }
            });
        }
        else if (action == BluetoothDevice.ActionAclDisconnected)
        {
            Log.Information("BluetoothAclReceiver: Registered Galaxy Buds ACL disconnected ({Mac})", mac);
        }
    }
}
