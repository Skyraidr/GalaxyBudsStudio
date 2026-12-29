package dev.galaxybudsstudio.shizukuaudio.client

import android.content.Context
import android.util.Log
import java.io.File
import java.io.FileOutputStream

/**
 * Extracts the bundled MIT-licensed `models/gtcrn_simple.onnx` asset once into an app storage path
 * readable by both the Android host app (`LocalMicStudioEngine`) and the Shizuku `UserService`
 * (`UID 2000` / shell), enabling out-of-the-box Tier 2 GTCRN speech enhancement on Android.
 */
object GtcrnModelBundler {
    private const val TAG = "GtcrnModelBundler"
    const val ASSET_PATH = "models/gtcrn_simple.onnx"
    private const val FILE_NAME = "gtcrn_simple.onnx"

    @Volatile
    private var cachedPath: String? = null

    fun ensureExtracted(context: Context): String? {
        cachedPath?.let { existing ->
            val f = File(existing)
            if (f.exists() && f.length() > 1024L) {
                return existing
            }
        }

        // Prefer app-specific external files dir (readable by shell/UID 2000 without extra permissions),
        // falling back cleanly to internal filesDir if external storage is unmounted.
        val baseDir = context.getExternalFilesDir(null) ?: context.filesDir
        val modelsDir = File(baseDir, "models").apply {
            mkdirs()
            setReadable(true, false)
            setExecutable(true, false)
        }
        val outFile = File(modelsDir, FILE_NAME)

        return try {
            val expectedLen = try {
                context.assets.openFd(ASSET_PATH).use { it.length }
            } catch (_: Throwable) {
                -1L
            }

            if (outFile.exists() && outFile.length() > 1024L && (expectedLen <= 0L || outFile.length() == expectedLen)) {
                outFile.setReadable(true, false)
                cachedPath = outFile.absolutePath
                return cachedPath
            }

            val tmpFile = File(modelsDir, "$FILE_NAME.tmp")
            context.assets.open(ASSET_PATH).use { input ->
                FileOutputStream(tmpFile).use { output ->
                    input.copyTo(output, bufferSize = 16 * 1024)
                }
            }
            if (outFile.exists()) outFile.delete()
            if (!tmpFile.renameTo(outFile)) {
                tmpFile.copyTo(outFile, overwrite = true)
                tmpFile.delete()
            }
            outFile.setReadable(true, false)
            cachedPath = outFile.absolutePath
            Log.i(TAG, "Extracted bundled MIT GTCRN model (${outFile.length()} bytes) -> ${outFile.absolutePath}")
            cachedPath
        } catch (t: Throwable) {
            Log.w(TAG, "Bundled GTCRN asset '$ASSET_PATH' unavailable: ${t.message}")
            null
        }
    }
}
