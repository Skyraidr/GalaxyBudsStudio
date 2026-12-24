---
name: android-shizuku-audiopolicy
description: Implement and verify the Android local fallback recorder and rootless Shizuku UserService AudioPolicy virtual microphone bridge for Android 13-17.
---

# Android Mic Studio & Shizuku `AudioPolicy` Bridge (`android-shizuku-audio`)

Use this skill when working on the Gradle/Kotlin/AIDL modules (`:aidl`, `:userservice`, `:client`) and Android integration in `GalaxyBudsClient.Android`.

## Tiered Delivery Model
1. **Tier 0 (Zero-Shizuku Fallback — Always Works):**
   - In-app Mic Studio Voice Memo, live monitor, and share-sheet exporter (`M4A`/`WAV`).
   - Captures from Buds via `AudioSource.VOICE_COMMUNICATION` + `AudioManager.setCommunicationDevice()`.
   - Includes `Codecobo`-style A2DP codec/sample-rate restorer.
2. **Tier 1 (Rootless Shizuku `UserService`, UID 2000 — Android 13–17):**
   - Privileged audio loop runs inside the Shizuku `UserService`, loading `libbuds_mic_dsp.so` directly via JNI (no PCM over Binder/AIDL or C# FFI).
   - **Caller Security:** Enforce `verifyCaller()` signing-certificate pinning on every Binder entry.
   - **Context Compatibility:** Use `FakeContext` with `com.android.shell` `AttributionSource` plus reflective fallback for Android 14–16+ hidden API changes.
   - **PCM Format:** Enforce `AudioFormat.ENCODING_PCM_16BIT`.

## Dual-Mode Anti-Loopback Partitioning
Always apply `AudioMixingRule.RULE_EXCLUDE_UID` for **both** the host app UID **and** UID `2000` (`shell`).

1. **Non-Call Mode (Default — Voice Recorder, WhatsApp Voice Notes, Gemini):**
   - Policy intercepts: `MIC`, `VOICE_RECOGNITION`, `DEFAULT`, `CAMCORDER`.
   - Raw Buds capture: `AudioSource.VOICE_COMMUNICATION` + `AudioManager.setCommunicationDevice()` (prefer `TYPE_BLE_HEADSET`, fallback `TYPE_BLUETOOTH_SCO`).
   - Wait ~500 ms post-callback settle, run a silent `AudioTrack(USAGE_VOICE_COMMUNICATION)` primer (prevents the zero-PCM bug on LE Audio HALs), and confirm non-zero PCM before signaling live.
   - Runs SM-R640 onboard **Super Clear Call** in Hybrid Boost mode layered with the Rust 0–100% DSP slider. Provide an optional **Experimental Raw LE Audio** toggle (`AudioSource.MIC` + `setPreferredDevice(TYPE_BLE_HEADSET)`).
2. **VoIP Mode (Experimental Toggle — Discord, WhatsApp, Teams, Zoom):**
   - Policy intercepts: `VOICE_COMMUNICATION` (with `MIX_ROUTE_FLAG_DISALLOWS_PREFERRED_DEVICE` where supported).
   - Raw Buds capture: `MIC` / `UNPROCESSED` bound to active BT input, monitored by `AudioRecordingCallback` -> `isClientSilenced()` watchdog. Warn user to disable in-app Krisp/WebRTC NS.

## Media Protection & Cellular Safety Guard
- **Idle Media Mode by Default:** Keep `clearCommunicationDevice()` released so A2DP/LE Audio media playback remains high-resolution.
- **On-Demand Auto-Trigger + Grace Period:** Activate on whitelisted recorder/assistant triggers; hold the link for **10–15 s** after recording stops to avoid repeating ~2.5 s LE Audio `CONV` bring-up between back-to-back Gemini prompts, then call `clearCommunicationDevice()`.
- **Pre-Warm Trigger:** Expose a Quick Settings Tile and a Galaxy Buds 4 Pro custom pinch-hold action that pre-warms the `CONV` link and plays a brief chime once non-zero PCM arrives.
- **Cellular Safety Guard (Mandatory):** Monitor `TelephonyCallback` / `PhoneStateListener`; on `CALL_STATE_OFFHOOK`, immediately tear down the `AudioPolicy` virtual mic and release communication device routing so cellular SIM calls hand off cleanly to SM-R640 hardware. Never attempt SIM uplink injection.
