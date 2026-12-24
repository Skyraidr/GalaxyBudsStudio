using System;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;

namespace GalaxyBudsClient.Platform.Stubs;

public sealed class DummyAppProfileWatcher : IAppProfileWatcher
{
    public bool IsSupported => false;
    public event EventHandler<AppProfileActivityEvent>? ActivityChanged
    {
        add { }
        remove { }
    }
    public void Start() { }
    public void Stop() { }
    public void Dispose() { }
}
