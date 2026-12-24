using System;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace GalaxyBudsClient.Interop;

internal sealed class BudsDspSafeHandle : SafeHandleZeroOrMinusOneIsInvalid
{
    public BudsDspSafeHandle(IntPtr preexistingHandle) : base(ownsHandle: true)
    {
        SetHandle(preexistingHandle);
    }

    protected override bool ReleaseHandle()
    {
        if (!IsInvalid)
        {
            BudsDspNative.Destroy(handle);
        }
        return true;
    }
}

/// <summary>
/// Safe managed controller for a native `buds_mic_dsp` pipeline handle.
/// Validates ABI compatibility on construction and disposes native memory deterministically.
/// </summary>
public sealed class BudsDspSession : IDisposable
{
    private readonly BudsDspSafeHandle _handle;
    private bool _disposed;

    public uint InputSampleRateHz { get; private set; }
    public uint OutputSampleRateHz { get; }
    public BudsDspTier Tier { get; private set; }

    public BudsDspSession(uint inputSampleRateHz, uint outputSampleRateHz = 48_000, BudsDspTier tier = BudsDspTier.Rnnoise)
    {
        BudsDspNative.EnsureResolverRegistered();

        var nativeAbi = BudsDspNative.GetAbiVersion();
        if (nativeAbi != BudsDspNative.ExpectedAbiVersion)
        {
            throw new InvalidOperationException(
                $"Native buds_mic_dsp ABI version mismatch: expected {BudsDspNative.ExpectedAbiVersion}, got {nativeAbi}.");
        }

        var raw = BudsDspNative.Create(inputSampleRateHz, outputSampleRateHz, (uint)tier);
        if (raw == IntPtr.Zero)
        {
            throw new ArgumentException(
                $"Failed to create native DSP pipeline for {inputSampleRateHz}->{outputSampleRateHz} Hz ({tier}).");
        }

        _handle = new BudsDspSafeHandle(raw);
        InputSampleRateHz = inputSampleRateHz;
        OutputSampleRateHz = outputSampleRateHz;
        Tier = tier;
    }

    public static uint NativeAbiVersion
    {
        get
        {
            BudsDspNative.EnsureResolverRegistered();
            return BudsDspNative.GetAbiVersion();
        }
    }

    public uint LatencySamples
    {
        get
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            return BudsDspNative.GetLatencySamples(_handle.DangerousGetHandle());
        }
    }

    public float LatencyMs => (LatencySamples * 1000.0f) / OutputSampleRateHz;

    public BudsDspStatus UpdateParams(in BudsDspParams parameters)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        return (BudsDspStatus)BudsDspNative.SetParams(_handle.DangerousGetHandle(), in parameters);
    }

    public BudsDspStatus TryGetTelemetry(out BudsDspTelemetry telemetry)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        return (BudsDspStatus)BudsDspNative.GetTelemetry(_handle.DangerousGetHandle(), out telemetry);
    }

    public BudsDspStatus Reset()
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        return (BudsDspStatus)BudsDspNative.Reset(_handle.DangerousGetHandle());
    }

    public BudsDspStatus Reconfigure(uint inputSampleRateHz, BudsDspTier tier)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        var status = (BudsDspStatus)BudsDspNative.Reconfigure(_handle.DangerousGetHandle(), inputSampleRateHz, (uint)tier);
        if (status >= BudsDspStatus.Ok)
        {
            InputSampleRateHz = inputSampleRateHz;
            Tier = status == BudsDspStatus.FallbackToRnnoise ? BudsDspTier.Rnnoise : tier;
        }
        return status;
    }

    public unsafe BudsDspStatus LoadGtcrnModel(string modelPath)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (string.IsNullOrWhiteSpace(modelPath))
            return BudsDspStatus.InvalidArgument;

        var utf8 = Encoding.UTF8.GetBytes(modelPath);
        fixed (byte* ptr = utf8)
        {
            var status = (BudsDspStatus)BudsDspNative.LoadGtcrnModel(_handle.DangerousGetHandle(), ptr, (nuint)utf8.Length);
            if (status == BudsDspStatus.Ok)
                Tier = BudsDspTier.Gtcrn;
            else if (status == BudsDspStatus.FallbackToRnnoise)
                Tier = BudsDspTier.Rnnoise;
            return status;
        }
    }

    public unsafe BudsDspStatus LoadDfn3Model(string modelPath)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (string.IsNullOrWhiteSpace(modelPath))
            return BudsDspStatus.InvalidArgument;

        var utf8 = Encoding.UTF8.GetBytes(modelPath);
        fixed (byte* ptr = utf8)
        {
            var status = (BudsDspStatus)BudsDspNative.LoadDfn3Model(_handle.DangerousGetHandle(), ptr, (nuint)utf8.Length);
            if (status == BudsDspStatus.Ok)
                Tier = BudsDspTier.DeepFilterNet3Ll;
            else if (status == BudsDspStatus.FallbackToRnnoise)
                Tier = BudsDspTier.Rnnoise;
            return status;
        }
    }

    /// <summary>
    /// Offline-only i16 processing helper for automated verification tests and JNI parity.
    /// </summary>
    internal unsafe BudsDspStatus ProcessOfflineI16(ReadOnlySpan<short> input, Span<short> output, out int written)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        written = 0;
        if (input.IsEmpty || output.IsEmpty)
            return BudsDspStatus.Ok;

        fixed (short* inPtr = input)
        fixed (short* outPtr = output)
        {
            var status = (BudsDspStatus)BudsDspNative.ProcessI16(
                _handle.DangerousGetHandle(),
                inPtr,
                (nuint)input.Length,
                outPtr,
                (nuint)output.Length,
                out var nativeWritten);
            written = (int)nativeWritten;
            return status;
        }
    }

    /// <summary>
    /// Offline-only processing helper for automated verification tests and Tier-0 file export.
    /// </summary>
    internal unsafe BudsDspStatus ProcessOffline(ReadOnlySpan<float> input, Span<float> output, out int written)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        written = 0;
        if (input.IsEmpty || output.IsEmpty)
            return BudsDspStatus.Ok;

        fixed (float* inPtr = input)
        fixed (float* outPtr = output)
        {
            var status = (BudsDspStatus)BudsDspNative.ProcessOfflineF32(
                _handle.DangerousGetHandle(),
                inPtr,
                (nuint)input.Length,
                outPtr,
                (nuint)output.Length,
                out var nativeWritten);
            written = (int)nativeWritten;
            return status;
        }
    }

    public void Dispose()
    {
        if (_disposed)
            return;
        _disposed = true;
        _handle.Dispose();
    }
}
