using System;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace GalaxyBudsClient.Interop;

public enum BudsDspTier : uint
{
    Rnnoise = 0,
    Gtcrn = 1,
    DeepFilterNet3Ll = 2
}

public enum BudsDspStatus : int
{
    Ok = 0,
    FallbackToRnnoise = 1,
    NullPointer = -1,
    AbiMismatch = -2,
    InvalidArgument = -3,
    ModelLoadFailed = -4,
    NativePanic = -99
}

[StructLayout(LayoutKind.Sequential)]
public struct BudsDspEqBand
{
    public float FreqHz;
    public float Q;
    public float GainDb;
    public byte Enabled;
    private byte _pad0;
    private byte _pad1;
    private byte _pad2;

    public static BudsDspEqBand Create(float freqHz, float q, float gainDb, bool enabled = true) => new()
    {
        FreqHz = freqHz,
        Q = q,
        GainDb = gainDb,
        Enabled = enabled ? (byte)1 : (byte)0
    };
}

[InlineArray(5)]
public struct BudsDspEqBandArray5
{
    private BudsDspEqBand _element0;
}

[InlineArray(32)]
public struct BudsDspSpectrumArray32
{
    private float _element0;
}

[StructLayout(LayoutKind.Sequential)]
public struct BudsDspGateParams
{
    public byte Enabled;
    private byte _pad0;
    private byte _pad1;
    private byte _pad2;
    public float OpenThresholdDb;
    public float CloseThresholdDb;
    public float HoldMs;
    public float ReleaseMs;
    public float FloorDb;

    public static BudsDspGateParams Default => new()
    {
        Enabled = 0,
        OpenThresholdDb = -42.0f,
        CloseThresholdDb = -48.0f,
        HoldMs = 80.0f,
        ReleaseMs = 120.0f,
        FloorDb = -40.0f
    };
}

[StructLayout(LayoutKind.Sequential)]
public struct BudsDspParams
{
    public uint AbiVersion;
    public byte Bypass;
    public byte MonitorResidual;
    public byte HpfEnabled;
    public byte EqEnabled;
    public float SuppressionStrength;
    public float MakeupGainDb;
    public BudsDspGateParams Gate;
    public BudsDspEqBandArray5 EqBands;
    public uint Tier;

    public static BudsDspParams CreateDefault(BudsDspTier tier = BudsDspTier.Rnnoise)
    {
        var p = new BudsDspParams
        {
            AbiVersion = BudsDspNative.ExpectedAbiVersion,
            Bypass = 0,
            MonitorResidual = 0,
            HpfEnabled = 1,
            EqEnabled = 0,
            SuppressionStrength = 0.5f,
            MakeupGainDb = 0.0f,
            Gate = BudsDspGateParams.Default,
            Tier = (uint)tier
        };
        p.EqBands[0] = BudsDspEqBand.Create(100.0f, 0.707f, 0.0f);
        p.EqBands[1] = BudsDspEqBand.Create(300.0f, 1.0f, 0.0f);
        p.EqBands[2] = BudsDspEqBand.Create(1000.0f, 1.0f, 0.0f);
        p.EqBands[3] = BudsDspEqBand.Create(3000.0f, 1.0f, 0.0f);
        p.EqBands[4] = BudsDspEqBand.Create(8000.0f, 0.707f, 0.0f);
        return p;
    }
}

[StructLayout(LayoutKind.Sequential)]
public struct BudsDspTelemetry
{
    public uint AbiVersion;
    public uint InputSampleRateHz;
    public uint OutputSampleRateHz;
    public uint LatencySamples;
    public uint ActiveTier;
    public byte GtcrnModelLoaded;
    private byte _pad0;
    private byte _pad1;
    private byte _pad2;
    public float InputPeakDbfs;
    public float OutputPeakDbfs;
    public float NoiseReductionDb;
    public float VadProbability;
    public BudsDspSpectrumArray32 PreFftDb;
    public BudsDspSpectrumArray32 PostFftDb;
}

/// <summary>
/// Zero-allocation .NET 11 [LibraryImport] P/Invoke bindings for the shared Rust `buds_mic_dsp` library.
/// PCM audio NEVER crosses this boundary during live streaming; only lifecycle, control structs,
/// and 30 Hz telemetry snapshots are exchanged.
/// </summary>
internal static partial class BudsDspNative
{
    public const string LibraryName = "buds_mic_dsp";
    public const uint ExpectedAbiVersion = 1;

