---
name: wasapi-bt-hotswap
description: Implement and debug the Windows WASAPI audio capture/render engine (dsp-win-wasapi) with Bluetooth HFP/LE Audio hot-swap recovery and MMCSS Pro Audio scheduling.
---

# Windows WASAPI Bluetooth Hot-Swap Engine (`dsp-win-wasapi`)

Use this skill when building or maintaining the Windows real-time audio bridge between Samsung Galaxy Buds capture endpoints and user-installed virtual microphone sinks (e.g., VB-Cable).

## Thread & Buffer Topology
- **Capture Thread (MMCSS `Pro Audio` via `AvSetMmThreadCharacteristicsW`):**
  - Event-driven WASAPI shared mode (`wasapi-rs`) attached to the selected Galaxy Buds capture endpoint.
  - Reads arbitrary Bluetooth mix formats (8 kHz CVSD, 16 kHz HFP mSBC, 32/48 kHz LE Audio LC3), feeds `dsp-core` (`120 Hz HPF -> resampler in -> neural enhancer + delay-aligned dry mix -> resampler out -> gate/EQ/limiter`), and pushes 48 kHz mono/stereo frames into a lock-free SPSC `ringbuf`.
- **Render Thread (MMCSS `Pro Audio`, Always Alive):**
  - Continuously drives the virtual-cable render endpoint (e.g., `CABLE Input (VB-Audio Virtual Cable)`) at 48 kHz.
  - On `ringbuf` underrun (during BT handoff, reconnect, or format change), apply a **5 ms fade-out to silence** and continue feeding zeroed buffers so VoIP apps (Discord/Teams/Zoom) never lose or reset the mic endpoint.

## Hot-Swap State Machine
Trigger recovery whenever `IMMNotificationClient` signals endpoint state/default/property changes OR `IAudioCaptureClient::GetBuffer` / `IAudioClient` returns `AUDCLNT_E_DEVICE_INVALIDATED (0x88890004)`:
1. Drop the invalidated capture `IAudioClient` immediately (never tear down the render thread).
2. Debounce **200 ms** to let Windows Bluetooth Audio Gateway settle between HFP (16 kHz) and LE Audio (32/48 kHz).
3. Re-enumerate the target Galaxy Buds capture endpoint and read its new `WAVEFORMATEX` mix format.
4. Reconfigure `dsp-core` input resampler and clear STFT overlap + dry FIFO delay state off-callback.
5. Resume capture and apply a **10 ms fade-in** on the first valid frames pushed to the render ring buffer.

## Double-Denoise & Conflict Telemetry
- Detect active capture sample rate and Bluetooth transport hints (8 kHz CVSD vs 16 kHz HFP mSBC vs 32/48 kHz LE Audio LC3).
- Inspect `PKEY_AudioEndpoint_Disable_SysFx` and Windows Voice Clarity / OEM audio effects state to warn the user in the Mic Studio HUD if double noise suppression is active.
- **Hard Rule:** Never implement a Capture APO or vendor VB-Cable binaries. Guide users through detecting an existing external virtual cable and remind them to restore their default Windows playback device after VB-Cable installation.
