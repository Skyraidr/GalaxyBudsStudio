package dev.galaxybudsstudio.shizukuaudio.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AudioPolicyRuleSpecTest {

    @Test
    fun nonCallHybridBoost_excludesHostUidAndShellUid2000_andPartitionsSourcesCleanly() {
        val hostUid = 10247
        val spec = AudioPolicyRuleSpec.build(hostUid, AudioPolicyConstants.MODE_TIER1_NON_CALL_HYBRID)

        // Anti-loopback invariant: BOTH host app UID and UID 2000 MUST be excluded.
        assertEquals(setOf(hostUid, AudioPolicyConstants.SHELL_UID), spec.excludedUids)
        assertEquals(AudioPolicyConstants.ENCODING_PCM_16BIT, spec.pcmEncoding)

        // Intercepts non-call sources; leaves VOICE_COMMUNICATION free for our own raw Buds capture.
        assertEquals(
            listOf(
                AudioPolicyConstants.SOURCE_MIC,
                AudioPolicyConstants.SOURCE_VOICE_RECOGNITION,
                AudioPolicyConstants.SOURCE_DEFAULT,
                AudioPolicyConstants.SOURCE_CAMCORDER
            ),
            spec.interceptedCapturePresets
        )
        assertEquals(AudioPolicyConstants.SOURCE_VOICE_COMMUNICATION, spec.rawCaptureSource)
        assertFalse(spec.interceptedCapturePresets.contains(spec.rawCaptureSource))
        assertTrue(spec.useCommunicationDeviceRouting)
        assertTrue(spec.useSilentPrimer)
        assertFalse(spec.disallowPreferredDevice)
    }

    @Test
    fun experimentalRawLeAudio_bypassesCommRouting_whilePreservingDualUidExclusion() {
        val hostUid = 10311
        val spec = AudioPolicyRuleSpec.build(hostUid, AudioPolicyConstants.MODE_TIER1_NON_CALL_RAW_LE)

        assertTrue(spec.excludedUids.contains(hostUid))
        assertTrue(spec.excludedUids.contains(AudioPolicyConstants.SHELL_UID))
        assertEquals(AudioPolicyConstants.SOURCE_MIC, spec.rawCaptureSource)
        assertFalse(spec.useCommunicationDeviceRouting)
        assertFalse(spec.useSilentPrimer)
    }

    @Test
    fun experimentalVoipMode_interceptsVoiceCommunication_andSetsDisallowPreferredDevice() {
        val hostUid = 10419
        val spec = AudioPolicyRuleSpec.build(hostUid, AudioPolicyConstants.MODE_TIER1_VOIP_EXPERIMENTAL)

        assertEquals(setOf(hostUid, AudioPolicyConstants.SHELL_UID), spec.excludedUids)
        assertEquals(listOf(AudioPolicyConstants.SOURCE_VOICE_COMMUNICATION), spec.interceptedCapturePresets)
        assertEquals(AudioPolicyConstants.SOURCE_MIC, spec.rawCaptureSource)
        assertTrue(spec.disallowPreferredDevice)
        assertFalse(spec.interceptedCapturePresets.contains(spec.rawCaptureSource))
    }
}
