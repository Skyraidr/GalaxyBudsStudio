# Galaxy Buds Studio — Master Implementation Plan (`PLAN.md`)

## 1. Mission & Scope
Fork `timschneeb/GalaxyBudsClient` (release `6.0.0`, commit `aad1453`, GPL-3.0, .NET 11 / Avalonia 12) into an open-source **Windows + Android** power-user controller for Samsung Galaxy Buds (prioritizing **Galaxy Buds 4 Pro / SM-R640**) with a real-time, user-tunable microphone noise-cancellation pipeline (**Mic Studio**).

### Hard Non-Goals (Do Not Attempt)
- **No Windows Capture APO** (Equalizer-APO style): broken by VoIP RAW mode, Windows 11 BT HFP telephony conflicts, `audiodg.exe` real-time/ONNX restrictions, and 10-failure SysFx auto-disable.
- **No Android Cellular SIM Call Injection**: cellular uplink routes directly to the baseband modem outside AudioFlinger. Always auto-suspend virtual mic on `CALL_STATE_OFFHOOK` and hand off to SM-R640 onboard Super Clear Call.
- **No Rootless SSC / SSC-UHQ or SSC Gaming Mode** on Windows or non-Samsung Android (host A2DP stack lacks the proprietary SSC encoder).
- **No Bundling VB-Cable Binaries**: strictly forbidden by GPL-3.0 and VB-Audio licensing. Treat VB-Cable strictly as an external user-installed OS audio endpoint.

---

## 2. Locked Tech Stack & License Compliance
- **Overall License:** `GPL-3.0` (compatible with MIT, BSD-2/3, Apache-2.0, and standard MPL-2.0). Never link GPL-2.0-only or AGPL-3.0 code. Maintain `THIRD_PARTY_NOTICES.md`.
- **Control Plane & UI:** C# / .NET 11 / Avalonia 12 (forked from `GalaxyBudsClient` 6.0.0).
- **Shared Native DSP Core:** Rust (Edition 2024) Cargo workspace (`native/buds-mic-dsp`, `cdylib`) compiled to:
  - Windows: `runtimes/win-x64/native/buds_mic_dsp.dll` (and `win-arm64`)
  - Android: `libs/{arm64-v8a,armeabi-v7a}/libbuds_mic_dsp.so` via `cargo-ndk`
- **C# <-> Rust Bridge:** Zero-allocation `.NET 11` `[LibraryImport]` + `NativeLibrary.SetDllImportResolver`. PCM audio **never** crosses C# FFI on Windows (Rust owns WASAPI threads) or inside Android's privileged service (loaded via JNI directly in the Shizuku `UserService`). C# only writes atomic parameter structs and polls 30 Hz meter snapshots.

---

## 3. Unified Architecture

