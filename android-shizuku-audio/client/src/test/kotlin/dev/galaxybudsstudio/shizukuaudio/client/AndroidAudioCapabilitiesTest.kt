package dev.galaxybudsstudio.shizukuaudio.client

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AndroidAudioCapabilitiesTest {

    @Test
    fun api24_and_api30_useLegacySco_andDisableCommDeviceAndShizukuPolicy() {
        for (api in listOf(24, 30)) {
            val caps = AndroidAudioCapabilities.detectFrom(
                sdkInt = api,
                hasBleFeature = true,
                manufacturer = "Samsung",
                brand = "samsung",
                shizukuState = ShizukuRuntimeState.READY
            )
            assertEquals(api, caps.sdkInt)
            assertFalse("API $api must not claim setCommunicationDevice", caps.supportsCommDeviceApi)
            assertFalse("API $api must not claim LE Audio", caps.supportsLeAudio)
            assertFalse("API $api must disable Shizuku AudioPolicy", caps.supportsShizukuAudioPolicy)
            assertFalse("API $api must disable A2DP restorer", caps.supportsA2dpCodecRestorer)
            assertFalse("API $api must disable Auracast shortcut", caps.supportsAuracastSettings)
            assertEquals(ShizukuRuntimeState.NOT_INSTALLED, caps.shizukuState)
        }
    }

    @Test
    fun api31_and_api32_enableCommDevice_butDisableShizukuAudioPolicy() {
        for (api in listOf(31, 32)) {
            val caps = AndroidAudioCapabilities.detectFrom(
                sdkInt = api,
                hasBleFeature = true,
                manufacturer = "Google",
                brand = "google",
                shizukuState = ShizukuRuntimeState.READY
            )
            assertTrue("API $api must enable setCommunicationDevice", caps.supportsCommDeviceApi)
            assertFalse("API $api must disable Shizuku AudioPolicy (no MODIFY_AUDIO_ROUTING on UID 2000)", caps.supportsShizukuAudioPolicy)
            assertFalse("API $api must disable LE Audio", caps.supportsLeAudio)
            assertFalse("API $api must disable A2DP restorer", caps.supportsA2dpCodecRestorer)
            assertEquals(AndroidOemFamily.PIXEL_AOSP, caps.oemFamily)
        }
    }

    @Test
    fun api33_and_api36_enableFullTier1Shizuku_LeAudio_andA2dpRestorer() {
        for (api in listOf(33, 36)) {
            val caps = AndroidAudioCapabilities.detectFrom(
                sdkInt = api,
                hasBleFeature = true,
                manufacturer = "samsung",
                brand = "samsung",
                shizukuState = ShizukuRuntimeState.READY
            )
            assertTrue(caps.supportsCommDeviceApi)
            assertTrue(caps.supportsLeAudio)
            assertTrue(caps.supportsShizukuAudioPolicy)
            assertTrue(caps.supportsA2dpCodecRestorer)
            assertFalse("Auracast settings only on API 37+", caps.supportsAuracastSettings)
            assertEquals(ShizukuRuntimeState.READY, caps.shizukuState)
            assertEquals(AndroidOemFamily.SAMSUNG, caps.oemFamily)
            assertTrue(caps.oemHint.contains("One UI"))
        }
    }

    @Test
    fun api37_enablesAuracastShortcut_andDetectsOtherOemHint() {
        val caps = AndroidAudioCapabilities.detectFrom(
            sdkInt = 37,
            hasBleFeature = true,
            manufacturer = "OnePlus",
            brand = "OnePlus",
            shizukuState = ShizukuRuntimeState.PERMISSION_DENIED
        )
        assertTrue(caps.supportsCommDeviceApi)
        assertTrue(caps.supportsLeAudio)
        assertTrue(caps.supportsShizukuAudioPolicy)
        assertTrue(caps.supportsA2dpCodecRestorer)
        assertTrue(caps.supportsAuracastSettings)
        assertEquals(ShizukuRuntimeState.PERMISSION_DENIED, caps.shizukuState)
        assertEquals(AndroidOemFamily.OTHER_OEM, caps.oemFamily)
        assertTrue(caps.oemHint.contains("OnePlus"))
    }
}
