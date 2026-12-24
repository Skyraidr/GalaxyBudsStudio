using System;
using GalaxyBudsClient.Platform.Model;

namespace GalaxyBudsClient.Platform.Interfaces;

/// <summary>
/// Monitors foreground applications and active microphone capture sessions for per-app auto-profiles.
/// </summary>
public interface IAppProfileWatcher : IDisposable
{
    bool IsSupported { get; }
    event EventHandler<AppProfileActivityEvent>? ActivityChanged;
    void Start();
    void Stop();
}
