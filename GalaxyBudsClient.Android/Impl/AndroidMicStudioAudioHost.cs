using System;
using System.Threading.Tasks;
using Android.Content;
using Android.Runtime;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;
using Java.Interop;
using Serilog;

namespace GalaxyBudsClient.Android.Impl;

/// <summary>
/// Android Mic Studio host bridging C# UI controls cleanly to the Kotlin
/// `dev.galaxybudsstudio.shizukuaudio.client.BudsAudioBridgeFacade` via JNI.
///
/// INVARIANT: Zero PCM buffers ever cross into C#. Both Tier 0 (LocalMicStudioEngine) and
/// Tier 1 (Shizuku BudsAudioUserService) process PCM16 in-process via `libbuds_mic_dsp.so`.
/// </summary>
public sealed class AndroidMicStudioAudioHost : IAndroidMicStudioHost
{
    private const string FacadeClassName = "dev/galaxybudsstudio/shizukuaudio/client/BudsAudioBridgeFacade";

    private readonly Context _context;
    private readonly object _lock = new();
    private IntPtr _facadeClass = IntPtr.Zero;
    private IntPtr _facadeInstance = IntPtr.Zero;
    private bool _initialized;
    private bool _available;
    private bool _disposed;

    public AndroidMicStudioAudioHost(Context context)
    {
        _context = context.ApplicationContext ?? context;
        EnsureFacadeInitialized();
    }

    public bool IsSupported => _available;

    private bool EnsureFacadeInitialized()
    {
        if (_disposed) return false;
        lock (_lock)
        {
            if (_initialized) return _available;
            _initialized = true;
            try
            {
                // In .NET for Android, JNIEnv.FindClass returns an internally cached GlobalRef;
                // never pass it to DeleteLocalRef or DeleteGlobalRef.
                var foundClass = JNIEnv.FindClass(FacadeClassName);
                if (foundClass == IntPtr.Zero)
                {
                    Log.Warning("AndroidMicStudioAudioHost: {Class} not packaged in APK", FacadeClassName);
                    return false;
                }

                _facadeClass = foundClass;

                var getInstance = JNIEnv.GetStaticMethodID(
                    _facadeClass,
                    "getInstance",
                    $"(Landroid/content/Context;)L{FacadeClassName};");

                var args = new JValue[] { new(_context.Handle) };
                var localObj = JNIEnv.CallStaticObjectMethod(_facadeClass, getInstance, args);
                if (localObj == IntPtr.Zero)
                {
                    Log.Warning("AndroidMicStudioAudioHost: BudsAudioBridgeFacade.getInstance returned null");
                    return false;
                }

                _facadeInstance = JNIEnv.NewGlobalRef(localObj);
                SafeDeleteLocalRef(localObj);
                _available = true;
                Log.Information("AndroidMicStudioAudioHost: Connected to Kotlin BudsAudioBridgeFacade");
                return true;
            }
            catch (Exception ex)
            {
                Log.Warning(ex, "AndroidMicStudioAudioHost: Failed to initialize Kotlin bridge facade");
                _available = false;
                return false;
            }
        }
    }

    public MicStudioEndpointScan EnumerateEndpoints() => MicStudioEndpointScan.Empty;

    public AndroidMicStudioCapabilities GetCapabilities()
    {
        if (!EnsureFacadeInitialized())
            return AndroidMicStudioCapabilities.Unsupported;

        try
        {
            var ints = CallIntArrayMethod("getCapabilitiesInts");
            var oemHint = CallStringMethod("getOemHint") ?? string.Empty;
            var manufacturer = CallStringMethod("getManufacturer") ?? "Android";
            if (ints is not { Length: >= 8 })
                return AndroidMicStudioCapabilities.Unsupported;

            return new AndroidMicStudioCapabilities(
                SdkInt: ints[0],
                SupportsCommDeviceApi: ints[1] != 0,
                SupportsLeAudio: ints[2] != 0,
                SupportsShizukuAudioPolicy: ints[3] != 0,
                SupportsA2dpCodecRestorer: ints[4] != 0,
                SupportsAuracastSettings: ints[5] != 0,
                ShizukuState: (AndroidShizukuState)ints[6],
                OemFamily: (AndroidOemFamily)ints[7],
                Manufacturer: manufacturer,
                OemHint: oemHint);
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: GetCapabilities failed");
            return AndroidMicStudioCapabilities.Unsupported;
        }
    }

