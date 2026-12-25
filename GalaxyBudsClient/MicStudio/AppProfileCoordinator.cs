using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using GalaxyBudsClient.Model.Config;
using GalaxyBudsClient.Model.Constants;
using GalaxyBudsClient.Platform.Interfaces;
using GalaxyBudsClient.Platform.Model;
using Serilog;

namespace GalaxyBudsClient.MicStudio;

public sealed record ProfileBaselineSnapshot(
    NoiseControlModes? NoiseControlMode,
    bool EqualizerCaptured,
    bool EqualizerEnabled,
    int EqualizerPreset,
    bool MicStudioRunning,
    double MicStudioStrengthPercent,
    int MicStudioTier,
    bool MicStudioGateEnabled,
    bool MicStudioEqEnabled);

public interface IAppProfileActionTarget
{
    ProfileBaselineSnapshot CaptureBaseline();
    Task ApplyNoiseControlAsync(NoiseControlModes mode);
    Task ApplyEqualizerPresetAsync(bool enabled, int preset);
    void ApplyMicStudioPreset(bool enabled, double strengthPercent, int tier, bool gateEnabled, bool eqEnabled);
}

/// <summary>
/// Evaluates Windows foreground windows and active microphone capture sessions against user-defined
/// per-app auto-profile rules with debouncing (avoiding alt-tab SPP thrashing) and automatic baseline
/// restoration when the matched session/app exits.
///
/// Respects Phase 1 Issue #720 safety rule: NEVER writes earbud EQ unless `rule.ApplyEqualizer` is
/// explicitly enabled on the matched rule.
/// </summary>
public sealed class AppProfileCoordinator : IDisposable
{
    private readonly IAppProfileWatcher _watcher;
    private readonly Func<IReadOnlyList<AppProfileRule>> _rulesProvider;
    private readonly Func<bool> _isEnabledProvider;
    private readonly IAppProfileActionTarget _target;
    private readonly TimeSpan _debounceDuration;
    private readonly object _sync = new();

    private CancellationTokenSource? _debounceCts;
    private AppProfileActivityEvent? _lastActivity;
    private ProfileBaselineSnapshot? _baseline;
    private string? _activeRuleId;
    private string? _activeRuleName;
    private bool _activeRuleModifiedEq;
    private bool _disposed;

    public string? ActiveRuleId => _activeRuleId;
    public string? ActiveRuleName => _activeRuleName;
    public event EventHandler<string?>? ActiveRuleChanged;

    public AppProfileCoordinator(
        IAppProfileWatcher watcher,
        Func<IReadOnlyList<AppProfileRule>> rulesProvider,
        Func<bool> isEnabledProvider,
        IAppProfileActionTarget target,
        TimeSpan? debounceDuration = null)
    {
        _watcher = watcher;
        _rulesProvider = rulesProvider;
        _isEnabledProvider = isEnabledProvider;
        _target = target;
        _debounceDuration = debounceDuration ?? TimeSpan.FromMilliseconds(450);

        _watcher.ActivityChanged += OnActivityChanged;
    }

    public void Start()
    {
        if (_disposed || !_watcher.IsSupported)
            return;
        _watcher.Start();
    }

    public void Stop()
    {
        CancelPendingDebounce();
        _watcher.Stop();
    }

    /// <summary>
    /// Selects the highest-priority enabled rule matching the current activity snapshot.
    /// Priority 1: Active microphone capture sessions (background Discord/Teams/Zoom calls).
    /// Priority 2: Foreground window process (for rules with `MatchMicSessionOnly == false`).
    /// </summary>
    public static AppProfileRule? SelectMatchingRule(
        IReadOnlyList<AppProfileRule> rules,
        AppProfileActivityEvent activity)
    {
        if (rules.Count == 0)
            return null;

        // Priority 1: active mic capture sessions (even when unfocused in background).
        if (activity.ActiveCaptureProcesses.Count > 0)
        {
            foreach (var rule in rules)
            {
                if (!rule.Enabled || string.IsNullOrWhiteSpace(rule.ProcessName))
                    continue;
                if (activity.ActiveCaptureProcesses.Any(p => ProcessMatches(p, rule.ProcessName)))
                    return rule;
            }
        }

        // Priority 2: active foreground window process.
        if (!string.IsNullOrWhiteSpace(activity.ForegroundProcessName))
        {
            foreach (var rule in rules)
            {
                if (!rule.Enabled || rule.MatchMicSessionOnly || string.IsNullOrWhiteSpace(rule.ProcessName))
                    continue;
                if (ProcessMatches(activity.ForegroundProcessName, rule.ProcessName))
                    return rule;
            }
        }

        return null;
    }

    public static bool ProcessMatches(string? actualProcessName, string? ruleProcessName)
    {
        if (string.IsNullOrWhiteSpace(actualProcessName) || string.IsNullOrWhiteSpace(ruleProcessName))
            return false;

        var a = NormalizeProcessName(actualProcessName);
        var b = NormalizeProcessName(ruleProcessName);
        return string.Equals(a, b, StringComparison.OrdinalIgnoreCase);
    }

