//! OS-agnostic WASAPI hot-swap state machine, endpoint heuristics, BT codec classifier,
//! and click-free 5 ms underrun fade-out / 10 ms resume fade-in envelopes.
//!
//! Separated from Win32 COM calls so every hot-swap edge case is deterministically unit-tested.

use dsp_core::{DspPipeline, EngineTier, PipelineStatus};
use ringbuf::traits::Consumer;

/// Windows WASAPI HRESULT `AUDCLNT_E_DEVICE_INVALIDATED` (`0x88890004`).
pub const AUDCLNT_E_DEVICE_INVALIDATED: u32 = 0x8889_0004;
/// Windows WASAPI HRESULT `AUDCLNT_E_SERVICE_NOT_RUNNING` (`0x88890010`).
pub const AUDCLNT_E_SERVICE_NOT_RUNNING: u32 = 0x8889_0010;
/// Debounce window (ms) while Windows Bluetooth settles between HFP 16 kHz and LE Audio 32 kHz.
pub const HOTSWAP_DEBOUNCE_MS: u64 = 200;
/// Render underrun fade-out duration (5 ms at 48 kHz = 240 samples).
pub const UNDERRUN_FADEOUT_SAMPLES_48K: usize = 240;
/// Capture resume / hot-swap fade-in duration (10 ms at 48 kHz = 480 samples).
pub const HOTSWAP_FADEIN_SAMPLES_48K: usize = 480;
/// Canonical virtual-mic render sample rate (48 kHz).
pub const RENDER_SAMPLE_RATE_HZ: u32 = 48_000;
/// Render jitter pre-buffer cushion (~30 ms at 48 kHz = 1440 samples) to absorb bursty
/// Windows Bluetooth HFP/LE Audio packet delivery before render begins draining.
pub const RINGBUF_PREBUFFER_SAMPLES_48K: usize = 1_440;
/// Bounded render ringbuf target jitter watermark (~35 ms at 48 kHz = 1680 samples).
pub const RINGBUF_TARGET_JITTER_SAMPLES_48K: usize = 1_680;
/// High-water drift clamp (~60 ms at 48 kHz = 2880 samples); excess samples are trimmed cleanly
/// so BT-to-VB-Cable crystal clock drift can never grow end-to-end voice latency unboundedly.
pub const RINGBUF_HIGH_WATERMARK_SAMPLES_48K: usize = 2_880;

/// Lifecycle state for the decoupled capture/render WASAPI engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum EngineState {
    Stopped = 0,
    Running = 1,
    RecoveringCapture = 2,
    Error = 3,
}

impl EngineState {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Running,
            2 => Self::RecoveringCapture,
            3 => Self::Error,
            _ => Self::Stopped,
        }
    }
}

/// Detected live Bluetooth capture transport profile / codec class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum BtProfileKind {
    Unknown = 0,
    /// 8 kHz Classic HFP Narrowband CVSD.
    HfpCvsd8k = 1,
    /// 16 kHz Classic HFP Wideband mSBC.
    HfpMsbc16k = 2,
    /// 32 kHz LE Audio Super Wideband LC3.
    LeAudio32k = 3,
    /// 48 kHz Fullband (LE Audio 48 kHz or USB/wired studio mic).
    Fullband48k = 4,
}

impl BtProfileKind {
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::HfpCvsd8k,
            2 => Self::HfpMsbc16k,
            3 => Self::LeAudio32k,
            4 => Self::Fullband48k,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum EndpointDirection {
    Capture = 0,
    Render = 1,
}

/// Discovered Windows WASAPI endpoint metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEndpointInfo {
    pub id: String,
    pub friendly_name: String,
    pub direction: EndpointDirection,
    pub is_default: bool,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub is_galaxy_buds: bool,
    pub is_virtual_cable: bool,
    pub sysfx_enabled: bool,
}

/// Complete endpoint scan snapshot including default-playback-device hijack detection.
#[derive(Debug, Clone, Default)]
pub struct WasapiEnumerationResult {
    pub endpoints: Vec<AudioEndpointInfo>,
    pub default_render_is_virtual_cable: bool,
    pub default_render_name: String,
}

