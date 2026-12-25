---
description: Build and stage the shared Rust DSP engine (`buds_mic_dsp`) for Windows x64 (`win-wasapi,rnnoise,gtcrn`) and Android ARM64/ARMv7 (`rnnoise,gtcrn,android-jni`, without `win-wasapi`), then verify .NET 11 Windows and Android builds.
---

# Build All Native DSP Targets (`build-dsp-all`)

Use this workflow after editing any crate under `native/buds-mic-dsp/` or `.NET 11 [LibraryImport]` bindings under `GalaxyBudsClient/Interop/` and `GalaxyBudsClient.Platform.Windows/`.

## Prerequisites (Windows PowerShell 5.1)
Ensure the toolchain paths are loaded in the shell:
```powershell
$env:DOTNET_ROOT = "$env:LOCALAPPDATA\Microsoft\dotnet"
$env:PATH = "$env:DOTNET_ROOT;$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:JAVA_HOME = 'C:\Program Files\Android\Android Studio\jbr'
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:ANDROID_NDK_HOME = "$env:ANDROID_HOME\ndk\30.0.16248370"
```

## 1. Check Optional Feature Combinations (0 Warnings Required)
```powershell
cargo check --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --features win-wasapi,rnnoise,gtcrn
cargo check --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --no-default-features --features rnnoise,gtcrn,android-jni
cargo check --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --features dfn3
```

## 2. Build & Stage Windows x64 Native DLL (`buds_mic_dsp.dll` with `win-wasapi,rnnoise,gtcrn`)
```powershell
cargo build --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --release --target x86_64-pc-windows-msvc --features win-wasapi,rnnoise,gtcrn
New-Item -ItemType Directory -Force -Path GalaxyBudsClient.Platform.Windows/runtimes/win-x64/native | Out-Null
Copy-Item native/buds-mic-dsp/target/x86_64-pc-windows-msvc/release/buds_mic_dsp.dll GalaxyBudsClient.Platform.Windows/runtimes/win-x64/native/buds_mic_dsp.dll -Force
```

*(Optional Windows ARM64 cross-build when `aarch64-pc-windows-msvc` MSVC libs are installed:)*
```powershell
cargo build --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --release --target aarch64-pc-windows-msvc --features win-wasapi,rnnoise,gtcrn
```

## 3. Cross-Compile & Stage Android Shared Libraries (`libbuds_mic_dsp.so`, `rnnoise,gtcrn,android-jni` WITHOUT `win-wasapi`)
Run `cargo-ndk` from inside `native/buds-mic-dsp` (required by `cargo-ndk 4.x`):
```powershell
Push-Location native/buds-mic-dsp
cargo ndk -t arm64-v8a -t armeabi-v7a -o ../../android-shizuku-audio/userservice/src/main/jniLibs build -p dsp-ffi --release --no-default-features --features rnnoise,gtcrn,android-jni
Pop-Location
```

## 4. Build & Stage Android Shizuku AARs (`android-shizuku-audio`)
```powershell
Push-Location android-shizuku-audio
.\gradlew.bat test assembleRelease stageForDotNetAndroid --no-daemon
Pop-Location
```

## 5. Verify Managed .NET 11 Windows & Android Builds
```powershell
dotnet build GalaxyBudsClient/GalaxyBudsClient.csproj -r win-x64
dotnet build GalaxyBudsClient.Platform.Windows/GalaxyBudsClient.Platform.Windows.csproj -r win-x64
dotnet build GalaxyBudsClient.Android/GalaxyBudsClient.Android.csproj -r android-arm64 -p:IsAndroid=true
```

## Guardrails
- **Git Binary Hygiene:** Never commit `buds_mic_dsp.dll` or `libbuds_mic_dsp.so` into Git history; they are build-generated and excluded in `.gitignore`.
- **License Hygiene:** Record every newly added crate in `THIRD_PARTY_NOTICES.md`.
