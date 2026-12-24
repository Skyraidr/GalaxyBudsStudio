using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Platform;

namespace GalaxyBudsClient.Tests;

[TestFixture]
internal class MultipointPatcherTests
{
    [SetUp]
    public void SetUp() => MultipointPatcher.ClearSelfReconnectSuppression();

    [TestCase(true, 2, MultipointPatcher.ApplyResult.Verified)]
    [TestCase(true, 3, MultipointPatcher.ApplyResult.Verified)]
    [TestCase(true, null, MultipointPatcher.ApplyResult.Unconfirmed)]
    [TestCase(true, 0, MultipointPatcher.ApplyResult.Failed)]
    [TestCase(true, 1, MultipointPatcher.ApplyResult.Failed)]
    [TestCase(true, 4, MultipointPatcher.ApplyResult.Failed)]
    [TestCase(false, null, MultipointPatcher.ApplyResult.Failed)]
    [TestCase(false, 2, MultipointPatcher.ApplyResult.Failed)]
    public void ReadbackRequiresConnectedChannelAndSupportedVersion(bool connected, int? version, MultipointPatcher.ApplyResult expected)
    {
        var result = MultipointPatcher.ClassifyReadback(connected, (byte?)version);
        Assert.That(result, Is.EqualTo(expected));
    }

    [Test]
    public void SelfReconnectSuppression_ConsumesOnceAndAllowsImmediateQuickRedock()
    {
        MultipointPatcher.ArmSelfReconnectSuppression();

        // First Connected event is our own restore reconnect -> suppressed
        Assert.That(MultipointPatcher.ConsumeSelfReconnectSuppression(), Is.True);

        // Immediate second Connected event (e.g. <15 s case redock) -> NOT suppressed
        Assert.That(MultipointPatcher.ConsumeSelfReconnectSuppression(), Is.False);
    }

    [Test]
    public void SelfReconnectSuppression_ClearedOnExternalDisconnect_AllowsImmediateReconnect()
    {
        MultipointPatcher.ArmSelfReconnectSuppression();

        // External disconnect (case close) cancels any pending self-reconnect suppression
        MultipointPatcher.ClearSelfReconnectSuppression();

        Assert.That(MultipointPatcher.ConsumeSelfReconnectSuppression(), Is.False);
    }

#if WINDOWS
    [Test]
    public void WindowsRtReconnectUuid_UsesDeviceSpecOrSppNew_NeverSppStandardOrSmep()
    {
        var sppNew = Uuids.SppNew.ToString("B");
        var smep = Uuids.SmepSpp.ToString("B");
        var legacy = Uuids.SppLegacy.ToString("B");

        Assert.That(
            GalaxyBudsClient.Platform.WindowsRT.BluetoothService.ResolveReconnectServiceUuid(null, null),
            Is.EqualTo(sppNew).IgnoreCase);

        Assert.That(
            GalaxyBudsClient.Platform.WindowsRT.BluetoothService.ResolveReconnectServiceUuid(smep, sppNew),
            Is.EqualTo(sppNew).IgnoreCase);

        Assert.That(
            GalaxyBudsClient.Platform.WindowsRT.BluetoothService.ResolveReconnectServiceUuid(null, legacy),
            Is.EqualTo(legacy).IgnoreCase);
    }
#endif
}
