using System;
using System.Collections.Generic;
using System.Threading.Tasks;
using GalaxyBudsClient.Message;
using GalaxyBudsClient.Message.Encoder;
using GalaxyBudsClient.Model;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Platform;
using GalaxyBudsClient.Platform.Interfaces;
using Serilog;

namespace GalaxyBudsClient.Utils;

/// <summary>
/// 1-click safety reset returning earbud overrides, custom touch remaps, Mic Studio DSP,
/// and per-app rules back to clean Samsung defaults without unpairing the earbuds.
/// </summary>
public static class SamsungDefaultsRestorer
{
    public static async Task<string> RestoreAsync(
        SettingsData settings,
        Device? currentDevice,
        IMicStudioAudioHost? audioHost,
        Func<Task>? resetEarbudEqOnHardwareAsync = null)
    {
        var actions = new List<string>();

        // 1. Stop Mic Studio and reset its settings + per-app rules to neutral defaults
        try
        {
            audioHost?.Stop();
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "SamsungDefaultsRestorer: Stop Mic Studio ignored");
        }

        var ms = settings.MicStudio;
        ms.SimpleMode = true;
        ms.AutoStartOnConnect = false;
        ms.MonitorEnabled = false;
        ms.Bypass = false;
        ms.SuppressionStrengthPercent = 50.0;
        ms.MonitorResidual = false;
        ms.HpfEnabled = true;
        ms.EngineTier = 0;
        ms.GateEnabled = false;
        ms.VocalCompressorEnabled = false;
        ms.EqEnabled = false;
        ms.EqBand0Db = 0.0;
        ms.EqBand1Db = 0.0;
        ms.EqBand2Db = 0.0;
        ms.EqBand3Db = 0.0;
        ms.EqBand4Db = 0.0;
        ms.MakeupGainDb = 0.0;
        ms.AutoProfilesEnabled = false;
        ms.AndroidExperimentalRawLeAudio = false;
        ms.AndroidExperimentalVoipMode = false;
        ms.AndroidForceClassicSco = false;
        settings.AppProfileRules.Clear();
        actions.Add("Stopped Mic Studio and cleared DSP / per-app auto-profiles");

        // 2. Undo custom EQ override flags so Samsung Wearable / native Buds Settings stay authoritative
        settings.ReapplyCustomEqOnNoiseControlChange = false;
        settings.AutoEnableMultipoint = false;
        if (currentDevice != null)
        {
            currentDevice.CustomEqualizerEnabled = false;
            currentDevice.CustomEqualizerBands = null;
        }
        if (resetEarbudEqOnHardwareAsync != null)
        {
            try
            {
                await resetEarbudEqOnHardwareAsync();
                actions.Add("Reset earbud equalizer to Samsung default (Off / Balanced)");
            }
            catch (Exception ex)
            {
                Log.Warning(ex, "SamsungDefaultsRestorer: Hardware EQ reset skipped");
            }
        }
        else
        {
            actions.Add("Cleared app-side custom EQ overrides");
        }

        // 3. Reset custom touchpad & Bixby remaps
        settings.CustomActionLeft.Action = CustomActions.Event;
        settings.CustomActionLeft.Parameter = Event.None.ToString();
        settings.CustomActionRight.Action = CustomActions.Event;
        settings.CustomActionRight.Parameter = Event.None.ToString();
        settings.BixbyRemapEvent = Event.None;
        actions.Add("Cleared custom touch-action remaps");

        return "Restored Samsung defaults cleanly:\n• " + string.Join("\n• ", actions) +
               "\n\nYour Bluetooth pairing was kept intact. You can now use Samsung's native Buds settings normally.";
    }

    public static Task<string> RestoreLiveAsync()
    {
        Func<Task>? hwReset = BluetoothImpl.Instance.IsConnected
            ? async () => await BluetoothImpl.Instance.SendAsync(new SetEqualizerEncoder
            {
                IsEnabled = false,
                Preset = 0
            })
            : null;

        return RestoreAsync(
            Settings.Data,
            BluetoothImpl.Instance.Device.Current,
            PlatformImpl.MicStudioAudioHost,
            hwReset);
    }
}