### Plane A: Hardware Control Plane (`.NET 11 / Avalonia 12`)
- **SM-R640 RFCOMM/SPP (`2e73a4ad-332d-41fc-90e2-16bef06523f2`):** Resolve channel dynamically via SDP. Framing: `0xFD | 2B LE header | msgID | payload | CRC16-XMODEM (0x1021, init 0x0000) | 0xDD`. Only one app may hold the SPP socket at a time.
- **6.0.0 Features Preserved & Hardened:** 5-level ANC strength, Ambient 0–4, 9-band custom EQ (fix Issue #720 by reading cached earbud EQ before writes), Voice Detect, stem pinch/swipe remapping (merge opposite-ear state before single-ear writes), 360 Audio + head tracking (audit commit `aad1453` where the 360 Audio entry was hidden), Adapt Sound, Voice Commands, Fit Test, Find My Earbuds, diagnostics, and automatic re-application of the volatile account-free multipoint version marker on every reconnect (PR #729/#790).
- **Protocol Verification Tasks:** Confirm SM-R640 Siren Detect byte offset and verify 360 Audio toggle against physical hardware; enforce strict `R640XXU0...` model lock before any FOTA write.
- **Power-User Extras:**
  - Per-app ANC / EQ / Mic Studio auto-profiles (Windows: `SetWinEventHook` + `IAudioSessionManager2`; Android: `UsageStatsManager` + `AudioRecordingCallback`).
  - Live Bluetooth Profile/Codec & Double-Denoise Conflict HUD (detects 8 kHz CVSD vs. 16 kHz HFP mSBC vs. 32/48 kHz LE Audio LC3, and warns if Windows Voice Clarity / `PKEY_AudioEndpoint_Disable_SysFx` is active).
  - AutoEQ 9-band importer + anti-fake hardware verification (UUID + build info + L/R serial check).

### Plane B: Shared Rust DSP Engine (`native/buds-mic-dsp`)
**Signal Chain Order (strictly zero heap allocations / zero locks in `process()`):**
1. **120 Hz 2nd-Order Butterworth High-Pass Filter** (`Q = 0.7071`, Direct Form I) — strips wind and stem-touch rumble before neural inference.
2. **Polyphase Windowed-Sinc FIR Resampler In** (`rubato` or SpeexDSP quality 5–7; 0.7–3.3 ms delay, 77–95 dB image rejection) — handles dynamic 8 / 16 / 32 / 48 kHz Bluetooth rates without aliasing fricatives.
3. **Tiered Neural Speech Enhancer:**
   - **Tier 1 (Default — Low Latency, ~14.2–21.2 ms software delay):** Pure-Rust **RNNoise** (`nnnoiseless`, BSD-3, 48 kHz, 10 ms hop, built-in VAD, weights embedded).
   - **Tier 2 (HFP 16 kHz & Mobile Quality, ~36.8–44.2 ms software delay):** **GTCRN** (MIT, ONNX via `ort`, 16 kHz, 32 ms window / 16 ms hop, 48.2K params, user-fetched/bundled MIT weights, `ORT_SEQUENTIAL`, `intra_op=1`, `inter_op=1`, spin-wait disabled).
   - **Tier 3 (Optional Desktop LE Audio Studio, ~25.9–32.6 ms software delay):** **DeepFilterNet3_ll** zero-lookahead (48 kHz, user-fetched weights with license prompt).
4. **Exact 0–100% Suppression Strength Slider Math (`s in [0.0, 1.0]`):**
   - Perceptual attenuation limit (dB) and linear gain floor:
     - `atten_lim_db(s) = 60.0 * s^1.5` (50% -> 21.2 dB / `0.0870`; 100% -> 60.0 dB / `0.0010`)
     - `g_min(s) = 10^(-atten_lim_db(s) / 20.0)`
     - Smooth `g_min` per sample with a 1-pole exponential filter (`tau ≈ 10 ms`) to prevent zipper noise.
   - Spectral gain clamping & temporal decay (RNNoise / band-gain path):
     - `G_clamped(k, t) = max(G_raw(k, t), g_min(s))`
     - `G_smooth(k, t) = max(G_clamped(k, t), 0.6 * G_smooth(k, t-1))`
     - Subtle comfort floor: ~20 dB below estimated room noise, capped at `-80 dBFS`.
   - Progressive post-filter engagement:
     - `beta(s) = 0.0` for `s < 0.6`; `beta(s) = 0.02 * (s - 0.6) / 0.4` for `s >= 0.6`.
   - **Sample-Exact Phase-Aligned Wet/Dry Mix (Zero Comb Filtering):**
     - Maintain a dry FIFO delay line matching exact integer sample latency `D_total = D_stft + D_lookahead + D_resamp_in + D_resamp_out` (verified via offline cross-correlation lag tests).
     - `y_final[n] = (1.0 - g_min(s)) * y_enh[n] + g_min(s) * x[n - D_total]`
     - **Monitor Residual Mode:** `r[n] = x[n - D_total] - y_final[n]` (lets users hear only what is being stripped so they can dial just below consonant clipping).
5. **Polyphase Resampler Out** -> **Hysteresis RMS/VAD Noise Gate** -> **5-Band Parametric Mic EQ** -> **Makeup Gain & -1 dBFS Safety Limiter** (instant attack, 100 ms release).
6. **Telemetry Snapshot (30 Hz):** Pre/post FFT magnitudes, VAD-gated NR-dB reduction, 1.5 s peak-hold dBFS.

### Plane C1: Windows Audio Engine (`dsp-win-wasapi`)
- **Stack:** `wasapi-rs` (event-driven shared mode) + MMCSS `Pro Audio` thread priority (`AvSetMmThreadCharacteristicsW`) + lock-free SPSC `ringbuf`.
- **Decoupled Hot-Swap State Machine:**
  - Keep the virtual-cable **render thread continuously alive** at 48 kHz; on ringbuf underrun, apply a 5 ms fade-out to silence so Discord/Teams never lose the mic device.
  - On `IMMNotificationClient` change or `AUDCLNT_E_DEVICE_INVALIDATED (0x88890004)`: drop capture `IAudioClient`, debounce 200 ms for BT HFP (16 kHz) <-> LE Audio (32 kHz) settle, re-enumerate Buds endpoint, read new mix format, reconfigure input resampler, clear STFT overlap state, and resume with a 10 ms fade-in.
- **Virtual Mic Sink:**
  - **v1.0 Launch:** Guided auto-detection wizard for user-installed **VB-Cable** (or Voicemeeter / any virtual cable), including a post-install check reminding users to restore their default playback device.
  - **Phase 5 Bonus:** Separate MIT repo `BudsMicDriver` (forked from `VirtualDrivers/Virtual-Audio-Driver` / `Unitra.Mic.Driver`) pursuing Microsoft Hardware Dev Center attestation signing.

### Plane C2: Android Audio Engine (`android-shizuku-audio` AAR + Local Fallback)
- **Tier 0 (Zero-Shizuku Fallback — Always Works):** In-app Mic Studio Voice Memo, live monitor, and share-sheet exporter (`M4A`/`WAV`) capturing from Buds via `VOICE_COMMUNICATION` + `setCommunicationDevice()`, plus `Codecobo`-style A2DP codec/sample-rate restorer.
- **Tier 1 (Rootless Shizuku `UserService`, UID 2000 — Android 13–17):**
  - Host privileged audio loop in a Shizuku `UserService` with `verifyCaller()` signing-cert pinning and `FakeContext` (`com.android.shell` AttributionSource + Android 14–16 reflective fallback). Enforce `ENCODING_PCM_16BIT`.
  - **Dual-Mode Anti-Loopback Partitioning (always apply `RULE_EXCLUDE_UID` for both host app UID AND UID 2000):**
    1. **Non-Call Mode (Default — High Reliability for Voice Recorder, WhatsApp Voice Notes, Gemini):**
       - *Policy intercepts:* `MIC`, `VOICE_RECOGNITION`, `DEFAULT`, `CAMCORDER`.
       - *Raw Buds capture:* Opens `AudioSource.VOICE_COMMUNICATION`, invokes `AudioManager.setCommunicationDevice()` (preferring `TYPE_BLE_HEADSET`, fallback `TYPE_BLUETOOTH_SCO`), waits ~500 ms post-callback settle, runs a silent `AudioTrack(USAGE_VOICE_COMMUNICATION)` primer (prevents zero-PCM bug on LE Audio HALs), and verifies non-zero PCM before signaling live.
       - *Result:* Prevents Android from silently falling back to the phone mic, intentionally triggers SM-R640 onboard **Super Clear Call** (VPU + AI + Super Wideband) in **Hybrid Boost** mode, layered with our tunable Rust 0–100% DSP slider. Offer an optional **Experimental Raw LE Audio** toggle (`AudioSource.MIC` + `setPreferredDevice(TYPE_BLE_HEADSET)`) for devices where users want to bypass onboard call filtering.
    2. **VoIP Mode (Experimental Toggle — Discord, WhatsApp, Teams, Zoom):**
       - *Policy intercepts:* `VOICE_COMMUNICATION` (with `MIX_ROUTE_FLAG_DISALLOWS_PREFERRED_DEVICE` where supported).
       - *Raw Buds capture:* Opens `MIC` / `UNPROCESSED` bound to active BT input, monitored by `AudioRecordingCallback` -> `isClientSilenced()` watchdog. Warn user to disable in-app Krisp/WebRTC NS.
  - **On-Demand Media Protection State Machine:**
    - Stay in **Idle (Media) Mode** by default (`clearCommunicationDevice()` released so A2DP/LE Audio media stays high-res).
    - **Auto-Trigger:** Detect whitelisted non-call apps via `AudioRecordingCallback` / `AudioPolicy`, hold link for a **10–15 s idle grace period** after stop (avoids repeating the ~2.5 s LE Audio `CONV` bring-up between back-to-back Gemini prompts), then call `clearCommunicationDevice()`.
    - **Pre-Warm Trigger (Zero Clipped Words):** Quick Settings Tile + Buds 4 Pro custom pinch-hold action pre-warms the `CONV` link before hitting record and plays a tiny chime once non-zero PCM arrives.
  - **Cellular Safety Guard:** Telephony listener detects `CALL_STATE_OFFHOOK` -> immediately tears down `AudioPolicy` virtual mic and hands off cleanly to SM-R640 hardware.

---

## 4. Target Repository Layout
```text
.agent/
  rules/                     # GPL-3.0, zero-alloc DSP, no VB-Cable vendoring, FOTA lock
  skills/                    # rust-cross-compile-ndk, dotnet11-libraryimport-ffi,
                             # android-shizuku-audiopolicy, wasapi-bt-hotswap
  workflows/                 # build-dsp-all, verify-comb-filter-latency, test-spp-sm-r640
GalaxyBudsClient/            # Shared .NET 11 / Avalonia 12 UI, SPP protocol, MicStudio/, Interop/
GalaxyBudsClient.Platform.Windows/
GalaxyBudsClient.Android/
android-shizuku-audio/       # Gradle/Kotlin/AIDL (:aidl, :userservice, :client) -> AAR
native/buds-mic-dsp/         # Rust workspace: dsp-core, dsp-win-wasapi, dsp-ffi
../BudsMicDriver/            # Separate MIT repo (Phase 5 only)
```

---

## 5. Phased Execution Gates
- **Phase 1 — Fork Baseline, Antigravity Guardrails & SM-R640 Audit:** Fork `GalaxyBudsClient` at release `6.0.0` (`aad1453`), add `.agent/rules/` and starter skills, verify clean Windows x64 + Android ARM64 builds, fix EQ overwrite (#720), verify Siren Detect & 360 Audio on SM-R640, commit SPP unit tests. *Gate: 100% test pass + live SM-R640 SPP telemetry on Win & Android.*
- **Phase 2 — Shared Rust DSP Core (`buds-mic-dsp`):** Build `dsp-core`, `dsp-ffi`, and `.NET 11` `[LibraryImport]` bindings with RNNoise + GTCRN + exact delay-aligned 0–100% slider math. *Gate: Impulse/speech-plus-noise tests pass zero comb filtering, <22 ms RNNoise software latency, and 0 heap allocations in `process()`.*
- **Phase 3 — Windows WASAPI Engine & Mic Studio UI:** Build `dsp-win-wasapi` hot-swap state machine, Avalonia 12 Mic Studio tab (slider, gate, EQ, dual FFT, Residual Monitor, Codec/Double-Denoise HUD), per-app auto-profiles, and VB-Cable setup wizard. *Gate: Stress-test Discord/Teams cycling HFP 16 kHz <-> LE Audio 32 kHz with zero crashes or deadlocks.*
- **Phase 4 — Android Local Mic Studio & Shizuku On-Demand Bridge:** Build `android-shizuku-audio` AAR, ship zero-Shizuku Local Recorder/Exporter first, then wire Shizuku `UserService` Non-Call Mode (Hybrid Boost + silence primer + Pre-Warm Tile/Pinch + media restore), Experimental VoIP Mode (`isClientSilenced()` watchdog), `CALL_STATE_OFFHOOK` guard, and Codecobo A2DP restorer. *Gate: Verified device matrix on Android 16/17 covering voice recorders, Gemini voice prompts, VoIP, LE Audio recovery, and SIM call handoff.*
- **Phase 5 — CI/CD, Release & Optional Native Windows Driver:** GitHub Actions release builds (Win x64/ARM64, Android APK splits, `THIRD_PARTY_NOTICES.md`, SHA-256), plus separate `BudsMicDriver` repo if pursuing Microsoft Hardware Dev Center attestation.
