using Android.AccessibilityServices;
using Android.App;
using Android.Views.Accessibility;

namespace GalaxyBudsClient.Android.Impl;

/// <summary>
/// Minimal, zero-UI-access AccessibilityService (`canRetrieveWindowContent="false"`, zero event
/// listeners, zero gesture/keystroke access).
///
/// Its sole purpose is satisfying Android 10–17's `AudioPolicyService::updateUidStates_l()`
/// concurrent-capture rule (`isA11yUid`) so Galaxy Buds Studio can capture Galaxy Buds 4 Pro
/// microphone audio while foreground apps (Samsung Voice Recorder, WhatsApp Voice Notes, Telegram)
/// read from the Shizuku `AudioPolicy` virtual microphone without either stream being silenced.
/// </summary>
[Service(
    Name = "dev.galaxybudsstudio.android.BudsMicAccessibilityService",
    Label = "Galaxy Buds Studio Concurrent Mic",
    Permission = "android.permission.BIND_ACCESSIBILITY_SERVICE",
    Exported = true)]
[IntentFilter(["android.accessibilityservice.AccessibilityService"])]
[MetaData("android.accessibilityservice", Resource = "@xml/buds_mic_accessibility_config")]
public sealed class BudsMicAccessibilityService : AccessibilityService
{
    public override void OnAccessibilityEvent(AccessibilityEvent? e)
    {
        // Intentionally empty: this service never reads screen content, windows, or input events.
    }

    public override void OnInterrupt()
    {
    }
}
