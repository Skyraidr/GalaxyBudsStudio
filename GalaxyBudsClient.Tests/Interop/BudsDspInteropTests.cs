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
    }

    [Test]
    public void LibraryImport_LoadsNativeDll_ValidatesAbi_AndRunsRnnoiseEndToEnd()
    {
        BudsDspSession.NativeAbiVersion.Should().Be(1u);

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
        telemetry.AbiVersion.Should().Be(1u);
        telemetry.InputSampleRateHz.Should().Be(48_000u);
        telemetry.OutputSampleRateHz.Should().Be(48_000u);
        telemetry.LatencySamples.Should().Be(480u);
        telemetry.InputPeakDbfs.Should().BeGreaterThan(-25.0f);
        telemetry.OutputPeakDbfs.Should().BeGreaterThan(-40.0f);

        session.Reset().Should().Be(BudsDspStatus.Ok);
    }

    [Test]
    public void LibraryImport_GtcrnTier_Handles16kTo48kAndMissingModelGracefully()
    {
        using var session = new BudsDspSession(16_000, 48_000, BudsDspTier.Gtcrn);
        session.LatencySamples.Should().BeGreaterThan(0u);
        session.LoadGtcrnModel("does_not_exist_gtcrn.onnx").Should().Be(BudsDspStatus.ModelLoadFailed);

        session.TryGetTelemetry(out var telemetry).Should().Be(BudsDspStatus.Ok);
        telemetry.InputSampleRateHz.Should().Be(16_000u);
        telemetry.OutputSampleRateHz.Should().Be(48_000u);
        telemetry.GtcrnModelLoaded.Should().Be(0);
    }
}
