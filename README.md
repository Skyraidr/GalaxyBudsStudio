<h1 align="center">
  Galaxy Buds Studio
</h1>
<h4 align="center">Open-source Windows &amp; Android companion for Samsung Galaxy Buds with real-time AI Mic Studio</h4>

<p align="center">
  <a href="https://github.com/Skyraidr/GalaxyBudsStudio/releases">
    <img alt="GitHub release" src="https://img.shields.io/github/v/release/Skyraidr/GalaxyBudsStudio">
  </a>
  <a href="LICENSE">
    <img alt="License: GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-blue">
  </a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%7C%20Android%207%E2%80%9317-orange">
</p>

**Galaxy Buds Studio** is an open-source, cross-platform companion app for Samsung Galaxy Buds (prioritizing **Galaxy Buds 4 Pro / SM-R640** while supporting the broader Galaxy Buds family). Built as a GPL-3.0 fork of [`timschneeb/GalaxyBudsClient`](https://github.com/timschneeb/GalaxyBudsClient), it adds a shared real-time Rust AI microphone enhancement engine (**Mic Studio**) plus everyday usability upgrades across both **Windows** and **Android (no root required)**.

---

## Key Features

### Mic Studio — Real-Time Tunable AI Microphone Noise Cancellation
- **Simple Mode (default):** Pick **Light (35%)**, **Balanced (65%)**, or **Maximum (85%)** noise cancellation, toggle **Studio Voice Clarity**, or click **1-Click Recommended Setup**.
- **Built-In On-Device AI Denoising (100% local, zero cloud):**
  - **Tier 1 — RNNoise** (`nnnoiseless`, BSD-3): ultra-low-latency pure-Rust neural denoising (`< 22 ms`).
  - **Tier 2 — GTCRN** (MIT, bundled `gtcrn_simple.onnx`): streaming complex-STFT neural speech enhancer for even cleaner background removal.
- **0 ms Broadcast Vocal Compressor & Split-Band De-Esser + 5-Band Parametric Mic EQ:** Makes small Bluetooth earbud mics sound fuller, warmer, and podcast-ready.
- **Advanced Mode:** 0–100% perceptual noise-cancellation slider (`atten_lim_db = 60 × s^1.5`), **Monitor Residual** (listen strictly to removed noise to dial in zero consonant bleed), 30 Hz Dual-FFT spectrum & peak meters, hysteresis RMS/VAD noise gate, and per-app auto-profiles.
- **Android Rootless System-Wide Non-Call Mic Bridge (Android 13–17 via Shizuku):**
  - Enables denoised Buds microphone capture inside apps that normally don't have it (**Samsung Voice Recorder**, **Gemini**, voice notes) without silently falling back to the phone mic.
  - **On-Demand Media Protection:** Automatically stays idle when you aren't recording so Spotify/YouTube stay in crisp high-res audio, and hands cellular SIM calls off cleanly to Samsung's onboard Super Clear Call.
  - **Tier 0 Local Recorder (Android 7–17, no Shizuku required):** Record denoised Buds voice memos directly in the app and share as M4A or WAV.
- **Windows Virtual Mic Engine (Event-Driven WASAPI + Bluetooth Hot-Swap Recovery):**
  - Routes your Buds mic through Rust directly into an external virtual audio cable (such as free **VB-Cable**) for Discord, Teams, Zoom, and OBS.
  - Continuously alive 48 kHz render output keeps calls connected even when your Buds reconnect or switch between HFP and LE Audio mid-call.

### Everyday Earbud Controls & Power-User Upgrades
- **1-Click "Switch Buds Here":** Pull your earbuds to your PC or phone from the Home card, Windows tray / global hotkey, or an **Android Quick Settings tile**.
- **1-Click Curated Music EQ & AutoEQ `.txt` Importer:** Apply tuned 9-band presets (*Harman Reference*, *Clear Vocals*, *Deep Punchy Bass*, *Gaming Footsteps*, *Treble Saver*) or import standard AutoEQ `GraphicEQ` / `ParametricEQ` `.txt` files onto the earbuds' hardware 9-band EQ without overwriting existing Samsung Wearable EQ on connect.
- **Smart Battery & Charging Pin Health Alerts:** Warns when either earbud drops low (customizable threshold) or when L/R battery diverges by 15%+ (detecting unseated case charging pins), plus optional Case 100% Charged alerts.
- **Full Hardware Support:** 5-level ANC strength, Ambient 0–4, Siren Detect, onboard **360 Audio & Head Tracking**, touchpad remapping, Earbud Fit Test, Find My Earbuds, diagnostics, and fail-closed firmware safety guards.
- **1-Click "Restore Samsung Defaults":** Cleanly stops Mic Studio, clears app-applied EQ/touch/profile overrides, and hands control back to Samsung native settings without unpairing your Buds.

---

## Downloads

Grab the latest standalone builds from [**GitHub Releases**](https://github.com/Skyraidr/GalaxyBudsStudio/releases):
- **Windows (`win-x64`):** `GalaxyBudsStudio-win-x64.exe` (self-contained — includes `.NET 11` runtime, native Rust DSP DLL, ONNX Runtime, and bundled GTCRN model; just download and run).
- **Android (`universal`):** `GalaxyBudsStudio-android-universal.apk` (package ID `dev.galaxybudsstudio.android`; installs cleanly alongside the official Samsung Wearable app or upstream GalaxyBudsClient).

---

## Quick Setup

### Android
1. **Standard Mode (No Shizuku, Android 7–17):** Install the APK, pair/select your Buds, grant Bluetooth & Microphone permissions, and use all hardware controls + Tier 0 Local Mic Studio voice memo recorder immediately.
2. **System-Wide Mic Studio (No Root, No PC Needed, Android 13+):** Open **Mic Studio**, follow the built-in **Guided Phone-Only Shizuku Setup** (starts Shizuku using Android's Wireless Debugging right on your phone), tap **Grant Shizuku Permission**, then tap **1-Click Recommended Setup**.
3. **Important:** Close Samsung Wearable / One UI Buds settings while connecting (Samsung's Bluetooth RFCOMM control link allows only one client at a time) and set Galaxy Buds Studio battery usage to **Unrestricted**.

### Windows
1. Launch `GalaxyBudsStudio.exe` for full earbud control, curated EQ / AutoEQ import, tray **Switch Buds Here**, and battery alerts.
2. For **Mic Studio** in Discord / Teams / Zoom / OBS: install the free external [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (the app includes a built-in guided wizard), set Discord's input to `CABLE Output (VB-Audio Virtual Cable)`, and turn off Discord's built-in Krisp so audio isn't double-denoised.

---

## Building From Source

### Prerequisites
- **.NET 11 SDK** (`11.0.100+`) + Android workload (`dotnet workload install android`)
- **Rust** (`1.85+`, Edition 2024) + `cargo-ndk` (for Android `.so` cross-compilation)
- **Android SDK** (API 36/37) + **Android NDK** (r26+) + **JDK 21** (for `android-shizuku-audio` Gradle AAR)

### Build Commands
```powershell
# 1. Build native Rust DSP library (Windows)
cargo build --manifest-path native/buds-mic-dsp/Cargo.toml --release --target x86_64-pc-windows-msvc --features win-wasapi,rnnoise,gtcrn

# 2. Build Windows desktop app
dotnet build GalaxyBudsClient/GalaxyBudsClient.csproj -r win-x64

# 3. Run Rust + .NET test suites
cargo test --manifest-path native/buds-mic-dsp/Cargo.toml --workspace
dotnet test GalaxyBudsClient.Tests/GalaxyBudsClient.Tests.csproj

# 4. Build Android native .so + Shizuku AAR + APK
cargo ndk -t arm64-v8a -t armeabi-v7a -o android-shizuku-audio/userservice/src/main/jniLibs build --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --release --no-default-features --features rnnoise,gtcrn,android-jni
.\android-shizuku-audio\gradlew.bat -p android-shizuku-audio stageForDotNetAndroid
dotnet build GalaxyBudsClient.Android/GalaxyBudsClient.Android.csproj -r android-arm64 -p:IsAndroid=true -p:AndroidPackageFormat=apk -p:EmbedAssembliesIntoApk=true
```

---

## Credits & License
- Licensed under the **GNU General Public License v3.0** ([LICENSE](LICENSE)).
- Upstream Galaxy Buds protocol implementation, Avalonia UI shell, and device specifications are forked from [**timschneeb/GalaxyBudsClient**](https://github.com/timschneeb/GalaxyBudsClient) (by Tim Schneeberger / `@thepbone` and contributors).
- Third-party native, AI model, and library notices are documented in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- *Galaxy Buds Studio is an unofficial, independent open-source project and is not affiliated with Samsung Electronics.*
