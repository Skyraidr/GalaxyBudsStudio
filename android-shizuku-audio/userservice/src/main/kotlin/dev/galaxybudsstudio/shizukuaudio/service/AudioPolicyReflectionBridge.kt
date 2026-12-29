package dev.galaxybudsstudio.shizukuaudio.service

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Build
import android.util.Log

/**
 * Reflective bridge to Android's hidden `android.media.audiopolicy.AudioPolicy` APIs
 * (`MIX_TYPE_RECORDERS` + `ROUTE_FLAG_LOOP_BACK` virtual microphone injection).
 *
 * Strictly gated to Android 13+ (`SDK_INT >= 33`) where UID 2000 (`shell`) holds
 * `MODIFY_AUDIO_ROUTING`. Always enforces `RULE_EXCLUDE_UID` for BOTH `hostAppUid` and `2000`.
 */
class AudioPolicyReflectionBridge(
    private val context: Context,
    private val audioManager: AudioManager
) {
    companion object {
        private const val TAG = "BudsAudioPolicyBridge"
        private const val RULE_MATCH_CAPTURE_PRESET = 0x2
        private const val RULE_EXCLUDE_UID = 0x8004 // RULE_EXCLUSION_MASK (0x8000) | RULE_MATCH_UID (0x4)
        private const val MIX_TYPE_RECORDERS = 1
        private const val ROUTE_FLAG_LOOP_BACK = 0x2
        private const val MIX_ROUTE_FLAG_DISALLOWS_PREFERRED_DEVICE = 0x8

        // Process-wide registry so a previous BudsAudioUserService instance (e.g. after the host
        // app was force-stopped or rebound into the same UID 2000 Shizuku process) can NEVER leave
        // an orphaned AudioPolicy mix ahead of the new active mix in AudioPolicyManager.
        private val processLock = Any()
        private val activeProcessPolicies = mutableListOf<Pair<AudioManager, Any>>()
        private val activeProcessTracks = mutableListOf<AudioTrack>()

        fun unregisterAllProcessPolicies() {
            val tracksCopy: List<AudioTrack>
            val policiesCopy: List<Pair<AudioManager, Any>>
            synchronized(processLock) {
                tracksCopy = activeProcessTracks.toList()
                activeProcessTracks.clear()
                policiesCopy = activeProcessPolicies.toList()
                activeProcessPolicies.clear()
            }
            for (t in tracksCopy) {
                try {
                    t.pause()
                    t.flush()
                    t.stop()
                } catch (_: Throwable) {
                } finally {
                    try {
                        t.release()
                    } catch (_: Throwable) {
                    }
                }
            }
            if (policiesCopy.isNotEmpty()) {
                Log.i(TAG, "Cleaning up ${policiesCopy.size} active/orphaned AudioPolicy instance(s) in process")
            }
            for ((am, pol) in policiesCopy) {
                try {
                    val policyClass = Class.forName("android.media.audiopolicy.AudioPolicy")
                    val unregisterMethod = AudioManager::class.java.getMethod("unregisterAudioPolicy", policyClass)
                    unregisterMethod.invoke(am, pol)
                } catch (t: Throwable) {
                    Log.w(TAG, "Error unregistering process AudioPolicy: ${t.message}")
                }
            }
        }
    }

    private var registeredPolicy: Any? = null
    private var registeredMix: Any? = null
    var injectionTrack: AudioTrack? = null
        private set

    val isRegistered: Boolean
        get() = registeredPolicy != null && injectionTrack != null

    fun register(spec: AudioPolicyRuleSpec, sampleRateHz: Int): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            Log.w(TAG, "AudioPolicy virtual mic requires Android 13+ (API 33); current=${Build.VERSION.SDK_INT}")
            return false
        }

        unregister()
        // Guarantee zero orphaned mixes from any prior Binder instance in this UID 2000 process
        unregisterAllProcessPolicies()

        return try {
            val mixingRuleBuilderClass = Class.forName("android.media.audiopolicy.AudioMixingRule\$Builder")
            val mixingRuleBuilder = mixingRuleBuilderClass.getDeclaredConstructor().newInstance()

            // 1. Add intercepted capture presets (AudioAttributes with internal capture preset)
            val addMixRuleMethod = mixingRuleBuilderClass.getMethod(
                "addMixRule",
                Int::class.javaPrimitiveType,
                Any::class.java
            )
            val excludeMixRuleMethod = mixingRuleBuilderClass.getMethod(
                "excludeMixRule",
                Int::class.javaPrimitiveType,
                Any::class.java
            )

            val setInternalCapturePreset = AudioAttributes.Builder::class.java.getMethod(
                "setInternalCapturePreset",
                Int::class.javaPrimitiveType
            )

            for (preset in spec.interceptedCapturePresets) {
                val attrBuilder = AudioAttributes.Builder()
                setInternalCapturePreset.invoke(attrBuilder, preset)
                val attrs = attrBuilder.build()
                addMixRuleMethod.invoke(mixingRuleBuilder, RULE_MATCH_CAPTURE_PRESET, attrs)
            }

            // 2. Anti-loopback guard: ALWAYS exclude both hostAppUid AND UID 2000 (shell)
            val ruleMatchUid = 0x4
            for (uid in spec.excludedUids) {
                excludeMixRuleMethod.invoke(mixingRuleBuilder, ruleMatchUid, Integer.valueOf(uid))
            }

            val mixingRule = mixingRuleBuilderClass.getMethod("build").invoke(mixingRuleBuilder)

            // 3. Build AudioMix (strictly ENCODING_PCM_16BIT, MONO, MIX_TYPE_RECORDERS, ROUTE_FLAG_LOOP_BACK)
            val audioMixBuilderClass = Class.forName("android.media.audiopolicy.AudioMix\$Builder")
            val mixingRuleClass = Class.forName("android.media.audiopolicy.AudioMixingRule")
            val mixBuilder = audioMixBuilderClass
                .getDeclaredConstructor(mixingRuleClass)
                .newInstance(mixingRule)

            val pcm16Format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRateHz)
                .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                .build()

            audioMixBuilderClass.getMethod("setFormat", AudioFormat::class.java)
                .invoke(mixBuilder, pcm16Format)

            var routeFlags = ROUTE_FLAG_LOOP_BACK
            if (spec.disallowPreferredDevice) {
                routeFlags = routeFlags or MIX_ROUTE_FLAG_DISALLOWS_PREFERRED_DEVICE
            }

            try {
                audioMixBuilderClass.getMethod("setRouteFlags", Int::class.javaPrimitiveType)
                    .invoke(mixBuilder, routeFlags)
            } catch (ex: Throwable) {
                // Fallback without MIX_ROUTE_FLAG_DISALLOWS_PREFERRED_DEVICE if OEM rejects flag
                Log.w(TAG, "Route flag 0x${routeFlags.toString(16)} rejected; retrying ROUTE_FLAG_LOOP_BACK only: ${ex.message}")
                audioMixBuilderClass.getMethod("setRouteFlags", Int::class.javaPrimitiveType)
                    .invoke(mixBuilder, ROUTE_FLAG_LOOP_BACK)
            }

            val audioMix = audioMixBuilderClass.getMethod("build").invoke(mixBuilder)

            // 4. Build and register AudioPolicy
            val policyBuilderClass = Class.forName("android.media.audiopolicy.AudioPolicy\$Builder")
            val policyBuilder = policyBuilderClass
                .getDeclaredConstructor(Context::class.java)
                .newInstance(context)

            val audioMixClass = Class.forName("android.media.audiopolicy.AudioMix")
            policyBuilderClass.getMethod("addMix", audioMixClass).invoke(policyBuilder, audioMix)
            val policy = policyBuilderClass.getMethod("build").invoke(policyBuilder)

            val policyClass = Class.forName("android.media.audiopolicy.AudioPolicy")
            val registerMethod = AudioManager::class.java.getMethod("registerAudioPolicy", policyClass)
            val rc = (registerMethod.invoke(audioManager, policy) as? Int) ?: -1
            if (rc != 0) {
                Log.e(TAG, "AudioManager.registerAudioPolicy failed with code=$rc")
                return false
            }

            // 5. Create injector AudioTrack that feeds denoised PCM16 into AudioFlinger's virtual mic mix.
            // On Android 14-16 Shizuku UserService (UID 2000), AOSP AudioPolicy.createAudioTrackSource()
            // does not call AudioTrack.Builder.setContext(fakeContext), so AudioFlinger rejects the track
            // with EX_SECURITY (uid=2000 vs host packageName). Build via AudioTrack.Builder().setContext(context)
            // first on API 31+, falling back to createAudioTrackSource() on older/custom builds.
            var track: AudioTrack? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                createShellAttributedInjectionTrack(policyClass, audioMixClass, audioMix, sampleRateHz)
            } else {
                null
            }
            if (track == null || track.state != AudioTrack.STATE_INITIALIZED) {
                track?.release()
                val createTrackMethod = policyClass.getMethod("createAudioTrackSource", audioMixClass)
                track = createTrackMethod.invoke(policy, audioMix) as? AudioTrack
            }
            if (track == null || track.state != AudioTrack.STATE_INITIALIZED) {
                Log.e(TAG, "Both shell-attributed AudioTrack and createAudioTrackSource returned null/uninitialized track")
                track?.release()
                unregisterPolicyInternal(policy)
                return false
            }

            track.play()
            registeredPolicy = policy
            registeredMix = audioMix
            injectionTrack = track
            synchronized(processLock) {
                activeProcessPolicies.add(audioManager to policy)
                activeProcessTracks.add(track)
            }
            Log.i(
                TAG,
                "Registered AudioPolicy virtual mic (mode=${spec.routingMode}, sr=$sampleRateHz, excludedUids=${spec.excludedUids}, presets=${spec.interceptedCapturePresets})"
            )
            true
        } catch (t: Throwable) {
            Log.e(TAG, "Failed to register AudioPolicy virtual mic: ${t.javaClass.simpleName}: ${t.message}", t)
            unregister()
        // Guarantee zero orphaned mixes from any prior Binder instance in this UID 2000 process
        unregisterAllProcessPolicies()
            false
        }
    }

    fun unregister() {
        val track = injectionTrack
        injectionTrack = null
        try {
            track?.pause()
            track?.flush()
            track?.stop()
        } catch (_: Throwable) {
        } finally {
            try {
                track?.release()
            } catch (_: Throwable) {
            }
        }

        val policy = registeredPolicy
        registeredPolicy = null
        registeredMix = null
        synchronized(processLock) {
            if (track != null) activeProcessTracks.remove(track)
            if (policy != null) activeProcessPolicies.removeAll { it.second === policy }
        }
        if (policy != null) {
            unregisterPolicyInternal(policy)
        }
    }

    private fun createShellAttributedInjectionTrack(
        policyClass: Class<*>,
        audioMixClass: Class<*>,
        audioMix: Any,
        sampleRateHz: Int
    ): AudioTrack? {
        return try {
            val registration = audioMixClass.getMethod("getRegistration").invoke(audioMix) as? String
            if (registration.isNullOrBlank()) {
                Log.w(TAG, "AudioMix.getRegistration() returned empty string")
                return null
            }

            val tag = try {
                val addrMethod = policyClass.getDeclaredMethod("addressForTag", audioMixClass)
                addrMethod.isAccessible = true
                (addrMethod.invoke(null, audioMix) as? String) ?: "addr=$registration"
            } catch (_: Throwable) {
                "addr=$registration"
            }

            val usageVirtualSource = try {
                AudioAttributes::class.java.getField("USAGE_VIRTUAL_SOURCE").getInt(null)
            } catch (_: Throwable) {
                15 // AudioAttributes.USAGE_VIRTUAL_SOURCE
            }

            val attrBuilder = AudioAttributes.Builder()
            // setUsage(USAGE_VIRTUAL_SOURCE) or setSystemUsage depending on Android SDK hidden API
            try {
                AudioAttributes.Builder::class.java
                    .getMethod("setUsage", Int::class.javaPrimitiveType)
                    .invoke(attrBuilder, usageVirtualSource)
            } catch (_: Throwable) {
                AudioAttributes.Builder::class.java
                    .getMethod("setSystemUsage", Int::class.javaPrimitiveType)
                    .invoke(attrBuilder, usageVirtualSource)
            }
            AudioAttributes.Builder::class.java
                .getMethod("addTag", String::class.java)
                .invoke(attrBuilder, tag)
            val attrs = attrBuilder.build()

            val outFormat = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRateHz)
                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                .build()

            val minBuf = AudioTrack.getMinBufferSize(
                sampleRateHz,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(1280)

            val trackBuilder = AudioTrack.Builder()
                .setAudioAttributes(attrs)
                .setAudioFormat(outFormat)
                .setBufferSizeInBytes(minBuf * 2)
                .setTransferMode(AudioTrack.MODE_STREAM)

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                trackBuilder.setContext(context)
            }

            val track = trackBuilder.build()
            if (track.state == AudioTrack.STATE_INITIALIZED) {
                Log.i(TAG, "Created shell-attributed virtual mic injector AudioTrack (tag=$tag, sr=$sampleRateHz)")
                track
            } else {
                Log.w(TAG, "Shell-attributed AudioTrack not initialized (state=${track.state})")
                track.release()
                null
            }
        } catch (t: Throwable) {
            Log.w(TAG, "Shell-attributed injector AudioTrack failed: ${t.javaClass.simpleName}: ${t.message}")
            null
        }
    }

    private fun unregisterPolicyInternal(policy: Any) {
        try {
            val policyClass = Class.forName("android.media.audiopolicy.AudioPolicy")
            val unregisterMethod = AudioManager::class.java.getMethod("unregisterAudioPolicy", policyClass)
            unregisterMethod.invoke(audioManager, policy)
            Log.i(TAG, "Unregistered AudioPolicy virtual mic cleanly")
        } catch (t: Throwable) {
            Log.w(TAG, "Error unregistering AudioPolicy: ${t.message}")
        }
    }
}
