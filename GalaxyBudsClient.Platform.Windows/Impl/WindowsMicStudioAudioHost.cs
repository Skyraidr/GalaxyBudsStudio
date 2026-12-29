using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;
using Microsoft.Win32.SafeHandles;
using Serilog;

namespace GalaxyBudsClient.Platform.Windows.Impl;

/// <summary>
/// Windows Mic Studio audio host backed by Rust `dsp-win-wasapi` inside `buds_mic_dsp.dll`.
/// Uses source-generated .NET 11 [LibraryImport] + SafeHandle with zero PCM crossing C# FFI.
/// </summary>
public sealed partial class WindowsMicStudioAudioHost : IMicStudioAudioHost
{
    private const string LibraryName = "buds_mic_dsp";
    private const uint ExpectedAbiVersion = 2;

    private static int _resolverRegistered;
    private readonly object _lifecycleLock = new();
    private WasapiEngineSafeHandle? _engineHandle;
    private bool _disposed;
    private bool _nativeVerified;

    public bool IsSupported => OperatingSystem.IsWindows();

    public WindowsMicStudioAudioHost()
    {
        EnsureResolverRegistered();
    }

    private static void EnsureResolverRegistered()
    {
        if (System.Threading.Interlocked.Exchange(ref _resolverRegistered, 1) == 0)
        {
            NativeLibrary.SetDllImportResolver(typeof(WindowsMicStudioAudioHost).Assembly, ResolveNativeLibrary);
        }
    }

    private static IntPtr ResolveNativeLibrary(string libraryName, Assembly assembly, DllImportSearchPath? searchPath)
    {
        if (!string.Equals(libraryName, LibraryName, StringComparison.Ordinal))
            return IntPtr.Zero;

        if (NativeLibrary.TryLoad(libraryName, assembly, searchPath, out var defaultHandle))
            return defaultHandle;

        var baseDir = AppContext.BaseDirectory;
        var arch = RuntimeInformation.ProcessArchitecture == Architecture.Arm64 ? "win-arm64" : "win-x64";
        string[] candidates =
        [
            Path.Combine(baseDir, "runtimes", arch, "native", "buds_mic_dsp.dll"),
            Path.Combine(baseDir, "buds_mic_dsp.dll")
        ];

        foreach (var path in candidates)
        {
            if (File.Exists(path) && NativeLibrary.TryLoad(path, out var handle))
                return handle;
        }

        return IntPtr.Zero;
    }

    private bool EnsureEngineCreated()
    {
        if (_disposed)
            return false;

        lock (_lifecycleLock)
        {
            if (_engineHandle is { IsInvalid: false })
                return true;

            try
            {
                if (!_nativeVerified)
                {
                    var abi = NativeGetAbiVersion();
                    if (abi != ExpectedAbiVersion)
                    {
                        Log.Error("WindowsMicStudioAudioHost: buds_mic_dsp ABI mismatch (expected {Expected}, got {Actual})",
                            ExpectedAbiVersion, abi);
                        return false;
                    }
                    _nativeVerified = true;
                }

                var raw = NativeEngineCreate();
                if (raw == IntPtr.Zero)
                {
                    Log.Error("WindowsMicStudioAudioHost: buds_wasapi_engine_create returned null");
                    return false;
                }

                _engineHandle = new WasapiEngineSafeHandle(raw);
                return true;
            }
            catch (Exception ex)
            {
                Log.Error(ex, "WindowsMicStudioAudioHost: failed to load or initialize buds_mic_dsp.dll");
                return false;
            }
        }
    }

