package dev.galaxybudsstudio.shizukuaudio.service

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CallerSignatureVerifierTest {

    private val validSha256 =
        "a1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00"

    @Test
    fun verifyDigest_acceptsExactMatch_andColonFormattedUppercase() {
        assertTrue(CallerSignatureVerifier.verifyDigest(validSha256, setOf(validSha256)))

        val colonUpper = validSha256.uppercase().chunked(2).joinToString(":")
        assertTrue(CallerSignatureVerifier.verifyDigest(colonUpper, setOf(validSha256)))
        assertTrue(CallerSignatureVerifier.verifyDigest(validSha256, setOf("0000", colonUpper)))
    }

    @Test
    fun verifyDigest_rejectsMismatched_Empty_orMalformedDigests() {
        val tampered = "b1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00"
        assertFalse(CallerSignatureVerifier.verifyDigest(validSha256, setOf(tampered)))
        assertFalse(CallerSignatureVerifier.verifyDigest(validSha256, emptySet()))
        assertFalse(CallerSignatureVerifier.verifyDigest("", setOf(validSha256)))
        assertFalse(CallerSignatureVerifier.verifyDigest(null, setOf(validSha256)))
        assertFalse(CallerSignatureVerifier.verifyDigest("not-a-valid-sha256", setOf("not-a-valid-sha256")))
    }
}
