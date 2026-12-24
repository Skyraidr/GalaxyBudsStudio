---
name: rust-cross-compile-ndk
description: Build and cross-compile the shared Rust DSP engine (native/buds-mic-dsp) for Windows x64/ARM64 DLLs and Android arm64-v8a/armeabi-v7a shared libraries using cargo-ndk.
---

# Rust Cross-Compilation & Android NDK Build (`native/buds-mic-dsp`)

Use this skill when building, testing, or packaging the Rust DSP workspace (`native/buds-mic-dsp`) for Windows and Android targets.

## Target Outputs
- **Windows x64:** `GalaxyBudsClient.Platform.Windows/runtimes/win-x64/native/buds_mic_dsp.dll`
- **Windows ARM64:** `GalaxyBudsClient.Platform.Windows/runtimes/win-arm64/native/buds_mic_dsp.dll`
- **Android ARM64:** `android-shizuku-audio/userservice/src/main/jniLibs/arm64-v8a/libbuds_mic_dsp.so` (and `GalaxyBudsClient.Android/libs/arm64-v8a/libbuds_mic_dsp.so` for Tier 0 local mode)
- **Android ARMv7:** `android-shizuku-audio/userservice/src/main/jniLibs/armeabi-v7a/libbuds_mic_dsp.so`

## Prerequisites
1. Rust toolchain (Edition 2024 capable, `rustup` + `cargo`).
2. Rust targets:
   ```powershell
   rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc aarch64-linux-android armv7-linux-androideabi
   ```
3. `cargo-ndk`:
   ```powershell
   cargo install cargo-ndk
   ```
4. Android NDK installed (NDK r26+ recommended) with `ANDROID_NDK_HOME` pointing to the NDK root.

## Build Commands (Windows PowerShell)
### Run Unit & Zero-Allocation / Latency Tests
```powershell
cargo test --manifest-path native/buds-mic-dsp/Cargo.toml --workspace
```

### Build Windows Native DLL (`dsp-ffi` with `win-wasapi,rnnoise,gtcrn`)
```powershell
cargo build --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --release --target x86_64-pc-windows-msvc --features win-wasapi,rnnoise,gtcrn
```

### Build Android JNI `.so` Libraries (`dsp-ffi` with `rnnoise,gtcrn,android-jni`, excluding `win-wasapi`)
```powershell
Push-Location native/buds-mic-dsp
cargo ndk -t arm64-v8a -t armeabi-v7a -o ../../android-shizuku-audio/userservice/src/main/jniLibs build -p dsp-ffi --release --no-default-features --features rnnoise,gtcrn,android-jni
Pop-Location
```

## Guardrails
- Keep `dsp-win-wasapi` strictly gated behind Windows targets (`#[cfg(target_os = "windows")]` or feature flags) so Android builds never pull in Windows WASAPI crates.
- Configure ONNX Runtime (`ort`) with `ORT_SEQUENTIAL`, `intra_op=1`, `inter_op=1`, and spin-wait disabled.
- Verify every newly added crate license is GPL-3.0 compatible and record it in `THIRD_PARTY_NOTICES.md`.