    public void ConfigureAndroidRouting(
        AndroidMicRoutingMode routingMode,
        bool forceClassicSco,
        int gracePeriodSec,
        bool monitorEnabled)
    {
        if (!EnsureFacadeInitialized()) return;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, "configureAndroidOptions", "(IZIZ)V");
            var args = new JValue[]
            {
                new((int)routingMode),
                new(forceClassicSco),
                new(gracePeriodSec),
                new(monitorEnabled)
            };
            JNIEnv.CallVoidMethod(_facadeInstance, mid, args);
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: ConfigureAndroidRouting failed");
        }
    }

    public bool Start(string? captureDeviceId, string? renderDeviceId, string? monitorDeviceId)
    {
        if (!EnsureFacadeInitialized()) return false;
        try
        {
            BudsStudioForegroundService.StartOrUpdate(_context, withMicrophone: true);
            var mid = JNIEnv.GetMethodID(_facadeClass, "startEngine", "()Z");
            return JNIEnv.CallBooleanMethod(_facadeInstance, mid);
        }
        catch (Exception ex)
        {
            Log.Error(ex, "AndroidMicStudioAudioHost: Start failed");
            return false;
        }
    }

    public void Stop()
    {
        if (!EnsureFacadeInitialized()) return;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, "stopEngine", "()V");
            JNIEnv.CallVoidMethod(_facadeInstance, mid);
            BudsStudioForegroundService.StopService(_context);
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: Stop failed");
        }
    }

    public Task<bool> PreWarmAsync(int durationSec = 15)
    {
        if (!EnsureFacadeInitialized())
            return Task.FromResult(false);

        return Task.Run(() =>
        {
            try
            {
                BudsStudioForegroundService.StartOrUpdate(_context, withMicrophone: true);
                var mid = JNIEnv.GetMethodID(_facadeClass, "preWarm", "(I)Z");
                var args = new JValue[] { new(durationSec) };
                return JNIEnv.CallBooleanMethod(_facadeInstance, mid, args);
            }
            catch (Exception ex)
            {
                Log.Warning(ex, "AndroidMicStudioAudioHost: PreWarmAsync failed");
                return false;
            }
        });
    }

    public void UpdateParams(MicStudioDspConfig config)
    {
        if (!EnsureFacadeInitialized()) return;
        IntPtr eqArr = IntPtr.Zero;
        try
        {
            var gains = new float[5];
            for (var i = 0; i < 5 && config.EqBands != null && i < config.EqBands.Length; i++)
                gains[i] = config.EqBands[i].GainDb;

            eqArr = JNIEnv.NewArray(gains);
            var mid = JNIEnv.GetMethodID(
                _facadeClass,
                "updateDspParams",
                "(ZZZZZFFZFFFFF[FI)V");

            var args = new JValue[]
            {
                new(config.Bypass),
                new(config.MonitorResidual),
                new(config.HpfEnabled),
                new(config.EqEnabled),
                new(config.VocalCompressorEnabled),
                new(config.SuppressionStrength),
                new(config.MakeupGainDb),
                new(config.Gate.Enabled),
                new(config.Gate.OpenThresholdDb),
                new(config.Gate.CloseThresholdDb),
                new(config.Gate.HoldMs),
                new(config.Gate.ReleaseMs),
                new(config.Gate.FloorDb),
                new(eqArr),
                new((int)config.Tier)
            };
            JNIEnv.CallVoidMethod(_facadeInstance, mid, args);
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: UpdateParams failed");
        }
        finally
        {
            SafeDeleteLocalRef(eqArr);
        }
    }

    public bool LoadGtcrnModel(string modelPath, out bool fellBackToRnnoise)
    {
        fellBackToRnnoise = true;
        if (!EnsureFacadeInitialized()) return false;
        IntPtr jPath = IntPtr.Zero;
        try
        {
            jPath = JNIEnv.NewString(modelPath);
            var mid = JNIEnv.GetMethodID(_facadeClass, "loadGtcrnModel", "(Ljava/lang/String;)Z");
            var ok = JNIEnv.CallBooleanMethod(_facadeInstance, mid, new JValue[] { new(jPath) });
            fellBackToRnnoise = !ok;
            return ok;
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: LoadGtcrnModel failed");
            return false;
        }
        finally
        {
            SafeDeleteLocalRef(jPath);
        }
    }

    public bool TryGetTelemetry(out MicStudioTelemetrySnapshot telemetry)
    {
        telemetry = new MicStudioTelemetrySnapshot(
            0, 16_000, 0, MicStudioEngineTier.Rnnoise, false, -96f, -96f, 0f, 0f,
            new float[32], new float[32]);

        if (!EnsureFacadeInitialized()) return false;
        IntPtr jArr = IntPtr.Zero;
        try
        {
            jArr = JNIEnv.NewArray(new float[73]);
            var mid = JNIEnv.GetMethodID(_facadeClass, "readMeters", "([F)I");
            var count = JNIEnv.CallIntMethod(_facadeInstance, mid, new JValue[] { new(jArr) });
            if (count < 73) return false;

            var buf = JNIEnv.GetArray<float>(jArr);
            if (buf == null || buf.Length < 73) return false;

            var pre = new float[32];
            var post = new float[32];
            Array.Copy(buf, 9, pre, 0, 32);
            Array.Copy(buf, 41, post, 0, 32);

            telemetry = new MicStudioTelemetrySnapshot(
                InputSampleRateHz: (uint)Math.Max(0, buf[0]),
                OutputSampleRateHz: (uint)Math.Max(1, buf[1]),
                LatencySamples: (uint)Math.Max(0, buf[2]),
                ActiveTier: (MicStudioEngineTier)(int)buf[3],
                GtcrnModelLoaded: buf[4] > 0.5f,
                InputPeakDbfs: buf[5],
                OutputPeakDbfs: buf[6],
                NoiseReductionDb: buf[7],
                VadProbability: buf[8],
                PreFftDb: pre,
                PostFftDb: post);
            return true;
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "AndroidMicStudioAudioHost: TryGetTelemetry failed");
            return false;
        }
        finally
        {
            SafeDeleteLocalRef(jArr);
        }
    }

    public bool TryGetStatus(out MicStudioEngineStatus status)
    {
        if (!TryGetAndroidStatus(out var android))
        {
            status = default;
            return false;
        }

        status = new MicStudioEngineStatus(
            EngineState: android.CaptureActive || android.PolicyRegistered
                ? MicStudioEngineState.Running
                : MicStudioEngineState.Stopped,
            ActiveSampleRateHz: android.ActiveSampleRateHz,
            BtProfileKind: android.BtProfileKind,
            SysFxWarningActive: false,
            HotSwapCount: 0,
            UnderrunCount: 0,
            CaptureActive: android.CaptureActive,
            RenderActive: android.PolicyRegistered,
            MonitorActive: false,
            ActiveTier: android.ActiveTier,
            FallbackToRnnoise: android.FallbackToRnnoise,
            DefaultRenderIsVirtualCable: false);
        return true;
    }

    public bool TryGetAndroidStatus(out AndroidMicStudioStatus status)
    {
        status = new AndroidMicStudioStatus(
            AndroidOnDemandState.IdleMediaProtected,
            AndroidMicRoutingMode.Tier0Local,
            false, false, false, false, 16_000,
            BluetoothMicProfileKind.Unknown, MicStudioEngineTier.Rnnoise,
            false, false, false, string.Empty, string.Empty);

        if (!EnsureFacadeInitialized()) return false;
        IntPtr jFlags = IntPtr.Zero;
        try
        {
            jFlags = JNIEnv.NewArray(new int[12]);
            var mid = JNIEnv.GetMethodID(_facadeClass, "getStatusFlags", "([I)I");
            var rc = JNIEnv.CallIntMethod(_facadeInstance, mid, new JValue[] { new(jFlags) });
            if (rc != 0) return false;

            var flags = JNIEnv.GetArray<int>(jFlags);
            if (flags == null || flags.Length < 12) return false;

            var sr = (uint)Math.Max(0, flags[5]);
            var btKind = flags[6] switch
            {
                2 => sr >= 48_000 ? BluetoothMicProfileKind.Fullband48k : BluetoothMicProfileKind.LeAudio32k,
                1 => sr >= 32_000
                    ? BluetoothMicProfileKind.LeAudio32k
                    : (sr <= 8_000 ? BluetoothMicProfileKind.HfpCvsd8k : BluetoothMicProfileKind.HfpMsbc16k),
                _ => sr >= 32_000
                    ? BluetoothMicProfileKind.LeAudio32k
                    : (sr > 0 ? BluetoothMicProfileKind.HfpMsbc16k : BluetoothMicProfileKind.Unknown)
            };

            var isRecording = CallBoolMethod("isLocalRecording");
            var lastPath = CallStringMethod("getLastRecordedPath") ?? string.Empty;
            var a2dpSummary = CallStringMethod("getA2dpCodecSummary") ?? string.Empty;

            status = new AndroidMicStudioStatus(
                RoutingState: (AndroidOnDemandState)flags[0],
                ActiveMode: (AndroidMicRoutingMode)flags[9],
                CaptureActive: flags[1] != 0,
                PolicyRegistered: flags[2] != 0,
                PcmVerified: flags[3] != 0,
                ClientSilenced: flags[4] != 0,
                ActiveSampleRateHz: sr,
                BtProfileKind: btKind,
                ActiveTier: (MicStudioEngineTier)flags[7],
                FallbackToRnnoise: flags[8] != 0,
                CellularHandoffActive: flags[11] != 0,
                LocalRecordingActive: isRecording,
                LastRecordedPath: lastPath,
                A2dpCodecSummary: a2dpSummary);
            return true;
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "AndroidMicStudioAudioHost: TryGetAndroidStatus failed");
            return false;
        }
        finally
        {
            SafeDeleteLocalRef(jFlags);
        }
    }

    public bool RequestShizukuPermission() => CallBoolMethod("requestShizukuPermission");

    public bool OpenShizukuAppOrGuide() => CallBoolMethod("openShizukuOrSettings");

    public bool OpenShizukuInstallPage() => CallBoolMethod("openShizukuInstallPage");

    public bool IsDeveloperOptionsEnabled() => CallBoolMethod("isDeveloperOptionsEnabled");

    public bool IsWirelessDebuggingEnabled() => CallBoolMethod("isWirelessDebuggingEnabled");

    public bool OpenDeveloperOrDeviceInfoSettings() => CallBoolMethod("openDeveloperOrDeviceInfoSettings");

    public bool OpenAuracastSettings() => CallBoolMethod("openAuracastSettings");

    public bool IsConcurrentCaptureServiceEnabled() => CallBoolMethod("isConcurrentCaptureServiceEnabled");

    public bool OpenConcurrentCaptureSettings() => CallBoolMethod("openAccessibilitySettings");

    public string? StartLocalRecording()
    {
        if (!EnsureFacadeInitialized()) return null;
        BudsStudioForegroundService.StartOrUpdate(_context, withMicrophone: true);
        return CallStringMethod("startLocalRecording");
    }

    public string? StopLocalRecording(bool exportM4a = true)
    {
        if (!EnsureFacadeInitialized()) return null;
        IntPtr jStr = IntPtr.Zero;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, "stopLocalRecording", "(Z)Ljava/lang/String;");
            jStr = JNIEnv.CallObjectMethod(_facadeInstance, mid, new JValue[] { new(exportM4a) });
            return jStr != IntPtr.Zero ? JNIEnv.GetString(jStr, JniHandleOwnership.DoNotTransfer) : null;
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: StopLocalRecording failed");
            return null;
        }
        finally
        {
            SafeDeleteLocalRef(jStr);
        }
    }

    public bool PlayLastRecording() => CallBoolMethod("playLastRecording");

    public bool ShareLastRecording(bool preferM4a)
    {
        if (!EnsureFacadeInitialized()) return false;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, "shareLastRecording", "(Z)Z");
            return JNIEnv.CallBooleanMethod(_facadeInstance, mid, new JValue[] { new(preferM4a) });
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: ShareLastRecording failed");
            return false;
        }
    }

    public bool ApplyA2dpCodecPreference(int codecType, int sampleRateMask, int bitsPerSampleMask)
    {
        if (!EnsureFacadeInitialized()) return false;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, "applyA2dpCodecPreference", "(III)Z");
            return JNIEnv.CallBooleanMethod(_facadeInstance, mid, new JValue[]
            {
                new(codecType), new(sampleRateMask), new(bitsPerSampleMask)
            });
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: ApplyA2dpCodecPreference failed");
            return false;
        }
    }

    public bool SetAbsoluteVolumeEnabled(bool enabled)
    {
        if (!EnsureFacadeInitialized()) return false;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, "setAbsoluteVolumeEnabled", "(Z)Z");
            return JNIEnv.CallBooleanMethod(_facadeInstance, mid, new JValue[] { new(enabled) });
        }
        catch (Exception ex)
        {
            Log.Warning(ex, "AndroidMicStudioAudioHost: SetAbsoluteVolumeEnabled failed");
            return false;
        }
    }

    private bool CallBoolMethod(string name)
    {
        if (!EnsureFacadeInitialized()) return false;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, name, "()Z");
            return JNIEnv.CallBooleanMethod(_facadeInstance, mid);
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "AndroidMicStudioAudioHost: {Method} failed", name);
            return false;
        }
    }

    private string? CallStringMethod(string name)
    {
        if (!EnsureFacadeInitialized()) return null;
        IntPtr jStr = IntPtr.Zero;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, name, "()Ljava/lang/String;");
            jStr = JNIEnv.CallObjectMethod(_facadeInstance, mid);
            return jStr != IntPtr.Zero ? JNIEnv.GetString(jStr, JniHandleOwnership.DoNotTransfer) : null;
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "AndroidMicStudioAudioHost: {Method} failed", name);
            return null;
        }
        finally
        {
            SafeDeleteLocalRef(jStr);
        }
    }

    private int[]? CallIntArrayMethod(string name)
    {
        if (!EnsureFacadeInitialized()) return null;
        IntPtr jArr = IntPtr.Zero;
        try
        {
            var mid = JNIEnv.GetMethodID(_facadeClass, name, "()[I");
            jArr = JNIEnv.CallObjectMethod(_facadeInstance, mid);
            return jArr != IntPtr.Zero ? JNIEnv.GetArray<int>(jArr) : null;
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "AndroidMicStudioAudioHost: {Method} failed", name);
            return null;
        }
        finally
        {
            SafeDeleteLocalRef(jArr);
        }
    }

    private static void SafeDeleteLocalRef(IntPtr handle)
    {
        if (handle != IntPtr.Zero)
        {
            JNIEnv.DeleteLocalRef(handle);
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        lock (_lock)
        {
            if (_facadeInstance != IntPtr.Zero)
            {
                try
                {
                    var mid = JNIEnv.GetMethodID(_facadeClass, "dispose", "()V");
                    JNIEnv.CallVoidMethod(_facadeInstance, mid);
                }
                catch { }
                JNIEnv.DeleteGlobalRef(_facadeInstance);
                _facadeInstance = IntPtr.Zero;
            }
            _facadeClass = IntPtr.Zero;
        }
    }
}
