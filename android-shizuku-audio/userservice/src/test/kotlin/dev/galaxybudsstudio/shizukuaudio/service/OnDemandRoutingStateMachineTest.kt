package dev.galaxybudsstudio.shizukuaudio.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OnDemandRoutingStateMachineTest {

    @Test
    fun fullOnDemandLifecycle_IdleToPreWarmToActiveToGraceToIdle() {
        val sm = OnDemandRoutingStateMachine(gracePeriodSec = 12)
        var snap = sm.armService()

        // Idle by default: high-res media protected, comm link NOT held.
        assertEquals(OnDemandRoutingState.IDLE_MEDIA_PROTECTED, snap.state)
        assertTrue(snap.shouldRegisterAudioPolicy)
        assertFalse(snap.shouldHoldCommLink)

        // Pre-warm brings up CONV link ahead of recording.
        snap = sm.onPreWarmRequested(nowMs = 1_000L, durationSec = 15)
        assertEquals(OnDemandRoutingState.PRE_WARMING, snap.state)
        assertTrue(snap.shouldHoldCommLink)
        assertFalse(snap.pcmVerified)

        snap = sm.onPcmVerified(nowMs = 2_800L)
        assertTrue(snap.pcmVerified)

        // Whitelisted app starts recording -> ACTIVE_CAPTURE.
        snap = sm.onWhitelistedCaptureStarted(nowMs = 3_500L, packageName = "com.google.android.googlequicksearchbox")
        assertEquals(OnDemandRoutingState.ACTIVE_CAPTURE, snap.state)
        assertTrue(snap.shouldHoldCommLink)

        // Recording stops -> GRACE_PERIOD holds link for 12 s to avoid repeated ~2.5 s handshakes.
        snap = sm.onWhitelistedCaptureStopped(nowMs = 10_000L)
        assertEquals(OnDemandRoutingState.GRACE_PERIOD, snap.state)
        assertTrue(snap.shouldHoldCommLink)

        // Still holding at +11.9 s.
        snap = sm.onTick(nowMs = 21_999L)
        assertEquals(OnDemandRoutingState.GRACE_PERIOD, snap.state)
        assertTrue(snap.shouldHoldCommLink)

        // At +12.0 s grace expires -> IDLE_MEDIA_PROTECTED releases clearCommunicationDevice().
        snap = sm.onTick(nowMs = 22_000L)
        assertEquals(OnDemandRoutingState.IDLE_MEDIA_PROTECTED, snap.state)
        assertFalse(snap.shouldHoldCommLink)
        assertFalse(snap.shouldCaptureAndProcess)
    }

    @Test
    fun cellularCallOffhook_immediatelyPreemptsActiveCapture_andRecoversOnIdle() {
        val sm = OnDemandRoutingStateMachine(gracePeriodSec = 15)
        sm.armService()
        sm.onPreWarmRequested(nowMs = 1_000L, durationSec = 15)
        sm.onWhitelistedCaptureStarted(nowMs = 2_000L, packageName = "com.sec.android.app.voicenote")
        assertEquals(OnDemandRoutingState.ACTIVE_CAPTURE, sm.state)

        // SIM call goes OFFHOOK -> MUST tear down AudioPolicy & release comm device immediately!
        val offhook = sm.onCellularCallStateChanged(TelephonyCallStates.CALL_STATE_OFFHOOK, nowMs = 3_000L)
        assertEquals(OnDemandRoutingState.CELLULAR_HANDOFF, offhook.state)
        assertFalse("AudioPolicy MUST be unregistered during cellular SIM call", offhook.shouldRegisterAudioPolicy)
        assertFalse("Comm link MUST be released for SM-R640 hardware handoff", offhook.shouldHoldCommLink)
        assertFalse(offhook.shouldCaptureAndProcess)

        // Pre-warm or capture events during OFFHOOK are strictly ignored.
        val ignored = sm.onPreWarmRequested(nowMs = 4_000L, durationSec = 15)
        assertEquals(OnDemandRoutingState.CELLULAR_HANDOFF, ignored.state)
        assertFalse(ignored.shouldRegisterAudioPolicy)

        // SIM call ends -> returns cleanly to IDLE_MEDIA_PROTECTED ready for next capture.
        val idle = sm.onCellularCallStateChanged(TelephonyCallStates.CALL_STATE_IDLE, nowMs = 60_000L)
        assertEquals(OnDemandRoutingState.IDLE_MEDIA_PROTECTED, idle.state)
        assertTrue(idle.shouldRegisterAudioPolicy)
        assertFalse(idle.shouldHoldCommLink)
    }
}