    private static int _resolverRegistered;

    static BudsDspNative()
    {
        EnsureResolverRegistered();
    }

    internal static void EnsureResolverRegistered()
    {
        if (System.Threading.Interlocked.Exchange(ref _resolverRegistered, 1) == 0)
        {
            NativeLibrary.SetDllImportResolver(typeof(BudsDspNative).Assembly, ResolveNativeLibrary);
        }
    }

    private static IntPtr ResolveNativeLibrary(string libraryName, Assembly assembly, DllImportSearchPath? searchPath)
    {
        if (!string.Equals(libraryName, LibraryName, StringComparison.Ordinal))
            return IntPtr.Zero;

        if (NativeLibrary.TryLoad(libraryName, assembly, searchPath, out var defaultHandle))
            return defaultHandle;

        var baseDir = AppContext.BaseDirectory;
        var (rid, fileName) = GetPlatformLibraryCandidate();

        string[] candidates =
        [
            Path.Combine(baseDir, "runtimes", rid, "native", fileName),
            Path.Combine(baseDir, fileName)
        ];

        foreach (var path in candidates)
        {
            if (File.Exists(path) && NativeLibrary.TryLoad(path, out var handle))
                return handle;
        }

        return IntPtr.Zero;
    }

    private static (string Rid, string FileName) GetPlatformLibraryCandidate()
    {
        if (OperatingSystem.IsWindows())
        {
            var arch = RuntimeInformation.ProcessArchitecture == Architecture.Arm64 ? "win-arm64" : "win-x64";
            return (arch, "buds_mic_dsp.dll");
        }
        if (OperatingSystem.IsAndroid())
        {
            var arch = RuntimeInformation.ProcessArchitecture == Architecture.Arm ? "android-arm" : "android-arm64";
            return (arch, "libbuds_mic_dsp.so");
        }
        if (OperatingSystem.IsMacOS())
        {
            var arch = RuntimeInformation.ProcessArchitecture == Architecture.Arm64 ? "osx-arm64" : "osx-x64";
            return (arch, "libbuds_mic_dsp.dylib");
        }
        return ("linux-x64", "libbuds_mic_dsp.so");
    }

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_abi_version")]
    internal static partial uint GetAbiVersion();

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_create")]
    internal static partial IntPtr Create(uint inputSampleRateHz, uint outputSampleRateHz, uint tier);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_destroy")]
    internal static partial void Destroy(IntPtr handle);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_set_params")]
    internal static partial int SetParams(IntPtr handle, in BudsDspParams parameters);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_get_telemetry")]
    internal static partial int GetTelemetry(IntPtr handle, out BudsDspTelemetry telemetry);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_get_latency_samples")]
    internal static partial uint GetLatencySamples(IntPtr handle);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_reset")]
    internal static partial int Reset(IntPtr handle);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_reconfigure")]
    internal static partial int Reconfigure(IntPtr handle, uint inputSampleRateHz, uint engineTier);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_load_gtcrn_model")]
    internal static unsafe partial int LoadGtcrnModel(IntPtr handle, byte* pathUtf8, nuint pathLen);

    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_load_dfn3_model")]
    internal static unsafe partial int LoadDfn3Model(IntPtr handle, byte* pathUtf8, nuint pathLen);

    /// <summary>
    /// Zero-allocation i16 PCM entrypoint (Android ENCODING_PCM_16BIT JNI parity & offline tests).
    /// Live streaming keeps PCM strictly inside native threads.
    /// </summary>
    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_process_i16")]
    internal static unsafe partial int ProcessI16(
        IntPtr handle,
        short* input,
        nuint inputLen,
        short* output,
        nuint outputCap,
        out nuint outWritten);

    /// <summary>
    /// Offline-only test/export entrypoint. Live audio streaming keeps PCM strictly inside native threads.
    /// </summary>
    [LibraryImport(LibraryName, EntryPoint = "buds_dsp_process_offline_f32")]
    internal static unsafe partial int ProcessOfflineF32(
        IntPtr handle,
        float* input,
        nuint inputLen,
        float* output,
        nuint outputCap,
        out nuint outWritten);
}
