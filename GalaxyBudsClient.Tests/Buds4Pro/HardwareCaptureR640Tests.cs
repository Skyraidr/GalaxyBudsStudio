using System;
using FluentAssertions;
using GalaxyBudsClient.Interface.ViewModels.Pages;
using GalaxyBudsClient.Message;
using GalaxyBudsClient.Message.Decoder;
using GalaxyBudsClient.Message.Parameter;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;

namespace GalaxyBudsClient.Tests.Buds4Pro;

/// <summary>
/// Regression fixtures captured live from physical Galaxy Buds4 Pro (SM-R640, firmware R640XXU0AZK3).
/// </summary>
[TestFixture]
public class HardwareCaptureR640Tests
{
    // Exact 56-byte 0x69 (CUSTOM_EQUALIZE_RECV) payload captured from SM-R640 R640XXU0AZK3.
    private static readonly byte[] LiveCustomEqPayload56 =
    [
        0x06, 0x09,
        0x05, 0x05, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01, 0x03, 0x04, 0x02, 0x00, 0x00, 0x00, 0xFD, 0xFB,
        0x02, 0x03, 0x03, 0x00, 0xFF, 0x01, 0x03, 0x05, 0x05,
        0xFB, 0xFD, 0xFF, 0xFF, 0x00, 0x03, 0x02, 0x00, 0x00,
        0xFF, 0xFF, 0x00, 0x00, 0x01, 0x01, 0x03, 0x05, 0x05,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00
    ];

    // Exact 66-byte Rev 5 0x61 (EXTENDED_STATUS_UPDATED) payload captured from SM-R640 R640XXU0AZK3.
    private static readonly byte[] LiveEsuRev5Payload66 =
    [
        0x05, 0x0D, 0x5E, 0x5C, 0x01, 0x00, 0x12, 0x00, 0x01, 0x00,
        0xFF, 0x56, 0x02, 0x00, 0x67, 0x01, 0x67, 0x01, 0x02, 0x00,
        0x04, 0x99, 0x00, 0x04, 0x04, 0x10, 0x00, 0x00, 0x00, 0x00,
        0x11, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01,
        0x00, 0x00, 0x00, 0xFF, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x00
    ];

    [Test]
    public void LiveCapture_0x69_CustomEqualizerTable_Decodes56BytesAtOffset47()
    {
        LiveCustomEqPayload56.Length.Should().Be(56);

        var msg = new SppMessage(MsgIds.CUSTOM_EQUALIZE_RECV, MsgTypes.Request,
            (byte[])LiveCustomEqPayload56.Clone(), Models.Buds4Pro);
        var decoder = msg.CreateDecoder().Should().BeOfType<CustomEqualizerDataDecoder>().Subject;

        decoder.PresetCount.Should().Be(6);
        decoder.BandCount.Should().Be(9);
        decoder.CustomBands.Should().Equal(0, 0, 0, 0, 0, 0, 0, 0, 0);
        decoder.HasNonZeroCustomBands.Should().BeFalse();

        // Syncing an all-zero read-back must NOT wipe existing local saved bands.
        var device = new Device
        {
            Model = Models.Buds4Pro,
            CustomEqualizerEnabled = true,
            CustomEqualizerBands = [2, 1, 0, -1, 0, 1, 2, 3, 1]
        };
        App.SyncEarbudCustomBandsToDevice(decoder, device).Should().BeFalse();
        device.CustomEqualizerBands.Should().Equal(2, 1, 0, -1, 0, 1, 2, 3, 1);

        // Non-zero Wearable custom curve placed at verified offset 47..55 must sync into Device.
        var withWearableCurve = (byte[])LiveCustomEqPayload56.Clone();
        sbyte[] wearableCurve = [4, 2, 0, -2, -1, 1, 3, 4, 2];
        for (var i = 0; i < 9; i++)
            withWearableCurve[47 + i] = unchecked((byte)wearableCurve[i]);

        var wearableMsg = new SppMessage(MsgIds.CUSTOM_EQUALIZE_RECV, MsgTypes.Request,
            withWearableCurve, Models.Buds4Pro);
        var wearableDecoder = wearableMsg.CreateDecoder().Should().BeOfType<CustomEqualizerDataDecoder>().Subject;

        wearableDecoder.HasNonZeroCustomBands.Should().BeTrue();
        wearableDecoder.CustomBands.Should().Equal(wearableCurve);

        device.CustomEqualizerSlots = [new int[9], new int[9], new int[9]];
        device.CustomEqualizerActiveSlot = 1;
        App.SyncEarbudCustomBandsToDevice(wearableDecoder, device).Should().BeTrue();
        device.CustomEqualizerEnabled.Should().BeTrue();
        device.CustomEqualizerBands.Should().Equal(4, 2, 0, -2, -1, 1, 3, 4, 2);
        device.CustomEqualizerSlots[1].Should().Equal(4, 2, 0, -2, -1, 1, 3, 4, 2);
    }

    [Test]
    public void LiveCapture_0x93_PinchHoldLeftAndRight_DecodesExactTwoBytePayloads()
    {
        var leftMsg = new SppMessage(MsgIds.SET_TOUCHPAD_OTHER_OPTION, MsgTypes.Response,
            [0x01, 0x00], Models.Buds4Pro);
        var leftDecoder = leftMsg.CreateDecoder();
        leftDecoder.Should().NotBeNull();
        leftDecoder!.ToStringMap()["OptionType"].Should().Be(TouchOptions.OtherL.ToString());

        var rightMsg = new SppMessage(MsgIds.SET_TOUCHPAD_OTHER_OPTION, MsgTypes.Response,
            [0x00, 0x00], Models.Buds4Pro);
        var rightDecoder = rightMsg.CreateDecoder();
        rightDecoder.Should().NotBeNull();
        rightDecoder!.ToStringMap()["OptionType"].Should().Be(TouchOptions.OtherR.ToString());
    }