    private static string NormalizeProcessName(string raw)
    {
        var trimmed = raw.Trim();
        return trimmed.EndsWith(".exe", StringComparison.OrdinalIgnoreCase)
            ? trimmed[..^4]
            : trimmed;
    }

    public void ReevaluateNow()
    {
        if (_disposed)
            return;
        var activity = _lastActivity;
        if (activity != null)
        {
            OnActivityChanged(this, activity);
        }
    }

    private void OnActivityChanged(object? sender, AppProfileActivityEvent activity)
    {
        if (_disposed)
            return;
        _lastActivity = activity;

        if (!_isEnabledProvider())
        {
            if (_activeRuleId != null)
            {
                _ = RestoreBaselineAsync();
            }
            return;
        }

        CancellationToken token;
        lock (_sync)
        {
            _debounceCts?.Cancel();
            _debounceCts?.Dispose();
            _debounceCts = new CancellationTokenSource();
            token = _debounceCts.Token;
        }

        _ = Task.Run(async () =>
        {
            try
            {
                if (_debounceDuration > TimeSpan.Zero)
                    await Task.Delay(_debounceDuration, token).ConfigureAwait(false);
                if (token.IsCancellationRequested)
                    return;

                await EvaluateAndApplyAsync(activity).ConfigureAwait(false);
            }
            catch (TaskCanceledException)
            {
                // Debounced by newer focus/session transition.
            }
            catch (Exception ex)
            {
                Log.Warning(ex, "AppProfileCoordinator evaluation failed");
            }
        }, token);
    }

    /// <summary>
    /// Evaluates immediately (used after debounce expires or directly in deterministic unit tests).
    /// </summary>
    public async Task EvaluateAndApplyAsync(AppProfileActivityEvent activity)
    {
        if (!_isEnabledProvider())
        {
            if (_activeRuleId != null)
                await RestoreBaselineAsync().ConfigureAwait(false);
            return;
        }

        var matched = SelectMatchingRule(_rulesProvider(), activity);
        if (matched == null)
        {
            if (_activeRuleId != null)
                await RestoreBaselineAsync().ConfigureAwait(false);
            return;
        }

        if (string.Equals(matched.Id, _activeRuleId, StringComparison.Ordinal))
            return;

        // Capture user's baseline only on transition out of Default/Baseline state.
        _baseline ??= _target.CaptureBaseline();

        if (matched.ApplyNoiseControl)
        {
            await _target.ApplyNoiseControlAsync(matched.NoiseControlMode).ConfigureAwait(false);
        }

        // Phase 1 Issue #720 safety rule: only touch earbud EQ if explicitly opted in on this rule.
        if (matched.ApplyEqualizer)
        {
            _activeRuleModifiedEq = true;
            await _target.ApplyEqualizerPresetAsync(true, Math.Clamp(matched.EqualizerPreset, 0, 4)).ConfigureAwait(false);
        }

        if (matched.ApplyMicStudio)
        {
            _target.ApplyMicStudioPreset(
                matched.MicStudioEnabled,
                matched.MicStudioStrengthPercent,
                matched.MicStudioTier,
                matched.MicStudioGateEnabled,
                matched.MicStudioEqEnabled);
        }

        _activeRuleId = matched.Id;
        _activeRuleName = string.IsNullOrWhiteSpace(matched.Name) ? matched.ProcessName : matched.Name;
        ActiveRuleChanged?.Invoke(this, _activeRuleName);
    }

    public async Task RestoreBaselineAsync()
    {
        var baseline = _baseline;
        var restoreEq = _activeRuleModifiedEq;
        _baseline = null;
        _activeRuleId = null;
        _activeRuleName = null;
        _activeRuleModifiedEq = false;
        ActiveRuleChanged?.Invoke(this, null);

        if (baseline == null)
            return;

        if (baseline.NoiseControlMode is { } mode)
        {
            await _target.ApplyNoiseControlAsync(mode).ConfigureAwait(false);
        }

        if (restoreEq && baseline.EqualizerCaptured)
        {
            await _target.ApplyEqualizerPresetAsync(baseline.EqualizerEnabled, baseline.EqualizerPreset).ConfigureAwait(false);
        }

        _target.ApplyMicStudioPreset(
            baseline.MicStudioRunning,
            baseline.MicStudioStrengthPercent,
            baseline.MicStudioTier,
            baseline.MicStudioGateEnabled,
            baseline.MicStudioEqEnabled);
    }

    private void CancelPendingDebounce()
    {
        lock (_sync)
        {
            _debounceCts?.Cancel();
            _debounceCts?.Dispose();
            _debounceCts = null;
        }
    }

    public void Dispose()
    {
        if (_disposed)
            return;
        _disposed = true;
        _watcher.ActivityChanged -= OnActivityChanged;
        CancelPendingDebounce();
    }
}