/// Atomic status snapshot polled by UI clients at 30 Hz (zero locks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasapiStatus {
    pub engine_state: EngineState,
    pub active_sample_rate_hz: u32,
    pub bt_profile_kind: BtProfileKind,
    pub sysfx_warning_active: bool,
    pub hotswap_count: u32,
    pub underrun_count: u32,
    pub capture_active: bool,
    pub render_active: bool,
    pub monitor_active: bool,
    pub active_tier: u32,
    pub fallback_to_rnnoise: bool,
    pub default_render_is_virtual_cable: bool,
}

impl Default for WasapiStatus {
    fn default() -> Self {
        Self {
            engine_state: EngineState::Stopped,
            active_sample_rate_hz: 0,
            bt_profile_kind: BtProfileKind::Unknown,
            sysfx_warning_active: false,
            hotswap_count: 0,
            underrun_count: 0,
            capture_active: false,
            render_active: false,
            monitor_active: false,
            active_tier: 0,
            fallback_to_rnnoise: false,
            default_render_is_virtual_cable: false,
        }
    }
}

/// Heuristic match for Samsung Galaxy Buds capture/render endpoints (Hands-Free & LE Audio).
pub fn classify_galaxy_buds(friendly_name: &str) -> bool {
    let lower = friendly_name.to_ascii_lowercase();
    lower.contains("galaxy buds")
        || lower.contains("buds4")
        || lower.contains("buds 4")
        || lower.contains("buds3")
        || lower.contains("buds 3")
        || lower.contains("buds2")
        || lower.contains("buds 2")
        || lower.contains("buds pro")
        || lower.contains("buds live")
        || lower.contains("buds fe")
        || lower.contains("sm-r640")
        || lower.contains("sm-r630")
        || lower.contains("sm-r530")
        || lower.contains("sm-r510")
}

/// Heuristic match for external user-installed virtual audio cables (VB-Cable, Voicemeeter, VAC).
pub fn classify_virtual_cable(friendly_name: &str) -> bool {
    let lower = friendly_name.to_ascii_lowercase();
    lower.contains("cable input")
        || lower.contains("cable output")
        || lower.contains("vb-audio")
        || lower.contains("voicemeeter")
        || lower.contains("virtual audio cable")
        || lower.contains("virtual cable")
        || lower.contains("buds mic")
        || lower.contains("vac line")
}

/// Classifies the live Bluetooth microphone transport link from the capture mix sample rate.
pub fn classify_bt_profile(sample_rate_hz: u32) -> BtProfileKind {
    match sample_rate_hz {
        0 => BtProfileKind::Unknown,
        1..=8_000 => BtProfileKind::HfpCvsd8k,
        8_001..=16_000 => BtProfileKind::HfpMsbc16k,
        16_001..=32_000 => BtProfileKind::LeAudio32k,
        _ => BtProfileKind::Fullband48k,
    }
}

/// Maps any OS capture sample rate to the closest supported `dsp-core` input rate (`8/16/32/48 kHz`).
pub fn nearest_supported_dsp_rate(sample_rate_hz: u32) -> u32 {
    match sample_rate_hz {
        0..=11_025 => 8_000,
        11_026..=24_000 => 16_000,
        24_001..=40_000 => 32_000,
        _ => 48_000,
    }
}

/// Extracts the trailing `{GUID}` subkey name from a Windows MMDevice endpoint ID
/// (e.g. `"{0.0.1.00000000}.{12345678-...}"` -> `"{12345678-...}"`).
pub fn extract_mmdevice_guid(endpoint_id: &str) -> Option<&str> {
    let candidate = endpoint_id.rsplit('.').next()?.trim();
    if candidate.starts_with('{') && candidate.ends_with('}') && candidate.len() > 2 {
        Some(candidate)
    } else {
        None
    }
}

/// Checks if an HRESULT corresponds to a hot-swap recoverable WASAPI device invalidation.
#[inline]
pub fn is_device_invalidated_hresult(hr: u32) -> bool {
    hr == AUDCLNT_E_DEVICE_INVALIDATED || hr == AUDCLNT_E_SERVICE_NOT_RUNNING
}

/// Zero-allocation click-free 10 ms fade-in envelope applied on capture start and hot-swap resume.
#[derive(Debug, Clone, Copy)]
pub struct FadeInEnvelope {
    total_samples: usize,
    pos: usize,
}

impl FadeInEnvelope {
    pub const fn new(total_samples: usize) -> Self {
        Self {
            total_samples,
            pos: total_samples, // inactive until armed
        }
    }

    #[inline]
    pub fn arm(&mut self) {
        self.pos = 0;
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.pos < self.total_samples
    }