    [TestCase(new byte[] { 0xDE, 0x01 }, (byte)1)]
    [TestCase(new byte[] { 0xDE, 0x00 }, (byte)0)]
    public void LiveCapture_0x42_AckForSirenDetect0xDE_DecodesCleanly(byte[] ackPayload, byte expected)
    {
        var msg = new SppMessage(MsgIds.UNIVERSAL_MSG_ID_ACKNOWLEDGEMENT, MsgTypes.Response,
            ackPayload, Models.Buds4Pro);
        var ack = msg.CreateDecoder().Should().BeOfType<AcknowledgementDecoder>().Subject;

        ack.Id.Should().Be(MsgIds.UASC_SIREN_DETECT);
        ack.RawParameters.Should().Equal(expected);
        ack.Parameters.Should().BeOfType<SimpleAckParameter>()
            .Which.Value.Should().Be(expected);
    }

    [TestCase(new byte[] { 0x7C, 0x01, 0x00 }, true, false)]
    [TestCase(new byte[] { 0x7C, 0x01, 0x01 }, true, true)]
    [TestCase(new byte[] { 0x7C, 0x00, 0x00 }, false, false)]
    public void LiveCapture_0x42_AckForSpatialAudio0x7C_DecodesAndDispatchesUpdate(
        byte[] ackPayload, bool expected360, bool expectedHeadTracking)
    {
        var msg = new SppMessage(MsgIds.UNIVERSAL_MSG_ID_ACKNOWLEDGEMENT, MsgTypes.Response,
            ackPayload, Models.Buds4Pro);
        var ack = msg.CreateDecoder().Should().BeOfType<AcknowledgementDecoder>().Subject;

        ack.Id.Should().Be(MsgIds.SET_SPATIAL_AUDIO);
        ack.RawParameters.Should().Equal(ackPayload[1], ackPayload[2]);

        var receiver = new SppMessageReceiver();
        (bool SpatialAudio, bool HeadTracking)? observed = null;
        receiver.SpatialAudioUpdated += (_, state) => observed = state;
        receiver.DispatchEventByMessage(msg, ack);

        observed.Should().Be((expected360, expectedHeadTracking));
    }

    [Test]
    public void OnboardSpatialAudioPayload_MatchesSmR640TwoByteProtocolAndForcesHeadTrackingOffWhen360Disabled()
    {
        AdvancedPageViewModel.BuildSpatialAudioPayload(Models.Buds4Pro, true, false).Should().Equal(0x01, 0x00);
        AdvancedPageViewModel.BuildSpatialAudioPayload(Models.Buds4Pro, true, true).Should().Equal(0x01, 0x01);
        AdvancedPageViewModel.BuildSpatialAudioPayload(Models.Buds4Pro, false, true).Should().Equal(0x00, 0x00);
        AdvancedPageViewModel.BuildSpatialAudioPayload(Models.Buds4Pro, false, false).Should().Equal(0x00, 0x00);
        AdvancedPageViewModel.BuildSpatialAudioPayload(Models.Buds3Pro, true, false).Should().Equal(0x01);
    }

    [Test]
    public void LiveCapture_0x61_Rev5_66ByteExtendedStatusUpdate_DecodesWithoutExceptions()
    {
        LiveEsuRev5Payload66.Length.Should().Be(66);

        var msg = new SppMessage(MsgIds.EXTENDED_STATUS_UPDATED, MsgTypes.Request,
            (byte[])LiveEsuRev5Payload66.Clone(), Models.Buds4Pro);
        var act = () => msg.CreateDecoder();

        var esu = act.Should().NotThrow().Subject.Should().BeOfType<ExtendedStatusUpdateDecoder>().Subject;

        esu.Revision.Should().Be(5);
        esu.EarType.Should().Be(13);
        esu.BatteryL.Should().Be(94);
        esu.BatteryR.Should().Be(92);
        esu.IsCoupled.Should().BeTrue();
        esu.EqualizerMode.Should().Be(0);
        esu.NoiseControlMode.Should().Be(NoiseControlModes.AmbientSound);
        esu.AmbientSoundVolume.Should().Be(4);
        esu.NoiseReductionLevel.Should().Be(4);
        esu.SpatialAudio.Should().BeFalse();
        esu.SpatialAudioHeadTracking.Should().BeFalse();
        esu.SirenDetect.Should().BeFalse();
        esu.AdaptSoundEnabled.Should().BeFalse();
        esu.HotCommandVersion.Should().Be("1.1.0");
        esu.LoudSoundReductionEnabled.Should().BeFalse();
        esu.AdaptiveResponseLevel.Should().Be(1);
    }

    [Test]
    public void Issue720PartB_ConnectWithCustomMode7_Queries0x69BeforeAnyWrite()
    {
        var customStatus = new ExtendedStatusUpdateDecoder
        {
            TargetModel = Models.Buds4Pro,
            EqualizerMode = 7
        };
        var flatStatus = new ExtendedStatusUpdateDecoder
        {
            TargetModel = Models.Buds4Pro,
            EqualizerMode = 0
        };
        var presetStatus = new ExtendedStatusUpdateDecoder
        {
            TargetModel = Models.Buds4Pro,
            EqualizerMode = 2
        };

        App.ShouldQueryCustomEqualizerOnConnect(customStatus).Should().BeTrue();
        App.ShouldQueryCustomEqualizerOnConnect(flatStatus).Should().BeFalse();
        App.ShouldQueryCustomEqualizerOnConnect(presetStatus).Should().BeFalse();
    }
}
