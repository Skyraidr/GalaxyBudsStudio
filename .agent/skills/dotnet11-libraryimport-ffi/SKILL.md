---
name: dotnet11-libraryimport-ffi
description: Author zero-allocation .NET 11 [LibraryImport] P/Invoke bindings and NativeLibrary.SetDllImportResolver for the Rust buds_mic_dsp native library.
---

# .NET 11 `[LibraryImport]` FFI Bridge (`dsp-ffi`)

Use this skill when writing or updating the C# <-> Rust interop boundary between `GalaxyBudsClient` (.NET 11) and `native/buds-mic-dsp` (`dsp-ffi`).

## Core Architecture Rules
1. **No PCM Across C# FFI:** PCM audio samples MUST stay inside native code (Rust owns WASAPI threads on Windows; JNI invokes `libbuds_mic_dsp.so` inside Android's `UserService` or local native recorder).
2. **Control & Telemetry Only:** C# communicates with Rust strictly via:
   - Lifecycle handles (`buds_dsp_create`, `buds_dsp_destroy`, `buds_engine_start`, `buds_engine_stop`).
   - Blittable parameter structs (`[StructLayout(LayoutKind.Sequential)]`) pushed atomically into Rust (suppression strength `0.0..=1.0`, model tier, residual monitor toggle, gate thresholds, 5-band EQ params, makeup gain).
   - 30 Hz telemetry snapshot polling into a caller-allocated blittable struct (pre/post FFT magnitudes, VAD-gated NR-dB reduction, 1.5 s peak-hold dBFS, active BT sample rate / profile flags).
3. **Zero-Allocation Source-Generated Interop:**
   - Always use `[LibraryImport("buds_mic_dsp", EntryPoint = "...")]` on `internal static partial class` declarations—never legacy `[DllImport]`.
   - Use blittable primitives (`int`, `uint`, `float`, `nuint`, `nint`) and fixed-size blittable structs (`[InlineArray]` or `fixed float[N]`) so the source generator emits zero-marshalling stubs.
   - Use `NativeLibrary.SetDllImportResolver` during app startup to resolve `runtimes/{rid}/native/buds_mic_dsp.dll` (Windows) or `libbuds_mic_dsp.so` (Android) cleanly across self-contained and framework-dependent builds.

## ABI Safety Checklist
- Mirror every `#[repr(C)]` Rust struct field-for-field in C# with explicit `[StructLayout(LayoutKind.Sequential)]` and matching alignment/padding.
- Include an `abi_version: u32` field (or `buds_dsp_abi_version()` export) validated at startup to prevent silent struct-layout mismatches.
- Never allow Rust panics to unwind across `extern "C"` boundaries: wrap every FFI entrypoint in `std::panic::catch_unwind` and return an explicit `i32` status code.
- Validate null pointers and buffer lengths on the Rust side before constructing slices.
