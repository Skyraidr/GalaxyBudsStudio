using System;
using GalaxyBudsClient.Generated.Model.Attributes;

namespace GalaxyBudsClient.Message.Decoder;

/*
 * Response to a CUSTOM_EQUALIZE_RECV query.
 * Payload: [presetCount][bandCount][(presetCount - 1) * bandCount preset table][bandCount custom band gains]
 * The flat first preset is omitted from the table on the wire.
 */
[MessageDecoder(MsgIds.CUSTOM_EQUALIZE_RECV)]
public class CustomEqualizerDataDecoder : BaseMessageDecoder
{
    public int PresetCount { get; }
    public int BandCount { get; }
    public sbyte[] CustomBands { get; }

    public bool HasNonZeroCustomBands =>
        CustomBands.Length == 9 && Array.Exists(CustomBands, static b => b != 0);

    public int[] ToIntBands()
    {
        var result = new int[CustomBands.Length];
        for (var i = 0; i < CustomBands.Length; i++)
            result[i] = CustomBands[i];
        return result;
    }

    public CustomEqualizerDataDecoder(SppMessage msg) : base(msg)
    {
        PresetCount = msg.Payload.Length > 0 ? msg.Payload[0] : 0;
        BandCount = msg.Payload.Length > 1 ? msg.Payload[1] : 0;
        CustomBands = new sbyte[BandCount];

        var offset = 2 + (PresetCount - 1) * BandCount;
        if (PresetCount < 1 || offset < 2 || offset + BandCount > msg.Payload.Length)
            return;
        for (var i = 0; i < BandCount && offset + i < msg.Payload.Length; i++)
        {
            CustomBands[i] = (sbyte)msg.Payload[offset + i];
        }
    }
}
