using System;
using System.Collections.Generic;

namespace GalaxyBudsClient.Utils;

public enum BatteryHealthAlertKind
{
    LowBatteryLeft = 0,
    LowBatteryRight = 1,
    UnbalancedDrainOrPins = 2,
    CaseFullyCharged = 3
}

public sealed record BatteryHealthAlert(
    BatteryHealthAlertKind Kind,
    string Title,
    string Message,
    bool IsWarning);

/// <summary>
/// Stateful, hysteresis-protected battery &amp; charging health analyzer for Galaxy Buds.
/// Detects:
/// 1. Low Left/Right earbud battery (`<= threshold`, default 20%, rearms above `threshold + 8%`).
/// 2. Unbalanced L/R drain or unseated charging-case pogo pins (`|L - R| >= 15%`, rearms at `<= 8%`).
/// 3. Optional Case 100% Charged notification (triggers once after observing `< 95%`).
/// </summary>
public sealed class BatteryHealthMonitor
{
    public const int UnbalancedDeltaThreshold = 15;
    public const int UnbalancedRearmDelta = 8;
    public const int LowBatteryRearmHysteresis = 8;

    private bool _leftLowNotified;
    private bool _rightLowNotified;
    private bool _unbalancedNotified;
    private bool _sawCaseBelowFull;
    private bool _caseFullNotified;

    public static BatteryHealthMonitor Instance { get; } = new();

    public event EventHandler<BatteryHealthAlert>? AlertRaised;

    public void Reset()
    {
        _leftLowNotified = false;
        _rightLowNotified = false;
        _unbalancedNotified = false;
        _sawCaseBelowFull = false;
        _caseFullNotified = false;
    }

    public IReadOnlyList<BatteryHealthAlert> Evaluate(
        int batteryLeft,
        int batteryRight,
        int batteryCase,
        bool alertsEnabled,
        int lowThresholdPercent = 20,
        bool notifyCaseFull = false)
    {
        if (!alertsEnabled)
            return [];

        var threshold = Math.Clamp(lowThresholdPercent, 5, 50);
        var rearmLow = Math.Min(95, threshold + LowBatteryRearmHysteresis);
        var alerts = new List<BatteryHealthAlert>();

        var validL = batteryLeft is >= 1 and <= 100;
        var validR = batteryRight is >= 1 and <= 100;
        var validCase = batteryCase is >= 1 and <= 100;

        if (validL)
        {
            if (batteryLeft <= threshold && !_leftLowNotified)
            {
                _leftLowNotified = true;
                alerts.Add(new BatteryHealthAlert(
                    BatteryHealthAlertKind.LowBatteryLeft,
                    "Left Earbud Battery Low",
                    $"Left earbud is at {batteryLeft}% (threshold {threshold}%).",
                    IsWarning: true));
            }
            else if (batteryLeft >= rearmLow)
            {
                _leftLowNotified = false;
            }
        }

        if (validR)
        {
            if (batteryRight <= threshold && !_rightLowNotified)
            {
                _rightLowNotified = true;
                alerts.Add(new BatteryHealthAlert(
                    BatteryHealthAlertKind.LowBatteryRight,
                    "Right Earbud Battery Low",
                    $"Right earbud is at {batteryRight}% (threshold {threshold}%).",
                    IsWarning: true));
            }
            else if (batteryRight >= rearmLow)
            {
                _rightLowNotified = false;
            }
        }

        if (validL && validR)
        {
            var delta = Math.Abs(batteryLeft - batteryRight);
            if (delta >= UnbalancedDeltaThreshold && !_unbalancedNotified)
            {
                _unbalancedNotified = true;
                var lowerSide = batteryLeft < batteryRight ? "Left" : "Right";
                alerts.Add(new BatteryHealthAlert(
                    BatteryHealthAlertKind.UnbalancedDrainOrPins,
                    "Uneven Earbud Battery Detected",
                    $"Left ({batteryLeft}%) and Right ({batteryRight}%) differ by {delta}%. Check the {lowerSide} earbud's charging pins in the case.",
                    IsWarning: true));
            }
            else if (delta <= UnbalancedRearmDelta)
            {
                _unbalancedNotified = false;
            }
        }

        if (validCase)
        {
            if (batteryCase < 95)
            {
                _sawCaseBelowFull = true;
                _caseFullNotified = false;
            }
            else if (notifyCaseFull && batteryCase == 100 && _sawCaseBelowFull && !_caseFullNotified)
            {
                _caseFullNotified = true;
                alerts.Add(new BatteryHealthAlert(
                    BatteryHealthAlertKind.CaseFullyCharged,
                    "Charging Case Full (100%)",
                    "Your Galaxy Buds charging case has reached 100%.",
                    IsWarning: false));
            }
        }

        foreach (var alert in alerts)
        {
            AlertRaised?.Invoke(this, alert);
        }

        return alerts;
    }
}