    /// Applies the linear/cosine fade-in ramp in-place over `samples` (zero allocations).
    #[inline]
    pub fn apply_in_place(&mut self, samples: &mut [f32]) {
        if self.pos >= self.total_samples || self.total_samples == 0 {
            return;
        }
        let inv = 1.0 / (self.total_samples as f32);
        for s in samples.iter_mut() {
            if self.pos >= self.total_samples {
                break;
            }
            let gain = (self.pos as f32) * inv;
            *s *= gain;
            self.pos += 1;
        }
    }
}

/// Continuously-alive render-side underrun smoother.
///
/// Never tears down the virtual-cable render thread when capture resets or drops out:
/// - While samples are available in the SPSC `ringbuf`, forwards them verbatim and tracks `last_sample`.
/// - On underrun, executes a click-free **5 ms fade-out** (`240` samples at 48 kHz) from `last_sample`
///   to exact `0.0` silence, counting one underrun event per dropout burst.
#[derive(Debug, Clone, Copy)]
pub struct RenderUnderrunSmoother {
    fadeout_len: usize,
    prebuffer_samples: usize,
    priming: bool,
    has_streamed: bool,
    fadeout_remaining: usize,
    fadeout_start_sample: f32,
    last_sample: f32,
    in_underrun: bool,
    underrun_events: u32,
    drift_trimmed_samples: u64,
}

impl RenderUnderrunSmoother {
    pub const fn new(fadeout_len: usize) -> Self {
        Self::with_prebuffer(fadeout_len, 0)
    }

    pub const fn with_prebuffer(fadeout_len: usize, prebuffer_samples: usize) -> Self {
        Self {
            fadeout_len,
            prebuffer_samples,
            priming: prebuffer_samples > 0,
            has_streamed: false,
            fadeout_remaining: 0,
            fadeout_start_sample: 0.0,
            last_sample: 0.0,
            in_underrun: false,
            underrun_events: 0,
            drift_trimmed_samples: 0,
        }
    }

    #[inline]
    pub fn underrun_events(&self) -> u32 {
        self.underrun_events
    }

    #[inline]
    pub fn drift_trimmed_samples(&self) -> u64 {
        self.drift_trimmed_samples
    }

    #[inline]
    pub fn is_in_underrun(&self) -> bool {
        self.in_underrun
    }

    /// Enforces a bounded ~25–30 ms jitter watermark on the render SPSC `ringbuf` to counter
    /// Bluetooth-to-VB-Cable clock drift without allocating or blocking.
    /// Returns the number of excess oldest samples trimmed.
    #[inline]
    pub fn clamp_clock_drift<C: Consumer<Item = f32> + ringbuf::traits::Observer>(
        &mut self,
        consumer: &mut C,
        high_watermark_samples: usize,
        target_samples: usize,
    ) -> usize {
        let occupied = consumer.occupied_len();
        if occupied > high_watermark_samples && high_watermark_samples > target_samples {
            let excess = occupied - target_samples;
            let skipped = consumer.skip(excess);
            self.drift_trimmed_samples = self.drift_trimmed_samples.saturating_add(skipped as u64);
            skipped
        } else {
            0
        }
    }

    /// Fills `out_mono` from `consumer` without blocking or allocating.
    /// Returns `true` if a new underrun burst began during this call.
    pub fn drain_or_fadeout<C: Consumer<Item = f32> + ringbuf::traits::Observer>(
        &mut self,
        consumer: &mut C,
        out_mono: &mut [f32],
    ) -> bool {
        if self.priming {
            let required = self.prebuffer_samples.max(out_mono.len());
            if consumer.occupied_len() < required {
                self.fill_fadeout_or_silence(out_mono);
                return false;
            }
            self.priming = false;
        }

        let got = consumer.pop_slice(out_mono);
        if got > 0 {
            self.has_streamed = true;
            self.last_sample = out_mono[got - 1];
            self.in_underrun = false;
            self.fadeout_remaining = 0;
        }

        if got == out_mono.len() {
            return false;
        }

        // Before the capture thread delivers its first primed audio samples, emit silence
        // without inflating underrun_events during idle startup.
        if !self.has_streamed {
            self.fill_fadeout_or_silence(&mut out_mono[got..]);
            return false;
        }

        // Underrun on remaining tail `got..out_mono.len()`.
        let mut new_underrun = false;
        if !self.in_underrun {
            self.in_underrun = true;
            new_underrun = true;
            self.underrun_events = self.underrun_events.saturating_add(1);
            if self.last_sample.abs() > 1e-6 && self.fadeout_len > 0 {
                self.fadeout_start_sample = self.last_sample;
                self.fadeout_remaining = self.fadeout_len;
            } else {
                self.fadeout_remaining = 0;
            }
        }
        if self.prebuffer_samples > 0 && self.has_streamed {
            self.priming = true;
        }

        self.fill_fadeout_or_silence(&mut out_mono[got..]);
        new_underrun
    }

