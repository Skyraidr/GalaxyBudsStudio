using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using Android.App.Usage;
using Android.Content;
using Android.Media;
using Android.OS;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;
using Serilog;

namespace GalaxyBudsClient.Android.Impl;

/// <summary>
/// Android per-app auto-profile watcher combining `UsageStatsManager` (optional foreground package
/// monitoring when Usage Access is granted) and `AudioManager.AudioRecordingCallback` (active
/// microphone recording detection on API 24+).
/// </summary>
public sealed class AndroidAppProfileWatcher : IAppProfileWatcher
{
    private readonly Context _context;
    private readonly AudioManager? _audioManager;
    private readonly UsageStatsManager? _usageStatsManager;
    private RecordingCallbackImpl? _recordingCallback;
    private Timer? _pollTimer;
    private volatile bool _recordingActive;
    private string? _lastForegroundPackage;
    private bool _running;
    private bool _disposed;

    public bool IsSupported => true;

    public event EventHandler<AppProfileActivityEvent>? ActivityChanged;

    public AndroidAppProfileWatcher(Context context)
    {
        _context = context.ApplicationContext ?? context;
        _audioManager = _context.GetSystemService(Context.AudioService) as AudioManager;
        _usageStatsManager = _context.GetSystemService(Context.UsageStatsService) as UsageStatsManager;
    }

    public void Start()
    {
        if (_running || _disposed) return;
        _running = true;

        try
        {
            if (_audioManager != null && Build.VERSION.SdkInt >= BuildVersionCodes.N)
            {
                _recordingCallback = new RecordingCallbackImpl(active =>
                {
                    _recordingActive = active;
                    EmitActivity();
                });
                _audioManager.RegisterAudioRecordingCallback(_recordingCallback, null);
            }
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "AndroidAppProfileWatcher: RegisterAudioRecordingCallback warning");
        }

        _pollTimer = new Timer(_ => PollForegroundPackage(), null, TimeSpan.FromSeconds(1), TimeSpan.FromSeconds(2));
    }

    public void Stop()
    {
        if (!_running) return;
        _running = false;
        _pollTimer?.Dispose();
        _pollTimer = null;

        try
        {
            if (_audioManager != null && _recordingCallback != null && Build.VERSION.SdkInt >= BuildVersionCodes.N)
            {
                _audioManager.UnregisterAudioRecordingCallback(_recordingCallback);
            }
        }
        catch { }
        _recordingCallback = null;
    }

    private void PollForegroundPackage()
    {
        if (!_running || _usageStatsManager == null) return;
        try
        {
            var end = Java.Lang.JavaSystem.CurrentTimeMillis();
            var start = end - 10_000;
            var stats = _usageStatsManager.QueryUsageStats(UsageStatsInterval.Daily, start, end);
            var top = stats?
                .Where(s => s.LastTimeUsed > 0 && !string.IsNullOrWhiteSpace(s.PackageName))
                .OrderByDescending(s => s.LastTimeUsed)
                .FirstOrDefault()?.PackageName;

            if (!string.Equals(top, _lastForegroundPackage, StringComparison.Ordinal))
            {
                _lastForegroundPackage = top;
                EmitActivity();
            }
        }
        catch (Exception ex)
        {
            Log.Debug(ex, "AndroidAppProfileWatcher: UsageStats poll skipped (Usage Access may not be granted)");
        }
    }

    private void EmitActivity()
    {
        var captures = new List<string>();
        if (_recordingActive && !string.IsNullOrWhiteSpace(_lastForegroundPackage))
        {
            captures.Add(_lastForegroundPackage);
        }

        ActivityChanged?.Invoke(this, new AppProfileActivityEvent
        {
            ForegroundProcessName = _lastForegroundPackage,
            ActiveCaptureProcesses = captures
        });
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        Stop();
    }

    private sealed class RecordingCallbackImpl(Action<bool> onChanged) : AudioManager.AudioRecordingCallback
    {
        public override void OnRecordingConfigChanged(IList<AudioRecordingConfiguration>? configs)
        {
            onChanged(configs is { Count: > 0 });
        }
    }
}
