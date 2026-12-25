package dev.galaxybudsstudio.shizukuaudio.service

/**
 * Pure, unit-testable `AudioPolicy` anti-loopback routing specification (`PLAN.md` §3 Plane C2).
 *
 * Non-negotiable invariants verified by JUnit:
 * 1. `excludedUids` ALWAYS includes BOTH `hostAppUid` AND `SHELL_UID (2000)` to prevent acoustic
 *    or Binder loopback when the UserService captures raw Galaxy Buds audio.
 * 2. Strict `ENCODING_PCM_16BIT` (`2`) format enforcement.
 * 3. Clean source partitioning between Non-Call Mode and Experimental VoIP Mode.
 */
object AudioPolicyConstants {
    const val SHELL_UID: Int = 2000

    // Android MediaRecorder.AudioSource constants (mirrored here for pure JVM unit tests)
    const val SOURCE_DEFAULT: Int = 0
    const val SOURCE_MIC: Int = 1
    const val SOURCE_CAMCORDER: Int = 5
    const val SOURCE_VOICE_RECOGNITION: Int = 6
    const val SOURCE_VOICE_COMMUNICATION: Int = 7
    const val SOURCE_UNPROCESSED: Int = 9

    // Android AudioFormat.ENCODING_PCM_16BIT
    const val ENCODING_PCM_16BIT: Int = 2

    // Routing mode IDs shared across AIDL, Kotlin client, and C# UI
    const val MODE_TIER0_LOCAL: Int = 0
    const val MODE_TIER1_NON_CALL_HYBRID: Int = 1
    const val MODE_TIER1_NON_CALL_RAW_LE: Int = 2
    const val MODE_TIER1_VOIP_EXPERIMENTAL: Int = 3
}

data class AudioPolicyRuleSpec(
    val routingMode: Int,
    val excludedUids: Set<Int>,
    val interceptedCapturePresets: List<Int>,
    val rawCaptureSource: Int,
    val useCommunicationDeviceRouting: Boolean,
    val useSilentPrimer: Boolean,
    val disallowPreferredDevice: Boolean,
    val pcmEncoding: Int = AudioPolicyConstants.ENCODING_PCM_16BIT
) {
    companion object {
        /**
         * Builds the exact anti-loopback `AudioPolicyRuleSpec` for the selected routing mode.
         */
        fun build(hostAppUid: Int, routingMode: Int): AudioPolicyRuleSpec {
            require(hostAppUid > 0) { "hostAppUid must be positive, got $hostAppUid" }

            // ALWAYS exclude BOTH hostAppUid AND UID 2000 (com.android.shell)
            val excluded = linkedSetOf(hostAppUid, AudioPolicyConstants.SHELL_UID)

            return when (routingMode) {
                AudioPolicyConstants.MODE_TIER1_VOIP_EXPERIMENTAL -> AudioPolicyRuleSpec(
                    routingMode = routingMode,
                    excludedUids = excluded,
                    interceptedCapturePresets = listOf(
                        AudioPolicyConstants.SOURCE_VOICE_COMMUNICATION
                    ),
                    rawCaptureSource = AudioPolicyConstants.SOURCE_MIC,
                    useCommunicationDeviceRouting = false,
                    useSilentPrimer = false,
                    disallowPreferredDevice = true
                )

                AudioPolicyConstants.MODE_TIER1_NON_CALL_RAW_LE -> AudioPolicyRuleSpec(
                    routingMode = routingMode,
                    excludedUids = excluded,
                    interceptedCapturePresets = listOf(
                        AudioPolicyConstants.SOURCE_MIC,
                        AudioPolicyConstants.SOURCE_VOICE_RECOGNITION,
                        AudioPolicyConstants.SOURCE_DEFAULT,
                        AudioPolicyConstants.SOURCE_CAMCORDER
                    ),
                    rawCaptureSource = AudioPolicyConstants.SOURCE_MIC,
                    useCommunicationDeviceRouting = false,
                    useSilentPrimer = false,
                    disallowPreferredDevice = false
                )

                else -> AudioPolicyRuleSpec(
                    // Default Mode A: Non-Call Hybrid Boost (Voice Recorder, WhatsApp Voice Notes, Gemini)
                    routingMode = AudioPolicyConstants.MODE_TIER1_NON_CALL_HYBRID,
                    excludedUids = excluded,
                    interceptedCapturePresets = listOf(
                        AudioPolicyConstants.SOURCE_MIC,
                        AudioPolicyConstants.SOURCE_VOICE_RECOGNITION,
                        AudioPolicyConstants.SOURCE_DEFAULT,
                        AudioPolicyConstants.SOURCE_CAMCORDER
                    ),
                    rawCaptureSource = AudioPolicyConstants.SOURCE_VOICE_COMMUNICATION,
                    useCommunicationDeviceRouting = true,
                    useSilentPrimer = true,
                    disallowPreferredDevice = false
                )
            }
        }
    }
}