    public unsafe MicStudioEndpointScan EnumerateEndpoints()
    {
        if (_disposed || !IsSupported)
            return MicStudioEndpointScan.Empty;

        try
        {
            const int capacity = 64;
            var buffer = new WasapiEndpointNative[capacity];
            fixed (WasapiEndpointNative* ptr = buffer)
            {
                var rc = NativeEnumerateDevices(ptr, (nuint)capacity, out var count, out var defVirtual);
                if (rc != 0)
                    return MicStudioEndpointScan.Empty;

                var n = (int)Math.Min(count, (nuint)capacity);
                var captures = new List<MicStudioAudioEndpoint>();
                var renders = new List<MicStudioAudioEndpoint>();

                for (var i = 0; i < n; i++)
                {
                    var ep = buffer[i];
                    var model = new MicStudioAudioEndpoint(
                        Id: ep.DecodeId(),
                        FriendlyName: ep.DecodeName(),
                        Direction: ep.Direction == 0 ? AudioEndpointDirection.Capture : AudioEndpointDirection.Render,
                        IsDefault: ep.IsDefault != 0,
                        SampleRateHz: ep.SampleRateHz,
                        Channels: ep.Channels,
                        IsGalaxyBuds: ep.IsGalaxyBuds != 0,
                        IsVirtualCable: ep.IsVirtualCable != 0,
                        SysFxEnabled: ep.SysFxEnabled != 0);

                    if (model.Direction == AudioEndpointDirection.Capture)
                        captures.Add(model);
                    else
                        renders.Add(model);
                }

                return new MicStudioEndpointScan(captures, renders, defVirtual != 0);
            }
        }
        catch (Exception ex)
        {
            Log.Error(ex, "WindowsMicStudioAudioHost: endpoint enumeration failed");
            return MicStudioEndpointScan.Empty;
        }
    }

    public unsafe bool Start(string? captureDeviceId, string? renderDeviceId, string? monitorDeviceId)
    {
        if (!EnsureEngineCreated())
            return false;

        lock (_lifecycleLock)
        {
            if (_engineHandle is not { IsInvalid: false })
                return false;

            var capBytes = string.IsNullOrWhiteSpace(captureDeviceId) ? Array.Empty<byte>() : Encoding.UTF8.GetBytes(captureDeviceId);
            var renBytes = string.IsNullOrWhiteSpace(renderDeviceId) ? Array.Empty<byte>() : Encoding.UTF8.GetBytes(renderDeviceId);
            var monBytes = string.IsNullOrWhiteSpace(monitorDeviceId) ? Array.Empty<byte>() : Encoding.UTF8.GetBytes(monitorDeviceId);

            fixed (byte* capPtr = capBytes)
            fixed (byte* renPtr = renBytes)
            fixed (byte* monPtr = monBytes)
            {
                var rc = NativeEngineStart(
                    _engineHandle.DangerousGetHandle(),
                    capBytes.Length > 0 ? capPtr : null, (nuint)capBytes.Length,
                    renBytes.Length > 0 ? renPtr : null, (nuint)renBytes.Length,
                    monBytes.Length > 0 ? monPtr : null, (nuint)monBytes.Length);
                return rc == 0;
            }
        }
    }

    public void Stop()
    {
        lock (_lifecycleLock)
        {
            if (_engineHandle is { IsInvalid: false })
            {
                try
                {
                    _ = NativeEngineStop(_engineHandle.DangerousGetHandle());
                }
                catch (Exception ex)
                {
                    Log.Warning(ex, "WindowsMicStudioAudioHost: stop failed");
                }
            }
        }
    }

    public void UpdateParams(MicStudioDspConfig config)
    {
        if (!EnsureEngineCreated())
            return;

        var handle = _engineHandle;
        if (handle is not { IsInvalid: false })
            return;

        var native = new DspParamsNative
        {
            AbiVersion = ExpectedAbiVersion,
            Bypass = config.Bypass ? (byte)1 : (byte)0,
            MonitorResidual = config.MonitorResidual ? (byte)1 : (byte)0,
            HpfEnabled = config.HpfEnabled ? (byte)1 : (byte)0,
            EqEnabled = config.EqEnabled ? (byte)1 : (byte)0,
            SuppressionStrength = Math.Clamp(config.SuppressionStrength, 0.0f, 1.0f),
            MakeupGainDb = Math.Clamp(config.MakeupGainDb, -12.0f, 24.0f),
            Gate = new DspGateNative
            {
                Enabled = config.Gate.Enabled ? (byte)1 : (byte)0,
                VocalCompressorEnabled = config.VocalCompressorEnabled ? (byte)1 : (byte)0,
                OpenThresholdDb = config.Gate.OpenThresholdDb,
                CloseThresholdDb = config.Gate.CloseThresholdDb,
                HoldMs = config.Gate.HoldMs,
                ReleaseMs = config.Gate.ReleaseMs,
                FloorDb = config.Gate.FloorDb
            },
            Tier = (uint)config.Tier
        };

        for (var i = 0; i < 5; i++)
        {
            if (config.EqBands != null && i < config.EqBands.Length)
            {
                var b = config.EqBands[i];
                native.EqBands[i] = new DspEqBandNative
                {
                    FreqHz = b.FreqHz,
                    Q = b.Q,
                    GainDb = Math.Clamp(b.GainDb, -12.0f, 12.0f),
                    Enabled = b.Enabled ? (byte)1 : (byte)0
                };
            }
            else
            {
                native.EqBands[i] = new DspEqBandNative { FreqHz = 1000.0f, Q = 1.0f, GainDb = 0.0f, Enabled = 1 };
            }
        }

        _ = NativeEngineSetParams(handle.DangerousGetHandle(), in native);
    }

