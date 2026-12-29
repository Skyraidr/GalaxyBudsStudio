---
description: End-to-end build workflow producing a sideloadable Android APK (`arm64-v8a`) containing Rust `libbuds_mic_dsp.so`, Kotlin/AIDL `android-shizuku-audio` AARs, Shizuku provider, and the Avalonia 12 Android app.
---

# Build Sideloadable Android APK (`build-android-apk`)

## Prerequisites (Windows PowerShell 5.1)
Always point `JAVA_HOME` to Android Studio's JBR 21 (NOT JDK 24):
```powershell
$env:DOTNET_ROOT = "$env:LOCALAPPDATA\Microsoft\dotnet"
$env:PATH = "$env:DOTNET_ROOT;$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:JAVA_HOME = 'C:\Program Files\Android\Android Studio\jbr'
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:ANDROID_NDK_HOME = "$env:ANDROID_HOME\ndk\30.0.16248370"
```

## 1. Cross-Compile `libbuds_mic_dsp.so` (`arm64-v8a` + `armeabi-v7a`)
```powershell
Push-Location native/buds-mic-dsp
cargo ndk -t arm64-v8a -t armeabi-v7a -o ../../android-shizuku-audio/userservice/src/main/jniLibs build -p dsp-ffi --release --no-default-features --features rnnoise,gtcrn,android-jni
Pop-Location
```

## 2. Run Gradle JUnit Tests & Stage Release AARs
```powershell
Push-Location android-shizuku-audio
.\gradlew.bat test assembleRelease stageForDotNetAndroid --no-daemon
Pop-Location
```

## 3. Build Sideloadable Android APK (`android-arm64`)
```powershell
dotnet build GalaxyBudsClient.Android/GalaxyBudsClient.Android.csproj -c Debug -r android-arm64 -p:IsAndroid=true -p:AndroidPackageFormat=apk -p:EmbedAssembliesIntoApk=true
```
The signed debug APK is emitted under:
`GalaxyBudsClient.Android/bin/Debug/net11.0-android37.0/android-arm64/*-Signed.apk`

## 4. Install via ADB
```powershell
& "$env:ANDROID_HOME\platform-tools\adb.exe" install -r GalaxyBudsClient.Android/bin/Debug/net11.0-android37.0/android-arm64/me.timschneeberger.galaxybudsclient.demo-Signed.apk
```

## Guardrails
- Never commit `.so`, `.dll`, `.aar`, or `.apk` artifacts into Git (`git ls-files '*.dll' '*.so' '*.aar' '*.apk'` must remain empty).
