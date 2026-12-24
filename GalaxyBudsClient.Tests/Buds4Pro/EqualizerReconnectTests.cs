using FluentAssertions;
using GalaxyBudsClient.Message.Decoder;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;

namespace GalaxyBudsClient.Tests.Buds4Pro;

[TestFixture]
public class EqualizerReconnectTests
{
    private static Device CreateBuds4ProWithCustomEq() => new()
    {
        Model = Models.Buds4Pro,
        CustomEqualizerEnabled = true,
        CustomEqualizerBands = [1, 2, 0, -1, 0, 1, 2, 1, 0]
    };

    [TestCase(1)]
    [TestCase(2)]
    [TestCase(3)]
    [TestCase(4)]
    [TestCase(5)]
    public void NonFlatPresetOnConnect_DoesNotOverwriteWearableEq_AndClearsLocalCustomFlag(int presetWireMode)
    {
        var device = CreateBuds4ProWithCustomEq();
        var status = new ExtendedStatusUpdateDecoder
        {
            TargetModel = Models.Buds4Pro,
            EqualizerMode = presetWireMode
        };

        var shouldReapply = App.ShouldReapplyCustomEqualizerOnConnect(status, device);

        shouldReapply.Should().BeFalse();
        device.CustomEqualizerEnabled.Should().BeFalse();
    }

    [TestCase(0)] // Flat (post power-cycle reset)
    [TestCase(7)] // Custom mode on Buds4 Pro
    public void FlatOrCustomModeOnConnect_AllowsReapplyWhenLocalCustomEnabled(int wireMode)
    {
        var device = CreateBuds4ProWithCustomEq();
        var status = new ExtendedStatusUpdateDecoder
        {
            TargetModel = Models.Buds4Pro,
            EqualizerMode = wireMode
        };

        var shouldReapply = App.ShouldReapplyCustomEqualizerOnConnect(status, device);

        shouldReapply.Should().BeTrue();
        device.CustomEqualizerEnabled.Should().BeTrue();
    }

    [Test]
    public void NoiseControlCustomEqReapply_DefaultsToOptInFalse()
    {
        var settings = new SettingsData();
        settings.ReapplyCustomEqOnNoiseControlChange.Should().BeFalse();
    }
}