    public unsafe bool LoadGtcrnModel(string modelPath, out bool fellBackToRnnoise)
    {
        fellBackToRnnoise = true;
        if (string.IsNullOrWhiteSpace(modelPath) || !EnsureEngineCreated())
            return false;

        var handle = _engineHandle;
        if (handle is not { IsInvalid: false })
            return false;

        var utf8 = Encoding.UTF8.GetBytes(modelPath);
        fixed (byte* ptr = utf8)
        {
            var rc = NativeEngineLoadGtcrnModel(handle.DangerousGetHandle(), ptr, (nuint)utf8.Length);
            fellBackToRnnoise = rc != 0;
            return rc == 0;
        }
    }

    public bool TryGetTelemetry(out MicStudioTelemetrySnapshot telemetry)
    {
        var handle = _engineHandle;
        if (handle is not { IsInvalid: false } || NativeEngineGetTelemetry(handle.DangerousGetHandle(), out var raw) != 0)
        {
            telemetry = new MicStudioTelemetrySnapshot(
                0, 48_000, 0, MicStudioEngineTier.Rnnoise, false, -96f, -96f, 0f, 0f,
                new float[32], new float[32]);
            return false;
        }

        var pre = new float[32];
        var post = new float[32];
        for (var i = 0; i < 32; i++)
        {
            pre[i] = raw.PreFftDb[i];
            post[i] = raw.PostFftDb[i];
        }

        telemetry = new MicStudioTelemetrySnapshot(
            raw.InputSampleRateHz,
            raw.OutputSampleRateHz,
            raw.LatencySamples,
            (MicStudioEngineTier)raw.ActiveTier,
            raw.GtcrnModelLoaded != 0,
            raw.InputPeakDbfs,
            raw.OutputPeakDbfs,
            raw.NoiseReductionDb,
            raw.VadProbability,
            pre,
            post);
        return true;
    }

    public bool TryGetStatus(out MicStudioEngineStatus status)
    {
        var handle = _engineHandle;
        if (handle is not { IsInvalid: false } || NativeEngineGetStatus(handle.DangerousGetHandle(), out var raw) != 0)
        {
            status = default;
            return false;
        }

        status = new MicStudioEngineStatus(
            (MicStudioEngineState)raw.EngineState,
            raw.ActiveSampleRateHz,
            (BluetoothMicProfileKind)raw.BtProfileKind,
            raw.SysFxWarningActive != 0,
            raw.HotSwapCount,
            raw.UnderrunCount,
            raw.CaptureActive != 0,
            raw.RenderActive != 0,
            raw.MonitorActive != 0,
            (MicStudioEngineTier)raw.ActiveTier,
            raw.FallbackToRnnoise != 0,
            raw.DefaultRenderIsVirtualCable != 0);
        return true;
    }

    public void Dispose()
    {
        if (_disposed)
            return;
        _disposed = true;
        lock (_lifecycleLock)
        {
            _engineHandle?.Dispose();
            _engineHandle = null;
        }
    }

    private sealed class WasapiEngineSafeHandle : SafeHandleZeroOrMinusOneIsInvalid
    {
        public WasapiEngineSafeHandle(IntPtr preexistingHandle) : base(ownsHandle: true) => SetHandle(preexistingHandle);

        protected override bool ReleaseHandle()
        {
            if (!IsInvalid)
            {
                NativeEngineDestroy(handle);
            }
            return true;
        }
    }

    [InlineArray(5)]
    private struct EqBandArray5 { private DspEqBandNative _e0; }

    [InlineArray(32)]
    private struct SpectrumArray32 { private float _e0; }

    [InlineArray(160)]
    private struct Utf8Buf160 { private byte _e0; }