    #[inline]
    fn fill_fadeout_or_silence(&mut self, dst: &mut [f32]) {
        let inv_len = if self.fadeout_len > 0 {
            1.0 / (self.fadeout_len as f32)
        } else {
            0.0
        };

        for s in dst.iter_mut() {
            if self.fadeout_remaining > 0 {
                self.fadeout_remaining -= 1;
                let g = (self.fadeout_remaining as f32) * inv_len;
                let v = self.fadeout_start_sample * g;
                *s = v;
                self.last_sample = v;
            } else {
                *s = 0.0;
                self.last_sample = 0.0;
            }
        }
    }
}

/// Deterministic Bluetooth HFP <-> LE Audio hot-swap recovery state machine.
///
/// Tracks device invalidation (`AUDCLNT_E_DEVICE_INVALIDATED`) or `IMMNotificationClient` events,
/// enforces the 200 ms Bluetooth settle debounce window, drives `DspPipeline::reconfigure()`, and
/// arms the 10 ms fade-in envelope on resume.
#[derive(Debug)]
pub struct HotSwapController {
    state: EngineState,
    active_sample_rate_hz: u32,
    debounce_ms: u64,
    invalidation_time_ms: Option<u64>,
    hotswap_count: u32,
    fade_in: FadeInEnvelope,
}

impl HotSwapController {
    pub const fn new(initial_sample_rate_hz: u32) -> Self {
        Self {
            state: EngineState::Running,
            active_sample_rate_hz: initial_sample_rate_hz,
            debounce_ms: HOTSWAP_DEBOUNCE_MS,
            invalidation_time_ms: None,
            hotswap_count: 0,
            fade_in: FadeInEnvelope::new(HOTSWAP_FADEIN_SAMPLES_48K),
        }
    }

    #[inline]
    pub fn state(&self) -> EngineState {
        self.state
    }

    #[inline]
    pub fn active_sample_rate_hz(&self) -> u32 {
        self.active_sample_rate_hz
    }

    #[inline]
    pub fn hotswap_count(&self) -> u32 {
        self.hotswap_count
    }

    #[inline]
    pub fn fade_in_mut(&mut self) -> &mut FadeInEnvelope {
        &mut self.fade_in
    }

    /// Triggers recovery when capture returns `AUDCLNT_E_DEVICE_INVALIDATED` or an
    /// `IMMNotificationClient` event signals a format/state change on the active Buds endpoint.
    pub fn trigger_invalidation(&mut self, hresult: u32, now_ms: u64) -> bool {
        if hresult != 0 && !is_device_invalidated_hresult(hresult) {
            return false;
        }
        self.state = EngineState::RecoveringCapture;
        self.invalidation_time_ms = Some(now_ms);
        true
    }

    /// Returns `true` once the 200 ms BT settle debounce window has elapsed.
    pub fn is_debounce_elapsed(&self, now_ms: u64) -> bool {
        match self.invalidation_time_ms {
            Some(t0) => now_ms.saturating_sub(t0) >= self.debounce_ms,
            None => true,
        }
    }

    /// Completes recovery once capture has re-enumerated and opened at `new_sample_rate_hz`:
    /// reconfigures `DspPipeline`, clears overlap state, arms 10 ms fade-in, and increments counter.
    pub fn complete_recovery(
        &mut self,
        new_sample_rate_hz: u32,
        pipeline: &mut DspPipeline,
        requested_tier: EngineTier,
    ) -> PipelineStatus {
        let dsp_rate = nearest_supported_dsp_rate(new_sample_rate_hz);
        let status = pipeline.reconfigure(dsp_rate, requested_tier);
        self.active_sample_rate_hz = new_sample_rate_hz;
        self.invalidation_time_ms = None;
        self.state = EngineState::Running;
        self.hotswap_count = self.hotswap_count.saturating_add(1);
        self.fade_in.arm();
        status
    }
}
