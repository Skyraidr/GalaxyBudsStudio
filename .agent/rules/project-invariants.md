# Galaxy Buds Studio — Non-Negotiable Project Invariants

These rules apply to every code change, dependency addition, build script, and architecture decision in this repository. Refer to `PLAN.md` as the single source of truth.

## 1. Licensing & Third-Party Notices (GPL-3.0)
- The repository is licensed under **GPL-3.0** (inherited from `timschneeb/GalaxyBudsClient`).
- Only link or vendor dependencies under GPL-3.0-compatible licenses: **MIT, BSD-2-Clause, BSD-3-Clause, Apache-2.0, ISC, Zlib, or standard MPL-2.0**.
- **STRICTLY FORBIDDEN:** Never link, vendor, or copy code licensed under **GPL-2.0-only**, **AGPL-3.0**, or proprietary/source-available licenses.
- **NO VB-CABLE VENDORING:** Never bundle, redistribute, wrap, or silently auto-download VB-Cable binaries or installers. VB-Cable (and Voicemeeter / other virtual audio cables) must be treated strictly as external, user-installed OS audio endpoints.
- Whenever any third-party crate, NuGet package, Gradle library, or model weight is added, update `THIRD_PARTY_NOTICES.md` with package name, version, license, copyright holder, and upstream URL.
- Model weights with non-permissive or separate terms (e.g., optional DeepFilterNet3_ll weights) must be user-fetched at runtime with an explicit license prompt—never checked into git.

## 2. Real-Time Rust DSP Invariants (`native/buds-mic-dsp`)
- Inside real-time audio callbacks (`DspPipeline::process()` and WASAPI/AAudio/AudioRecord thread loops):
  - **ZERO heap allocations** (no `Vec::push` growth, `Box::new`, `String::from`, `format!`, `Arc::new`, or dynamic resizing). Pre-allocate all FFT scratch buffers, resampler buffers, ring buffers, and dry FIFO delay lines during initialization or off-thread reconfiguration.
  - **ZERO blocking mutexes or syscalls** (`std::sync::Mutex`, `RwLock`, file/network I/O, logging locks). Use atomics (`AtomicU32`/`AtomicU64` bitcasts), lock-free SPSC ring buffers (`ringbuf`), or triple-buffered parameter snapshots.
- **Zero PCM across C# FFI:** PCM audio buffers MUST NOT cross the C# <-> Rust `[LibraryImport]` boundary on Windows (Rust owns WASAPI capture/render threads) or inside Android's privileged service (JNI loads `libbuds_mic_dsp.so` directly inside the Shizuku `UserService`). C# only writes atomic parameter structs and polls 30 Hz meter snapshots.
- **Phase-Aligned Wet/Dry Mixing:** Any wet/dry suppression slider implementation MUST match the exact integer sample latency `D_total = D_stft + D_lookahead + D_resamp_in + D_resamp_out` in the dry delay line and verify zero comb filtering via automated cross-correlation tests.

## 3. Hardware Safety & FOTA Model Lock (SM-R640)
- **Strict FOTA Model Guard:** Before ANY FOTA binary open, validation, session init, or flash write for Galaxy Buds 4 Pro (`SM-R640`), enforce a hard prefix check verifying the target firmware build string begins with `R640XXU0` (or explicitly matches the connected device's verified `SM-R640` hardware model + build family). Never allow cross-model flashing or bypass model verification checks.
- **Safe Partial-State Writes:** Never overwrite earbud state with stale defaults:
  - Custom 9-band EQ writes must read/sync cached earbud EQ bands before applying updates (preventing upstream Issue #720).
  - Single-ear touch/pinch/swipe writes must merge the opposite ear's cached action before transmitting.
- **Single SPP Client Discipline:** Remember only one client may hold the `2e73a4ad-332d-41fc-90e2-16bef06523f2` RFCOMM/SPP socket at a time; resolve channel dynamically via SDP rather than hardcoding RFCOMM channel numbers.

## 4. Hard Architectural Non-Goals (Never Attempt)
- **No Windows Capture APO** (Equalizer-APO / `audiodg.exe` SysFx injection): incompatible with VoIP RAW mode, Windows 11 BT HFP telephony routing, ONNX real-time limits, and 10-failure SysFx auto-disable. Use user-mode WASAPI + external virtual mic sink (`dsp-win-wasapi`).
- **No Android Cellular SIM Call Injection:** Cellular voice uplink routes directly to the baseband modem outside AudioFlinger. Always register a telephony listener and immediately suspend/teardown any Shizuku `AudioPolicy` virtual mic on `CALL_STATE_OFFHOOK`, handing off cleanly to SM-R640 onboard Super Clear Call.
- **No Rootless SSC / SSC-UHQ / SSC Gaming Mode** on Windows or non-Samsung Android devices (host A2DP stack lacks the proprietary Samsung Seamless Codec encoder).
