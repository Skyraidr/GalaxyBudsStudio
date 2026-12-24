using System.Text;
using FluentAssertions;
using GalaxyBudsClient.Message;
using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Model.Firmware;

namespace GalaxyBudsClient.Tests.Buds4Pro;

[TestFixture]
public class FirmwareModelGuardTests
{
    private static FirmwareBinary BuildSyntheticFirmware(string buildName, string? embeddedModelMarker)
    {
        var payloadBytes = embeddedModelMarker is null
            ? Encoding.ASCII.GetBytes("GENERIC_FW_PAYLOAD_NO_MODEL_MARKER")
            : Encoding.ASCII.GetBytes($"HEADER_{embeddedModelMarker}_PAYLOAD");

        // Header: Magic (4) + TotalSize (4) + SegmentsCount (4) + 1 SegmentEntry (16) = 28 bytes
        const int headerSize = 28;
        var totalSize = headerSize + payloadBytes.Length + 4; // +4 trailing CRC32

        using var ms = new MemoryStream(totalSize);
        using var writer = new BinaryWriter(ms);
        writer.Write((uint)FirmwareBinary.FotaBinMagic);
        writer.Write(totalSize);
        writer.Write(1); // 1 segment
        // Segment entry: Id, Crc32, Position, Size
        writer.Write(0);
        writer.Write(0x12345678);
        writer.Write(headerSize);
        writer.Write(payloadBytes.Length);
        writer.Write(payloadBytes);
        writer.Write(0x0BADF00D);

        return new FirmwareBinary(ms.ToArray(), buildName, fullAnalysis: false);
    }

    [Test]
    public void NullDetectedModel_FailsClosed()
    {
        var binary = BuildSyntheticFirmware("R640XXU0AZD2", embeddedModelMarker: null);
        binary.DetectedModel.Should().BeNull();

        var error = FirmwareTransferManager.ValidateBinaryForModel(binary, Models.Buds4Pro);

        error.Should().NotBeNull();
        error!.ErrorCode.Should().Be(FirmwareTransferException.ErrorCodes.VerifyFail);
    }

    [Test]
    public void CrossModelBinary_IsRejected()
    {
        var binary = BuildSyntheticFirmware("R640XXU0AZD2", embeddedModelMarker: "SM-R630");
        binary.DetectedModel.Should().Be(Models.Buds3Pro);

        var error = FirmwareTransferManager.ValidateBinaryForModel(binary, Models.Buds4Pro);

        error.Should().NotBeNull();
        error!.ErrorCode.Should().Be(FirmwareTransferException.ErrorCodes.VerifyFail);
    }

    [TestCase("R630XXU0AZG2")]
    [TestCase("R540XXU0AZK2")]
    [TestCase("custom_firmware.bin")]
    [TestCase("")]
    public void Buds4ProBinary_WithoutStrictR640XXU0Prefix_IsRejected(string buildName)
    {
        var binary = BuildSyntheticFirmware(buildName, embeddedModelMarker: "SM-R640");
        binary.DetectedModel.Should().Be(Models.Buds4Pro);

        var error = FirmwareTransferManager.ValidateBinaryForModel(binary, Models.Buds4Pro);

        error.Should().NotBeNull();
        error!.ErrorCode.Should().Be(FirmwareTransferException.ErrorCodes.VerifyFail);
    }

    [TestCase("R640XXU0AZD2")]
    [TestCase("R640XXU0AZD2.bin")]
    [TestCase("r640xxu0aze1")]
    public void Buds4ProBinary_WithValidR640XXU0Prefix_IsAccepted(string buildName)
    {
        var binary = BuildSyntheticFirmware(buildName, embeddedModelMarker: "SM-R640");
        binary.DetectedModel.Should().Be(Models.Buds4Pro);

        var error = FirmwareTransferManager.ValidateBinaryForModel(binary, Models.Buds4Pro);

        error.Should().BeNull();
    }
}