    [StructLayout(LayoutKind.Sequential)]
    private struct DspEqBandNative
    {
        public float FreqHz;
        public float Q;
        public float GainDb;
        public byte Enabled;
        private byte _p0, _p1, _p2;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DspGateNative
    {
        public byte Enabled;
        public byte VocalCompressorEnabled;
        private byte _p1, _p2;
        public float OpenThresholdDb;
        public float CloseThresholdDb;
        public float HoldMs;
        public float ReleaseMs;
        public float FloorDb;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DspParamsNative
    {
        public uint AbiVersion;
        public byte Bypass;
        public byte MonitorResidual;
        public byte HpfEnabled;
        public byte EqEnabled;
        public float SuppressionStrength;
        public float MakeupGainDb;
        public DspGateNative Gate;
        public EqBandArray5 EqBands;
        public uint Tier;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DspTelemetryNative
    {
        public uint AbiVersion;
        public uint InputSampleRateHz;
        public uint OutputSampleRateHz;
        public uint LatencySamples;
        public uint ActiveTier;
        public byte GtcrnModelLoaded;
        private byte _p0, _p1, _p2;
        public float InputPeakDbfs;
        public float OutputPeakDbfs;
        public float NoiseReductionDb;
        public float VadProbability;
        public SpectrumArray32 PreFftDb;
        public SpectrumArray32 PostFftDb;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WasapiEndpointNative
    {
        public uint AbiVersion;
        public uint Direction;
        public uint SampleRateHz;
        public ushort Channels;
        public byte IsDefault;
        public byte IsGalaxyBuds;
        public byte IsVirtualCable;
        public byte SysFxEnabled;
        public ushort IdLen;
        public ushort NameLen;
        private ushort _pad;
        public Utf8Buf160 IdUtf8;
        public Utf8Buf160 NameUtf8;

        public readonly string DecodeId()
        {
            var len = Math.Min((int)IdLen, 160);
            ReadOnlySpan<byte> span = MemoryMarshal.CreateReadOnlySpan(ref Unsafe.AsRef(in IdUtf8[0]), len);
            return Encoding.UTF8.GetString(span);
        }

        public readonly string DecodeName()
        {
            var len = Math.Min((int)NameLen, 160);
            ReadOnlySpan<byte> span = MemoryMarshal.CreateReadOnlySpan(ref Unsafe.AsRef(in NameUtf8[0]), len);
            return Encoding.UTF8.GetString(span);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WasapiStatusNative
    {
        public uint AbiVersion;
        public uint EngineState;
        public uint ActiveSampleRateHz;
        public uint BtProfileKind;
        public uint HotSwapCount;
        public uint UnderrunCount;
        public uint ActiveTier;
        public byte SysFxWarningActive;
        public byte CaptureActive;
        public byte RenderActive;
        public byte MonitorActive;
        public byte FallbackToRnnoise;
        public byte DefaultRenderIsVirtualCable;
        private byte _p0, _p1;
    }

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_abi_version")]
    private static partial uint NativeGetAbiVersion();

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_enumerate_devices")]
    private static unsafe partial int NativeEnumerateDevices(
        WasapiEndpointNative* outDevices,
        nuint capacity,
        out nuint outCount,
        out byte outDefaultRenderIsVirtual);

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_create")]
    private static partial IntPtr NativeEngineCreate();

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_destroy")]
    private static partial void NativeEngineDestroy(IntPtr handle);

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_start")]
    private static unsafe partial int NativeEngineStart(
        IntPtr handle,
        byte* captureIdUtf8,
        nuint captureIdLen,
        byte* renderIdUtf8,
        nuint renderIdLen,
        byte* monitorIdUtf8,
        nuint monitorIdLen);

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_stop")]
    private static partial int NativeEngineStop(IntPtr handle);

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_set_params")]
    private static partial int NativeEngineSetParams(IntPtr handle, in DspParamsNative parameters);

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_load_gtcrn_model")]
    private static unsafe partial int NativeEngineLoadGtcrnModel(IntPtr handle, byte* modelPathUtf8, nuint pathLen);

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_get_telemetry")]
    private static partial int NativeEngineGetTelemetry(IntPtr handle, out DspTelemetryNative snapshot);

    [LibraryImport(LibraryName, EntryPoint = "buds_wasapi_engine_get_status")]
    private static partial int NativeEngineGetStatus(IntPtr handle, out WasapiStatusNative status);
}
