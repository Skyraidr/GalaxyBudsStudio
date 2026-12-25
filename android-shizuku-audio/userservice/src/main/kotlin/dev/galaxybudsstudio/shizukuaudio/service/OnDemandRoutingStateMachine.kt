package dev.galaxybudsstudio.shizukuaudio.service

/**
 * Deterministic On-Demand Media Protection & Cellular Safety Guard state machine (`PLAN.md` §3 Plane C2).
 *
 * Guarantees:
 * 1. **Idle (Media Protected) by default:** `shouldHoldCommLink == false`, keeping Spotify/YouTube on
 *    full high-res A2DP/SSC/LE Audio playback when no recording is active.
 * 2. **Pre-Warm Trigger:** Brings up the Bluetooth `CONV`/SCO link ahead of recording so the first
 *    syllable is never clipped, holding until recording begins or `preWarmDurationMs` expires.
 * 3. **Idle Grace Period (10–15 s default, configurable 5–30 s):** Holds the link briefly after a
 *    recording stops so back-to-back Gemini voice prompts avoid repeating the ~2.5 s LE Audio bring-up.
 * 4. **Hard Cellular Call Safety Guard:** On `CALL_STATE_OFFHOOK (2)`, IMMEDIATELY transitions to
 *    `CELLULAR_HANDOFF` (`shouldHoldCommLink = false`, `shouldRegisterAudioPolicy = false`), handing
 *    off cleanly to Galaxy Buds4 Pro onboard Super Clear Call. Never attempts SIM uplink injection.
 */
enum class OnDemandRoutingState(val code: Int) {
    IDLE_MEDIA_PROTECTED(0),
    PRE_WARMING(1),
    ACTIVE_CAPTURE(2),
    GRACE_PERIOD(3),
    CELLULAR_HANDOFF(4)
}

object TelephonyCallStates {
    const val CALL_STATE_IDLE: Int = 0
    const val CALL_STATE_RINGING: Int = 1
    const val CALL_STATE_OFFHOOK: Int = 2
}

data class RoutingActionSnapshot(
    val state: OnDemandRoutingState,
    val shouldRegisterAudioPolicy: Boolean,
    val shouldHoldCommLink: Boolean,
    val shouldCaptureAndProcess: Boolean,
    val pcmVerified: Boolean,
    val activePackage: String?
)

