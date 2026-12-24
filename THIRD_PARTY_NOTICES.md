# Third-Party Notices

Galaxy Buds Studio is licensed under the **GNU General Public License v3.0 (GPL-3.0)**. See [LICENSE](LICENSE).

All linked libraries, crates, and bundled assets must use GPL-3.0-compatible licenses (MIT, BSD-2-Clause, BSD-3-Clause, Apache-2.0, ISC, Zlib, or standard MPL-2.0). External user-installed tools such as VB-Cable are **never** bundled or redistributed in this repository.

## Upstream Project Base
- **GalaxyBudsClient** (`timschneeb/GalaxyBudsClient`, release `6.0.0`, commit `aad1453aa8a43a7c13262d31be504fe42050f01b`)
  - License: GPL-3.0
  - Copyright: Tim Schneeberger and contributors
  - URL: https://github.com/timschneeb/GalaxyBudsClient

## .NET / Avalonia Dependencies
Inherited from upstream `GalaxyBudsClient` (`*.csproj` NuGet package references). Any new NuGet packages added in Phases 2–5 will be enumerated here before merging.

## Rust Native DSP Crates (`native/buds-mic-dsp`)
*Phase 1 stub workspace — no external crates linked yet.*
Planned Phase 2–3 crates to be documented with exact versions upon addition:
- `nnnoiseless` (BSD-3-Clause) — RNNoise speech enhancement
- `ort` (Apache-2.0 / MIT) — ONNX Runtime bindings for GTCRN / optional DeepFilterNet3_ll
- `rubato` (MIT) or SpeexDSP bindings — Polyphase windowed-sinc resampling
- `ringbuf` (Apache-2.0 / MIT) — Lock-free SPSC ring buffer
- `wasapi` (`wasapi-rs`, MIT) — Windows WASAPI shared-mode audio

## Neural Model Weights
*No model weights bundled yet.*
- GTCRN (MIT) — planned Phase 2
- DeepFilterNet3_ll — optional user-fetched runtime download with explicit license prompt (never committed to git)

## Android Native & Shizuku Libraries (`android-shizuku-audio`)
*Phase 1 skeleton — no Shizuku AAR dependencies linked yet.*
Planned Phase 4 dependencies to be documented with exact versions upon addition:
- Shizuku API (`dev.rikka.shizuku:api`, `dev.rikka.shizuku:provider`, Apache-2.0)
