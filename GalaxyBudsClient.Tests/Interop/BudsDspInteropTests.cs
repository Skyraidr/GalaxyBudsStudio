using System.Runtime.CompilerServices;
using FluentAssertions;
using GalaxyBudsClient.Interop;

namespace GalaxyBudsClient.Tests.Interop;

[TestFixture]
public class BudsDspInteropTests
{
    [Test]
    public void StructSizes_MatchRustReprCAbiContractExactly()
    {
        Unsafe.SizeOf<BudsDspEqBand>().Should().Be(16);
        Unsafe.SizeOf<BudsDspGateParams>().Should().Be(24);
        Unsafe.SizeOf<BudsDspParams>().Should().Be(124);
        Unsafe.SizeOf<BudsDspTelemetry>().Should().Be(296);
        Unsafe.SizeOf<BudsWasapiEndpoint>().Should().Be(344);
        Unsafe.SizeOf<BudsWasapiStatus>().Should().Be(36);
    }

    [Test]
    public void LibraryImport_LoadsNativeDll_ValidatesAbi_AndRunsRnnoiseEndToEnd()
    {
        BudsDspSession.NativeAbiVersion.Should().Be(2u);

        using var session = new BudsDspSession(48_000, 48_000, BudsDspTier.Rnnoise);
        session.LatencySamples.Should().Be(480u);
        session.LatencyMs.Should().BeLessThan(22.0f);

        // Push updated control params (50% suppression, 5-band EQ enabled, gate enabled)
        var p = BudsDspParams.CreateDefault(BudsDspTier.Rnnoise);
        p.SuppressionStrength = 0.5f;
        p.EqEnabled = 1;
        p.EqBands[2] = BudsDspEqBand.Create(1000.0f, 1.0f, 2.0f);
        p.Gate.Enabled = 1;
        session.UpdateParams(in p).Should().Be(BudsDspStatus.Ok);

        // Reject mismatched ABI version cleanly
        var badAbi = p;
        badAbi.AbiVersion = 999;
        session.UpdateParams(in badAbi).Should().Be(BudsDspStatus.AbiMismatch);

        // Run 40 ms offline test signal (4 x 480 samples) and verify telemetry polling
        var input = new float[480 * 4];
        for (var i = 0; i < input.Length; i++)
        {
            input[i] = 0.25f * MathF.Sin(2.0f * MathF.PI * 440.0f * i / 48_000.0f);
        }
        var output = new float[input.Length];
        session.ProcessOffline(input, output, out var written).Should().Be(BudsDspStatus.Ok);
        written.Should().Be(input.Length);

        session.TryGetTelemetry(out var telemetry).Should().Be(BudsDspStatus.Ok);
        telemetry.AbiVersion.Should().Be(2u);
        telemetry.InputSampleRateHz.Should().Be(48_000u);
        telemetry.OutputSampleRateHz.Should().Be(48_000u);
        telemetry.LatencySamples.Should().Be(480u);
        telemetry.InputPeakDbfs.Should().BeGreaterThan(-25.0f);
        telemetry.OutputPeakDbfs.Should().BeGreaterThan(-40.0f);

        session.Reset().Should().Be(BudsDspStatus.Ok);
    }

    [Test]
    public void LibraryImport_ReconfigureAndProcessI16_HandlesHotSwapAndFallbacks()
    {
        using var session = new BudsDspSession(16_000, 48_000, BudsDspTier.Gtcrn);
        session.LatencySamples.Should().BeGreaterThan(0u);

        // Missing GTCRN model falls back cleanly to Tier 1 RNNoise with explicit non-fatal status
        session.LoadGtcrnModel("does_not_exist_gtcrn.onnx").Should().Be(BudsDspStatus.FallbackToRnnoise);
        session.Tier.Should().Be(BudsDspTier.Rnnoise);

        // Tier 3 DFN3 external model hook also falls back cleanly to Tier 1 RNNoise
        session.LoadDfn3Model("does_not_exist_dfn3_ll.tar.gz").Should().Be(BudsDspStatus.FallbackToRnnoise);
        session.Tier.Should().Be(BudsDspTier.Rnnoise);

        // Reconfigure across BT HFP 16 kHz -> LE Audio 32 kHz -> 48 kHz
        session.Reconfigure(32_000, BudsDspTier.Rnnoise).Should().Be(BudsDspStatus.Ok);
        session.InputSampleRateHz.Should().Be(32_000u);

        session.Reconfigure(16_000, BudsDspTier.Gtcrn).Should().Be(BudsDspStatus.FallbackToRnnoise);
        session.InputSampleRateHz.Should().Be(16_000u);
        session.Tier.Should().Be(BudsDspTier.Rnnoise);

        session.Reconfigure(48_000, BudsDspTier.Rnnoise).Should().Be(BudsDspStatus.Ok);
        session.LatencySamples.Should().Be(480u);

        // Verify zero-alloc i16 PCM processing round-trip
        var inputI16 = new short[480 * 4];
        for (var i = 0; i < inputI16.Length; i++)
        {
            inputI16[i] = (short)(MathF.Sin(2.0f * MathF.PI * 520.0f * i / 48_000.0f) * 10_000.0f);
        }
        var outputI16 = new short[inputI16.Length];
        session.ProcessOfflineI16(inputI16, outputI16, out var writtenI16).Should().Be(BudsDspStatus.Ok);
        writtenI16.Should().Be(inputI16.Length);

        session.TryGetTelemetry(out var telemetry).Should().Be(BudsDspStatus.Ok);
        telemetry.InputSampleRateHz.Should().Be(48_000u);
        telemetry.OutputSampleRateHz.Should().Be(48_000u);
        telemetry.ActiveTier.Should().Be((uint)BudsDspTier.Rnnoise);
        telemetry.GtcrnModelLoaded.Should().Be(0);
        telemetry.InputPeakDbfs.Should().BeGreaterThan(-20.0f);
    }

    [Test]
    public void LibraryImport_WasapiEngine_EnumeratesAndReportsInitialStoppedStatus()
    {
        if (!OperatingSystem.IsWindows())
            Assert.Ignore("Windows WASAPI exports only apply on Windows.");

        var endpoints = new BudsWasapiEndpoint[32];
        BudsDspNative.TryEnumerateWasapiDevices(endpoints, out _, out _)
            .Should().Be(BudsDspStatus.Ok);

        var raw = BudsDspNative.WasapiEngineCreate();
        raw.Should().NotBe(IntPtr.Zero);
        using var handle = new BudsWasapiEngineSafeHandle(raw);

        ((BudsDspStatus)BudsDspNative.WasapiEngineGetStatus(handle.DangerousGetHandle(), out var status))
            .Should().Be(BudsDspStatus.Ok);
        status.AbiVersion.Should().Be(2u);
        status.EngineState.Should().Be(0u); // Stopped

        var p = BudsDspParams.CreateDefault(BudsDspTier.Rnnoise);
        ((BudsDspStatus)BudsDspNative.WasapiEngineSetParams(handle.DangerousGetHandle(), in p))
            .Should().Be(BudsDspStatus.Ok);

        ((BudsDspStatus)BudsDspNative.WasapiEngineGetTelemetry(handle.DangerousGetHandle(), out var tel))
            .Should().Be(BudsDspStatus.Ok);
        tel.AbiVersion.Should().Be(2u);

        ((BudsDspStatus)BudsDspNative.WasapiEngineStop(handle.DangerousGetHandle()))
            .Should().Be(BudsDspStatus.Ok);
    }
}
