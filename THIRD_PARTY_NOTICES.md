# Third-Party Notices

Galaxy Buds Studio is licensed under the **GNU General Public License v3.0 (GPL-3.0)**. See [LICENSE](LICENSE).

All linked libraries, crates, and bundled assets must use GPL-3.0-compatible licenses (MIT, BSD-2-Clause, BSD-3-Clause, Apache-2.0, ISC, Zlib, or standard MPL-2.0). External user-installed tools such as VB-Cable are **never** bundled or redistributed in this repository.

## Upstream Project Base
- **GalaxyBudsClient** (`timschneeb/GalaxyBudsClient`, release `6.0.0`, commit `aad1453aa8a43a7c13262d31be504fe42050f01b`)
  - License: GPL-3.0
  - Copyright: Tim Schneeberger and contributors
  - URL: https://github.com/timschneeb/GalaxyBudsClient

## .NET / Avalonia Dependencies
Inherited from upstream `GalaxyBudsClient` (`*.csproj` NuGet package references), plus:
- **`Microsoft.ML.OnnxRuntime` v1.20.1** (Windows dynamic ONNX Runtime for bundled Tier 2 GTCRN; NuGet-restored at build time, never committed as binaries)
  - License: MIT
  - Copyright: Microsoft Corporation
  - URL: https://github.com/microsoft/onnxruntime

## Rust Native DSP Crates (`native/buds-mic-dsp`)
- **`nnnoiseless` v0.5.2**
  - License: BSD-3-Clause
  - Copyright: Joe Neeman & Xiph.Org Foundation (RNNoise)
  - URL: https://crates.io/crates/nnnoiseless
- **`rustfft` v6.4.1**
  - License: MIT OR Apache-2.0
  - Copyright: Elliott Mahler & contributors
  - URL: https://crates.io/crates/rustfft
- **`ort` v2.0.0-rc.15** (`load-dynamic`, no bundled proprietary binaries)
  - License: MIT OR Apache-2.0
  - Copyright: pyke.io & contributors
  - URL: https://crates.io/crates/ort
- **`ringbuf` v0.6.1** (Lock-free SPSC ring buffer)
  - License: MIT OR Apache-2.0
  - Copyright: Alexey Gerasev & contributors
  - URL: https://crates.io/crates/ringbuf
- **`wasapi` v0.28.0** (Windows WASAPI shared-mode audio engine; Windows targets only)
  - License: MIT
  - Copyright: Henrik Enquist & contributors
  - URL: https://crates.io/crates/wasapi
- **`windows` v0.62.2** (Win32 CoreAudio, MMCSS, COM property store bindings; Windows targets only)
  - License: MIT OR Apache-2.0
  - Copyright: Microsoft Corporation
  - URL: https://crates.io/crates/windows
- **`jni` v0.21.1** (Zero-allocation Android JNI bindings for `libbuds_mic_dsp.so`; `android-jni` feature only)
  - License: MIT OR Apache-2.0
  - Copyright: jni-rs contributors
  - URL: https://crates.io/crates/jni

## Neural Model Weights
- **RNNoise** (compiled inside `nnnoiseless` BSD-3-Clause)
- **GTCRN (`gtcrn_simple.onnx`)** — Bundled MIT streaming neural speech enhancement weights (522 KB, 48.2K params, 16 kHz / 257-bin complex STFT; SHA-256 `b4718df6228e7bdf1a8a435cf98f838636eb2fd331acabf86ba87c5192ebcb87`)
  - License: MIT
  - Copyright: Xiaobin Rong & contributors
  - URL: https://github.com/Xiaobin-Rong/gtcrn
- **DeepFilterNet3_ll** — optional user-fetched runtime download (`feature = "dfn3"`, `buds_dsp_load_dfn3_model`) with explicit license prompt (never committed to git)

## Android Native & Shizuku Libraries (`android-shizuku-audio`)
- **ONNX Runtime Android (`com.microsoft.onnxruntime:onnxruntime-android`) v1.22.0** *(Gradle-resolved at build time for Tier 2 GTCRN; 16 KB Android 16 page-aligned; never committed as binaries)*
  - License: MIT
  - Copyright: Microsoft Corporation
  - URL: https://github.com/microsoft/onnxruntime
- **Shizuku API (`dev.rikka.shizuku:api`, `dev.rikka.shizuku:provider`, `dev.rikka.shizuku:aidl`, `dev.rikka.shizuku:shared`) v13.1.5**
  - License: Apache-2.0
  - Copyright: RikkaApps & contributors
  - URL: https://github.com/RikkaApps/Shizuku-API
- **Kotlin Standard Library (`org.jetbrains.kotlin:kotlin-stdlib`) v2.1.20**
  - License: Apache-2.0
  - Copyright: JetBrains s.r.o. and Kotlin Programming Language contributors
  - URL: https://kotlinlang.org
- **JetBrains Java Annotations (`org.jetbrains:annotations`) v13.0**
  - License: Apache-2.0
  - Copyright: JetBrains s.r.o.
  - URL: https://github.com/JetBrains/java-annotations
- **JUnit (`junit:junit`) v4.13.2** *(JVM unit tests only; never packaged in release APKs)*
  - License: Eclipse Public License 1.0 (test-only)
  - URL: https://junit.org/junit4/
