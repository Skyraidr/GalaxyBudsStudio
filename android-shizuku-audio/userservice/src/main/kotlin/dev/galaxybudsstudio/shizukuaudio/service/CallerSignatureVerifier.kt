package dev.galaxybudsstudio.shizukuaudio.service

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Process
import java.security.MessageDigest

/**
 * Pins the host application's APK signing certificate SHA-256 digest on every Shizuku
 * `UserService` Binder entrypoint so arbitrary third-party apps on the device cannot invoke
 * privileged `AudioPolicy` / audio capture methods.
 */
object CallerSignatureVerifier {

    /**
     * Normalizes a hex SHA-256 digest (strips colons/whitespace, lowercase).
     */
    fun normalizeDigest(hex: String): String =
        hex.replace(":", "").replace(" ", "").trim().lowercase()

    /**
     * Constant-time digest verification against a set of signing certificate SHA-256 hex strings.
     * Pure JVM function covered directly by unit tests.
     */
    fun verifyDigest(expectedSha256Hex: String?, actualDigests: Set<String>): Boolean {
        if (expectedSha256Hex.isNullOrBlank() || actualDigests.isEmpty()) {
            return false
        }
        val expected = normalizeDigest(expectedSha256Hex)
        if (expected.length != 64 || !expected.all { it in '0'..'9' || it in 'a'..'f' }) {
            return false
        }
        return actualDigests.any { candidate ->
            constantTimeEquals(expected, normalizeDigest(candidate))
        }
    }

    /**
     * Runtime Binder caller verification:
     * - Allows intra-process calls from `Process.myUid()`.
     * - For all external callers, resolves packages for `callingUid`, hashes all APK signing
     *   certificates via SHA-256, and verifies a constant-time match against `expectedSha256Hex`.
     */
    fun verifyCaller(
        context: Context,
        callingUid: Int,
        expectedSha256Hex: String?
    ): Boolean {
        if (callingUid == Process.myUid()) {
            return true
        }
        if (expectedSha256Hex.isNullOrBlank()) {
            return false
        }
        val pm = context.packageManager ?: return false
        val packages = pm.getPackagesForUid(callingUid) ?: return false
        if (packages.isEmpty()) {
            return false
        }

        val digests = HashSet<String>()
        for (pkg in packages) {
            digests.addAll(getPackageSigningDigests(pm, pkg))
        }
        return verifyDigest(expectedSha256Hex, digests)
    }

    @Suppress("DEPRECATION")
    fun getPackageSigningDigests(pm: PackageManager, packageName: String): Set<String> {
        val result = HashSet<String>()
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                val info = pm.getPackageInfo(packageName, PackageManager.GET_SIGNING_CERTIFICATES)
                val signingInfo = info.signingInfo ?: return emptySet()
                val signers = if (signingInfo.hasMultipleSigners()) {
                    signingInfo.apkContentsSigners
                } else {
                    signingInfo.signingCertificateHistory
                }
                signers?.forEach { sig ->
                    result.add(sha256Hex(sig.toByteArray()))
                }
            } else {
                val info = pm.getPackageInfo(packageName, PackageManager.GET_SIGNATURES)
                info.signatures?.forEach { sig ->
                    result.add(sha256Hex(sig.toByteArray()))
                }
            }
        } catch (_: Throwable) {
            return emptySet()
        }
        return result
    }

    fun sha256Hex(bytes: ByteArray): String {
        val md = MessageDigest.getInstance("SHA-256")
        val digest = md.digest(bytes)
        val sb = StringBuilder(digest.size * 2)
        for (b in digest) {
            sb.append(String.format("%02x", b.toInt() and 0xFF))
        }
        return sb.toString()
    }

    private fun constantTimeEquals(a: String, b: String): Boolean {
        if (a.length != b.length) return false
        var diff = 0
        for (i in a.indices) {
            diff = diff or (a[i].code xor b[i].code)
        }
        return diff == 0
    }
}
