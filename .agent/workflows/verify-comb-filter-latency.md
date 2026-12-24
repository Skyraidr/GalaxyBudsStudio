---
description: Run the real-time zero-allocation, exact cross-correlation latency, zero comb-filtering, SNR suppression, lock-free FFI, and .NET [LibraryImport] verification gates.
---

# Verify Comb-Filter Latency, Zero-Alloc & SNR Gates (`verify-comb-filter-latency`)

Run this workflow before committing changes to `native/buds-mic-dsp/` or `GalaxyBudsClient/Interop/`.

## Prerequisites (Windows PowerShell 5.1)
```powershell
$env:DOTNET_ROOT = "$env:LOCALAPPDATA\Microsoft\dotnet"
$env:PATH = "$env:DOTNET_ROOT;$env:USERPROFILE\.cargo\bin;$env:PATH"
```

## 1. Run Zero-Allocation Gate (`0` Allocs / `0` Reallocs in `process()`)
```powershell
cargo test --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-core --test zero_alloc -- --nocapture
```
**Pass criteria:** Strictly `0` heap allocations and `0` reallocations across 8, 16, 32, and 48 kHz for both RNNoise and GTCRN STFT paths during live slider sweeps, EQ, gate, residual monitor, and telemetry polling.

## 2. Run Exact Latency & Zero Comb-Filtering Gate
```powershell
cargo test --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-core --test latency_and_comb -- --nocapture
```
**Pass criteria:**
- RNNoise raw algorithmic delay matches `480` samples (`10.0 ms`) with `0`-sample lag error.
- End-to-end RNNoise pipeline software latency is strictly `< 22 ms` across `8 / 16 / 32 / 48 kHz`.
- Impulse cross-correlation matches reported `D_total` with `0`-sample error across all sample rates and tiers.
- 50% wet/dry slider mix (`s = 0.5`) exhibits `< 0.25 dB` gain ripple (zero comb filtering).
- Monitor Residual Mode cancels cleanly to `< -100 dBFS` at `s = 0.0`.
- `DspPipeline::reconfigure` clears overlap state cleanly across BT rate switches.

## 3. Run Slider Math, `>= 15 dB` SNR Gate & Fallback Verification
```powershell
cargo test --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-core --test slider_and_snr -- --nocapture
```
**Pass criteria:**
- `atten_lim_db(0.5) = 21.21 dB`, `g_min(0.5) = 0.0870`, `atten_lim_db(1.0) = 60.0 dB`, `g_min(1.0) = 0.0010`, `beta(s)` active only for `s >= 0.6`.
- Stationary room-noise attenuation at `s = 1.0` is `>= 15.0 dB` (printed in stdout).
- `SpectralGainShaper` enforces `g_min` strictly once (no double application).
- Missing GTCRN `.onnx` weights / dynamic `onnxruntime` returns `PipelineStatus::FallbackToRnnoise` and continues suppressing `>= 15 dB` via RNNoise.
- Polyphase resampler achieves `> 80 dB` image rejection; safety limiter clamps at `-1 dBFS`.

## 4. Run Full Rust Workspace & Lock-Free FFI Tests
```powershell
cargo test --manifest-path native/buds-mic-dsp/Cargo.toml --workspace
```

## 5. Rebuild Windows DLL & Run `.NET 11 [LibraryImport]` NUnit Suite
```powershell
cargo build --manifest-path native/buds-mic-dsp/Cargo.toml -p dsp-ffi --release --target x86_64-pc-windows-msvc
Copy-Item native/buds-mic-dsp/target/x86_64-pc-windows-msvc/release/buds_mic_dsp.dll GalaxyBudsClient.Platform.Windows/runtimes/win-x64/native/buds_mic_dsp.dll -Force
dotnet test GalaxyBudsClient.Tests/GalaxyBudsClient.Tests.csproj
```