class OnDemandRoutingStateMachine(
    gracePeriodSec: Int = DEFAULT_GRACE_PERIOD_SEC
) {
    companion object {
        const val MIN_GRACE_PERIOD_SEC: Int = 5
        const val DEFAULT_GRACE_PERIOD_SEC: Int = 12
        const val MAX_GRACE_PERIOD_SEC: Int = 30
        const val DEFAULT_PREWARM_DURATION_SEC: Int = 15
    }

    var state: OnDemandRoutingState = OnDemandRoutingState.IDLE_MEDIA_PROTECTED
        private set

    var isServiceArmed: Boolean = false
        private set

    var pcmVerified: Boolean = false
        private set

    var activePackage: String? = null
        private set

    var gracePeriodMs: Long = clampGraceSec(gracePeriodSec) * 1000L
        private set

    private var deadlineMs: Long = 0L

    fun setGracePeriodSec(seconds: Int) {
        gracePeriodMs = clampGraceSec(seconds) * 1000L
    }

    fun armService(): RoutingActionSnapshot {
        isServiceArmed = true
        if (state != OnDemandRoutingState.CELLULAR_HANDOFF) {
            state = OnDemandRoutingState.IDLE_MEDIA_PROTECTED
        }
        return snapshot()
    }

    fun disarmService(): RoutingActionSnapshot {
        isServiceArmed = false
        pcmVerified = false
        activePackage = null
        deadlineMs = 0L
        if (state != OnDemandRoutingState.CELLULAR_HANDOFF) {
            state = OnDemandRoutingState.IDLE_MEDIA_PROTECTED
        }
        return snapshot()
    }

    fun onPreWarmRequested(nowMs: Long, durationSec: Int = DEFAULT_PREWARM_DURATION_SEC): RoutingActionSnapshot {
        if (state == OnDemandRoutingState.CELLULAR_HANDOFF) {
            return snapshot()
        }
        isServiceArmed = true
        val clampedDurationMs = durationSec.coerceIn(5, 60) * 1000L
        if (state == OnDemandRoutingState.ACTIVE_CAPTURE) {
            return snapshot()
        }
        pcmVerified = false
        state = OnDemandRoutingState.PRE_WARMING
        deadlineMs = nowMs + clampedDurationMs
        return snapshot()
    }

    fun onPcmVerified(nowMs: Long): RoutingActionSnapshot {
        if (state == OnDemandRoutingState.CELLULAR_HANDOFF) {
            return snapshot()
        }
        pcmVerified = true
        val _unused = nowMs
        return snapshot()
    }

    fun onWhitelistedCaptureStarted(nowMs: Long, packageName: String? = null): RoutingActionSnapshot {
        if (state == OnDemandRoutingState.CELLULAR_HANDOFF || !isServiceArmed) {
            return snapshot()
        }
        activePackage = packageName
        state = OnDemandRoutingState.ACTIVE_CAPTURE
        deadlineMs = 0L
        val _unused = nowMs
        return snapshot()
    }

    fun onWhitelistedCaptureStopped(nowMs: Long): RoutingActionSnapshot {
        if (state == OnDemandRoutingState.CELLULAR_HANDOFF) {
            return snapshot()
        }
        if (state == OnDemandRoutingState.ACTIVE_CAPTURE) {
            activePackage = null
            state = OnDemandRoutingState.GRACE_PERIOD
            deadlineMs = nowMs + gracePeriodMs
        }
        return snapshot()
    }

    fun onTick(nowMs: Long): RoutingActionSnapshot {
        if (state == OnDemandRoutingState.PRE_WARMING || state == OnDemandRoutingState.GRACE_PERIOD) {
            if (deadlineMs > 0L && nowMs >= deadlineMs) {
                state = OnDemandRoutingState.IDLE_MEDIA_PROTECTED
                pcmVerified = false
                activePackage = null
                deadlineMs = 0L
            }
        }
        return snapshot()
    }

    /**
     * Hard cellular call guard: `CALL_STATE_OFFHOOK` immediately preempts ALL states and tears
     * down virtual mic + comm-device routing so SM-R640 hardware handles the cellular SIM call.
     */
    fun onCellularCallStateChanged(callState: Int, nowMs: Long): RoutingActionSnapshot {
        val _unused = nowMs
        when (callState) {
            TelephonyCallStates.CALL_STATE_OFFHOOK -> {
                state = OnDemandRoutingState.CELLULAR_HANDOFF
                pcmVerified = false
                activePackage = null
                deadlineMs = 0L
            }

            TelephonyCallStates.CALL_STATE_IDLE -> {
                if (state == OnDemandRoutingState.CELLULAR_HANDOFF) {
                    state = OnDemandRoutingState.IDLE_MEDIA_PROTECTED
                    pcmVerified = false
                    activePackage = null
                    deadlineMs = 0L
                }
            }
        }
        return snapshot()
    }

    fun snapshot(): RoutingActionSnapshot {
        val inCellular = state == OnDemandRoutingState.CELLULAR_HANDOFF
        val holdingLink = !inCellular && state in setOf(
            OnDemandRoutingState.PRE_WARMING,
            OnDemandRoutingState.ACTIVE_CAPTURE,
            OnDemandRoutingState.GRACE_PERIOD
        )
        return RoutingActionSnapshot(
            state = state,
            shouldRegisterAudioPolicy = isServiceArmed && !inCellular,
            shouldHoldCommLink = holdingLink,
            shouldCaptureAndProcess = holdingLink,
            pcmVerified = pcmVerified,
            activePackage = activePackage
        )
    }

    private fun clampGraceSec(seconds: Int): Int =
        seconds.coerceIn(MIN_GRACE_PERIOD_SEC, MAX_GRACE_PERIOD_SEC)
}
