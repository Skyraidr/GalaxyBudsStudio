//! Live Windows event-driven WASAPI capture + DSP + continuously-alive virtual-mic render engine.
//!
//! Thread topology (`PLAN.md` §3 Plane C1):
//! 1. **Primary Render Thread** (MMCSS `Pro Audio`, 48 kHz shared mode): continuously alive for the
//!    entire engine session; drains lock-free SPSC `ringbuf` and executes a click-free 5 ms fade-out
//!    to silence on underrun so Discord/Teams/Zoom never lose the virtual mic device.
//! 2. **Optional Monitor Render Thread** (MMCSS `Pro Audio`, 48 kHz shared mode): drains a secondary
//!    lock-free SPSC `ringbuf` for "Listen to Myself" / "Monitor Residual" without ever blocking
//!    capture or primary virtual-mic render.
//! 3. **Capture + DSP Thread** (MMCSS `Pro Audio`, event-driven shared mode): captures native
//!    8/16/32/48 kHz Bluetooth audio, runs zero-allocation `DspPipeline::process()`, applies 10 ms
//!    fade-in on start/resume, and recovers cleanly from `AUDCLNT_E_DEVICE_INVALIDATED (0x88890004)`
//!    or `IMMNotificationClient` events with a 200 ms debounce + `DspPipeline::reconfigure()`.

#![cfg(windows)]

use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dsp_core::gtcrn::GtcrnEnhancer;
use dsp_core::rnnoise::RnnoiseEnhancer;
use dsp_core::{DspParams, DspPipeline, DspTelemetry, EngineTier, PipelineStatus};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;
use wasapi::{
    Device, DeviceEnumerator, DeviceEventCallbacks, Direction, SampleType, StreamMode, WasapiError,
    WaveFormat,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};

use crate::endpoints::{
    inspect_endpoint_sysfx_enabled, is_default_render_virtual_cable, resolve_capture_device,
    resolve_render_device,
};
use crate::state_machine::{
    classify_bt_profile, classify_galaxy_buds, is_device_invalidated_hresult,
    nearest_supported_dsp_rate, BtProfileKind, EngineState, HotSwapController,
    RenderUnderrunSmoother, WasapiStatus, HOTSWAP_DEBOUNCE_MS, RENDER_SAMPLE_RATE_HZ,
    RINGBUF_HIGH_WATERMARK_SAMPLES_48K, RINGBUF_PREBUFFER_SAMPLES_48K,
    RINGBUF_TARGET_JITTER_SAMPLES_48K, UNDERRUN_FADEOUT_SAMPLES_48K,
};
use crate::triple_buf::{RtToUiTripleBuffer, UiToRtTripleBuffer};

/// SPSC ring buffer capacity (~250 ms at 48 kHz mono) — pre-allocated once on start().
const RINGBUF_CAPACITY_SAMPLES: usize = 12_000;
/// Shared-mode WASAPI event buffer duration (20 ms in 100-ns units).
const WASAPI_BUFFER_DURATION_HNS: i64 = 200_000;
/// Pre-allocated capture packet buffer cap (8192 frames * 8ch * 4B = 256 KB).
const MAX_CAPTURE_RAW_BYTES: usize = 8192 * 8 * 4;
const MAX_CAPTURE_MONO_SAMPLES: usize = 8192;
const MAX_DSP_OUT_SAMPLES: usize = 8192 * 6 + 1024;
const MAX_RENDER_FRAMES: usize = 4096;

/// RAII guard elevating the current audio thread to Windows MMCSS `Pro Audio` priority.
struct MmcssGuard {
    handle: Option<HANDLE>,
}

impl MmcssGuard {
    fn enter_pro_audio() -> Self {
        // UTF-16 NUL-terminated "Pro Audio"
        const PRO_AUDIO: [u16; 10] = [
            b'P' as u16,
            b'r' as u16,
            b'o' as u16,
            b' ' as u16,
            b'A' as u16,
            b'u' as u16,
            b'd' as u16,
            b'i' as u16,
            b'o' as u16,
            0,
        ];
        let mut task_index = 0u32;
        let handle = unsafe {
            AvSetMmThreadCharacteristicsW(PCWSTR(PRO_AUDIO.as_ptr()), &mut task_index).ok()
        };
        Self { handle }
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }
}

struct SharedState {
    stop_flag: AtomicBool,
    notification_dirty: AtomicBool,
    /// Pre-built GTCRN `DspPipeline` constructed OFF the real-time capture thread and swapped
    /// atomically into the capture loop with ZERO heap allocations in the audio callback.
    pending_pipeline: AtomicPtr<DspPipeline>,
    /// Previous `DspPipeline` retired by the real-time capture thread for off-thread deallocation.
    retired_pipeline: AtomicPtr<DspPipeline>,
    params_buf: UiToRtTripleBuffer<DspParams>,
    telemetry_buf: RtToUiTripleBuffer<DspTelemetry>,
    requested_tier: AtomicU32,

    // Lock-free status atomics polled at 30 Hz by UI
    engine_state: AtomicU32,
    active_sample_rate_hz: AtomicU32,
    bt_profile_kind: AtomicU32,
    sysfx_warning_active: AtomicBool,
    hotswap_count: AtomicU32,
    underrun_count: AtomicU32,
    capture_primed: AtomicBool,
    capture_active: AtomicBool,
    render_active: AtomicBool,
    monitor_active: AtomicBool,
    active_tier: AtomicU32,
    fallback_to_rnnoise: AtomicBool,
    default_render_is_virtual_cable: AtomicBool,
}

impl Drop for SharedState {
    fn drop(&mut self) {
        self.reclaim_retired_off_thread();
        let pending = self
            .pending_pipeline
            .swap(core::ptr::null_mut(), Ordering::AcqRel);
        if !pending.is_null() {
            unsafe { drop(Box::from_raw(pending)) };
        }
    }
}

impl SharedState {
    fn new() -> Self {
        Self {
            stop_flag: AtomicBool::new(false),
            notification_dirty: AtomicBool::new(false),
            pending_pipeline: AtomicPtr::new(core::ptr::null_mut()),
            retired_pipeline: AtomicPtr::new(core::ptr::null_mut()),
            params_buf: UiToRtTripleBuffer::new(DspParams::default()),
            telemetry_buf: RtToUiTripleBuffer::new(DspTelemetry::default()),
            requested_tier: AtomicU32::new(EngineTier::Rnnoise as u32),
            engine_state: AtomicU32::new(EngineState::Stopped as u32),
            active_sample_rate_hz: AtomicU32::new(0),
            bt_profile_kind: AtomicU32::new(BtProfileKind::Unknown as u32),
            sysfx_warning_active: AtomicBool::new(false),
            hotswap_count: AtomicU32::new(0),
            underrun_count: AtomicU32::new(0),
            capture_primed: AtomicBool::new(false),
            capture_active: AtomicBool::new(false),
            render_active: AtomicBool::new(false),
            monitor_active: AtomicBool::new(false),
            active_tier: AtomicU32::new(EngineTier::Rnnoise as u32),
            fallback_to_rnnoise: AtomicBool::new(false),
            default_render_is_virtual_cable: AtomicBool::new(false),
        }
    }

    fn reclaim_retired_off_thread(&self) {
        let old = self
            .retired_pipeline
            .swap(core::ptr::null_mut(), Ordering::AcqRel);
        if !old.is_null() {
            unsafe { drop(Box::from_raw(old)) };
        }
    }

    fn status_snapshot(&self) -> WasapiStatus {
        WasapiStatus {
            engine_state: EngineState::from_u32(self.engine_state.load(Ordering::Acquire)),
            active_sample_rate_hz: self.active_sample_rate_hz.load(Ordering::Acquire),
            bt_profile_kind: BtProfileKind::from_u32(self.bt_profile_kind.load(Ordering::Acquire)),
            sysfx_warning_active: self.sysfx_warning_active.load(Ordering::Acquire),
            hotswap_count: self.hotswap_count.load(Ordering::Acquire),
            underrun_count: self.underrun_count.load(Ordering::Acquire),
            capture_active: self.capture_active.load(Ordering::Acquire),
            render_active: self.render_active.load(Ordering::Acquire),
            monitor_active: self.monitor_active.load(Ordering::Acquire),
            active_tier: self.active_tier.load(Ordering::Acquire),
            fallback_to_rnnoise: self.fallback_to_rnnoise.load(Ordering::Acquire),
            default_render_is_virtual_cable: self
                .default_render_is_virtual_cable
                .load(Ordering::Acquire),
        }
    }
}

/// Live Windows WASAPI Bluetooth hot-swap audio engine owned by Rust (`buds_mic_dsp.dll`).
pub struct WasapiEngine {
    shared: Arc<SharedState>,
    capture_thread: Option<JoinHandle<()>>,
    render_thread: Option<JoinHandle<()>>,
    monitor_thread: Option<JoinHandle<()>>,
}

impl Default for WasapiEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WasapiEngine {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SharedState::new()),
            capture_thread: None,
            render_thread: None,
            monitor_thread: None,
        }
    }

    pub fn state(&self) -> EngineState {
        EngineState::from_u32(self.shared.engine_state.load(Ordering::Acquire))
    }

    pub fn status(&self) -> WasapiStatus {
        self.shared.status_snapshot()
    }

    pub fn telemetry(&self) -> DspTelemetry {
        self.shared.telemetry_buf.read_ui()
    }

    /// Lock-free parameter update from UI thread (never blocks audio threads).
    pub fn set_params(&self, params: DspParams, requested_tier: EngineTier) {
        self.shared
            .requested_tier
            .store(requested_tier as u32, Ordering::Release);
        self.shared.params_buf.write_ui(params);
    }

    /// Constructs the GTCRN ONNX session and pre-allocated `DspPipeline` completely OFF the
    /// real-time capture thread, then publishes it via an atomic pointer swap so the audio callback
    /// performs zero disk I/O and zero heap allocations/deallocations.
    ///
    /// Returns `PipelineStatus::FallbackToRnnoise` immediately if the `.onnx` file or dynamic
    /// `onnxruntime` library is unavailable or invalid.
    pub fn load_gtcrn_model(&self, path: PathBuf) -> PipelineStatus {
        self.shared.reclaim_retired_off_thread();

        let mut candidate = GtcrnEnhancer::new();
        if candidate.load_model_from_file(&path).is_err() {
            self.shared
                .fallback_to_rnnoise
                .store(true, Ordering::Release);
            return PipelineStatus::FallbackToRnnoise;
        }

        let active_sr = self.shared.active_sample_rate_hz.load(Ordering::Acquire);
        let dsp_sr = if active_sr == 0 {
            48_000
        } else {
            nearest_supported_dsp_rate(active_sr)
        };

        let Ok(built_pipeline) =
            DspPipeline::from_loaded_gtcrn(dsp_sr, RENDER_SAMPLE_RATE_HZ, candidate, DspParams::default())
        else {
            self.shared
                .fallback_to_rnnoise
                .store(true, Ordering::Release);
            return PipelineStatus::FallbackToRnnoise;
        };

        let raw = Box::into_raw(Box::new(built_pipeline));
        let prev_unconsumed = self.shared.pending_pipeline.swap(raw, Ordering::AcqRel);
        if !prev_unconsumed.is_null() {
            unsafe { drop(Box::from_raw(prev_unconsumed)) };
        }
        self.shared
            .fallback_to_rnnoise
            .store(false, Ordering::Release);
        PipelineStatus::Ok
    }

    /// Starts the decoupled capture + DSP + continuously-alive virtual-mic render threads.
    pub fn start(
        &mut self,
        capture_id: Option<String>,
        render_id: Option<String>,
        monitor_id: Option<String>,
    ) -> Result<(), String> {
        self.stop();

        self.shared.stop_flag.store(false, Ordering::Release);
        self.shared
            .notification_dirty
            .store(false, Ordering::Release);
        self.shared.hotswap_count.store(0, Ordering::Release);
        self.shared.underrun_count.store(0, Ordering::Release);
        self.shared.capture_primed.store(false, Ordering::Release);
        self.shared
            .engine_state
            .store(EngineState::Running as u32, Ordering::Release);

        // Pre-allocate primary virtual-mic SPSC ring buffer.
        let primary_rb = HeapRb::<f32>::new(RINGBUF_CAPACITY_SAMPLES);
        let (primary_prod, primary_cons) = primary_rb.split();

        // Optional local monitor ("Listen to Myself" / "Monitor Residual") SPSC ring buffer.
        let (monitor_prod, monitor_handle) = if let Some(mon_id) = monitor_id.filter(|s| !s.is_empty())
        {
            let mon_rb = HeapRb::<f32>::new(RINGBUF_CAPACITY_SAMPLES);
            let (m_prod, m_cons) = mon_rb.split();
            let shared_mon = Arc::clone(&self.shared);
            let handle = thread::Builder::new()
                .name("buds-wasapi-monitor".into())
                .spawn(move || {
                    run_render_loop(shared_mon, Some(mon_id), false, m_cons, true);
                })
                .map_err(|e| format!("Failed to spawn monitor render thread: {e}"))?;
            (Some(m_prod), Some(handle))
        } else {
            self.shared.monitor_active.store(false, Ordering::Release);
            (None, None)
        };

        let shared_render = Arc::clone(&self.shared);
        let render_handle = thread::Builder::new()
            .name("buds-wasapi-render".into())
            .spawn(move || {
                run_render_loop(shared_render, render_id, true, primary_cons, false);
            })
            .map_err(|e| format!("Failed to spawn primary render thread: {e}"))?;

        let shared_capture = Arc::clone(&self.shared);
        let capture_handle = thread::Builder::new()
            .name("buds-wasapi-capture".into())
            .spawn(move || {
                run_capture_dsp_loop(shared_capture, capture_id, primary_prod, monitor_prod);
            })
            .map_err(|e| format!("Failed to spawn capture+DSP thread: {e}"))?;

        self.render_thread = Some(render_handle);
        self.monitor_thread = monitor_handle;
        self.capture_thread = Some(capture_handle);
        Ok(())
    }

    /// Stops all audio threads cleanly and releases WASAPI clients.
    pub fn stop(&mut self) {
        self.shared.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.capture_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.render_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.monitor_thread.take() {
            let _ = h.join();
        }
        self.shared.capture_primed.store(false, Ordering::Release);
        self.shared.capture_active.store(false, Ordering::Release);
        self.shared.render_active.store(false, Ordering::Release);
        self.shared.monitor_active.store(false, Ordering::Release);
        self.shared
            .engine_state
            .store(EngineState::Stopped as u32, Ordering::Release);
        self.shared.reclaim_retired_off_thread();
    }
}

impl Drop for WasapiEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Continuously-alive 48 kHz shared-mode render loop for the virtual mic sink (or local monitor).
fn run_render_loop<C: Consumer<Item = f32> + Observer>(
    shared: Arc<SharedState>,
    render_id: Option<String>,
    prefer_virtual_cable: bool,
    mut consumer: C,
    is_monitor: bool,
) {
    let _ = wasapi::initialize_mta();
    let _mmcss = MmcssGuard::enter_pro_audio();

    let mut smoother = RenderUnderrunSmoother::with_prebuffer(
        UNDERRUN_FADEOUT_SAMPLES_48K,
        RINGBUF_PREBUFFER_SAMPLES_48K,
    );
    let mut mono_buf = vec![0.0_f32; MAX_RENDER_FRAMES];
    let mut raw_out_buf = vec![0u8; MAX_RENDER_FRAMES * 8 * 4];

    while !shared.stop_flag.load(Ordering::Acquire) {
        let Ok(enumerator) = DeviceEnumerator::new() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(200));
            continue;
        };

        if !is_monitor {
            let (hijacked, _) = is_default_render_virtual_cable(&enumerator);
            shared
                .default_render_is_virtual_cable
                .store(hijacked, Ordering::Release);
        }

        let Some(dev) = resolve_render_device(&enumerator, render_id.as_deref(), prefer_virtual_cable)
        else {
            if is_monitor {
                shared.monitor_active.store(false, Ordering::Release);
            } else {
                shared.render_active.store(false, Ordering::Release);
            }
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(250));
            continue;
        };

        let Ok(mut audio_client) = dev.get_iaudioclient() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(200));
            continue;
        };

        let channels = audio_client
            .get_mixformat()
            .map(|f| f.get_nchannels().clamp(1, 8))
            .unwrap_or(2) as usize;

        let desired_fmt = WaveFormat::new(
            32,
            32,
            SampleType::Float,
            RENDER_SAMPLE_RATE_HZ as usize,
            channels,
            None,
        );

        let mode = StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: WASAPI_BUFFER_DURATION_HNS,
        };

        if audio_client
            .initialize_client(&desired_fmt, Direction::Render, mode, None)
            .is_err()
        {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(200));
            continue;
        }

        let Ok(event_handle) = audio_client.set_get_eventhandle() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(200));
            continue;
        };
        let Ok(render_client) = audio_client.get_audiorenderclient() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(200));
            continue;
        };
        let Ok(buf_frames) = audio_client.get_buffer_size() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(200));
            continue;
        };

        // Pre-fill initial buffer with silence so start_stream() begins glitch-free.
        let init_frames = (buf_frames as usize).min(MAX_RENDER_FRAMES);
        let init_bytes = init_frames * channels * 4;
        raw_out_buf[..init_bytes].fill(0);
        let _ = render_client.write_to_device(&raw_out_buf[..init_bytes], None);

        if audio_client.start_stream().is_err() {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(200));
            continue;
        }

        if is_monitor {
            shared.monitor_active.store(true, Ordering::Release);
        } else {
            shared.render_active.store(true, Ordering::Release);
        }

        // Real-time render loop — ZERO heap allocations, ZERO mutex locks.
        while !shared.stop_flag.load(Ordering::Acquire) {
            match event_handle.wait_for_event(50) {
                Ok(()) | Err(WasapiError::EventTimeout) => {}
                Err(_) => break,
            }

            let avail = match audio_client.get_available_space_in_frames() {
                Ok(n) => (n as usize).min(MAX_RENDER_FRAMES),
                Err(_) => break, // Device invalidated -> re-open render sink cleanly
            };
            if avail == 0 {
                continue;
            }

            // Enforce bounded ~25–30 ms jitter watermark against BT-to-VB-Cable crystal clock drift.
            let _ = smoother.clamp_clock_drift(
                &mut consumer,
                RINGBUF_HIGH_WATERMARK_SAMPLES_48K,
                RINGBUF_TARGET_JITTER_SAMPLES_48K,
            );

            let new_underrun = if shared.capture_primed.load(Ordering::Acquire) {
                smoother.drain_or_fadeout(&mut consumer, &mut mono_buf[..avail])
            } else {
                mono_buf[..avail].fill(0.0);
                false
            };
            if new_underrun && !is_monitor {
                shared
                    .underrun_count
                    .store(smoother.underrun_events(), Ordering::Release);
            }

            // Duplicate mono float32 into interleaved render channels (pre-allocated slice).
            let total_bytes = avail * channels * 4;
            let mut byte_off = 0usize;
            for i in 0..avail {
                let b = mono_buf[i].to_le_bytes();
                for _ch in 0..channels {
                    raw_out_buf[byte_off..byte_off + 4].copy_from_slice(&b);
                    byte_off += 4;
                }
            }

            if render_client
                .write_to_device(&raw_out_buf[..total_bytes], None)
                .is_err()
            {
                break;
            }
        }

        let _ = audio_client.stop_stream();
        if is_monitor {
            shared.monitor_active.store(false, Ordering::Release);
        } else {
            shared.render_active.store(false, Ordering::Release);
        }
    }
}

/// Capture + `DspPipeline` + Bluetooth HFP <-> LE Audio hot-swap recovery thread.
fn run_capture_dsp_loop<P1, P2>(
    shared: Arc<SharedState>,
    capture_id: Option<String>,
    mut primary_prod: P1,
    mut monitor_prod: Option<P2>,
) where
    P1: Producer<Item = f32> + Observer,
    P2: Producer<Item = f32> + Observer,
{
    let _ = wasapi::initialize_mta();
    let _mmcss = MmcssGuard::enter_pro_audio();

    // CRITICAL: Pre-warm RNNoise lazy FFT plans on THIS audio thread before entering RT loop.
    RnnoiseEnhancer::warm_up_thread_fft_plans();

    let enumerator = match DeviceEnumerator::new() {
        Ok(e) => e,
        Err(_) => {
            shared
                .engine_state
                .store(EngineState::Error as u32, Ordering::Release);
            return;
        }
    };

    // Register IMMNotificationClient to wake hot-swap recovery on BT endpoint transitions.
    let _notif_guard = register_notification_listener(&enumerator, &shared);

    let prefer_buds = capture_id
        .as_deref()
        .map(|s| s.is_empty())
        .unwrap_or(true);

    let mut current_tier = EngineTier::from_u32(shared.requested_tier.load(Ordering::Acquire));
    let (mut pipeline, init_status) = {
        let prebuilt = shared
            .pending_pipeline
            .swap(core::ptr::null_mut(), Ordering::AcqRel);
        if !prebuilt.is_null() {
            (unsafe { Box::from_raw(prebuilt) }, PipelineStatus::Ok)
        } else {
            let (p, st) =
                DspPipeline::with_config_status(48_000, RENDER_SAMPLE_RATE_HZ, current_tier);
            (Box::new(p), st)
        }
    };
    update_tier_atomics(&shared, &pipeline, init_status);
    let mut last_status;
    let mut hotswap = HotSwapController::new(48_000);
    let mut first_open = true;
    let mut total_primed_samples: usize = 0;

    // Pre-allocated capture & DSP scratch buffers (ZERO heap allocations inside RT loop).
    let mut raw_cap_buf = vec![0u8; MAX_CAPTURE_RAW_BYTES];
    let mut mono_in_buf = vec![0.0_f32; MAX_CAPTURE_MONO_SAMPLES];
    let mut dsp_out_buf = vec![0.0_f32; MAX_DSP_OUT_SAMPLES];

    let start_instant = Instant::now();

    while !shared.stop_flag.load(Ordering::Acquire) {
        // Consume any off-thread pre-built GTCRN pipeline before opening capture.
        let pending_ptr = shared
            .pending_pipeline
            .swap(core::ptr::null_mut(), Ordering::AcqRel);
        if !pending_ptr.is_null() {
            let mut next_pipe = unsafe { Box::from_raw(pending_ptr) };
            next_pipe.snap_params(pipeline.params());
            let old_pipe = core::mem::replace(&mut pipeline, next_pipe);
            let prev_retired = shared
                .retired_pipeline
                .swap(Box::into_raw(old_pipe), Ordering::AcqRel);
            if !prev_retired.is_null() {
                // Off-packet (capture stopped), safe to reclaim any uncollected retired pointer.
                unsafe { drop(Box::from_raw(prev_retired)) };
            }
            update_tier_atomics(&shared, &pipeline, PipelineStatus::Ok);
        }

        let Some(dev) = resolve_capture_device(&enumerator, capture_id.as_deref(), prefer_buds) else {
            shared.capture_active.store(false, Ordering::Release);
            shared
                .engine_state
                .store(EngineState::RecoveringCapture as u32, Ordering::Release);
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
            continue;
        };

        let friendly_name = dev.get_friendlyname().unwrap_or_default();
        let is_buds = classify_galaxy_buds(&friendly_name);
        let sysfx = inspect_endpoint_sysfx_enabled(&dev);
        shared.sysfx_warning_active.store(sysfx, Ordering::Release);

        let Ok(mut audio_client) = dev.get_iaudioclient() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
            continue;
        };

        let Ok(mix_fmt) = audio_client.get_mixformat() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
            continue;
        };

        let mix_sr = mix_fmt.get_samplespersec();
        let mix_ch = mix_fmt.get_nchannels().max(1) as usize;
        let mix_bits = mix_fmt.get_bitspersample();
        let mix_subfmt = mix_fmt.get_subformat().unwrap_or(SampleType::Float);
        let bt_kind = classify_bt_profile(mix_sr);

        // Capture natively when mix format is an exact BT rate (8/16/32/48 kHz);
        // otherwise let WASAPI autoconvert exotic rates (e.g. 44.1 kHz) to 48 kHz float32.
        let exact_bt_rate = matches!(mix_sr, 8_000 | 16_000 | 32_000 | 48_000);
        let (capture_fmt, capture_sr, capture_ch, capture_bits, capture_subfmt, autoconvert) =
            if exact_bt_rate {
                (mix_fmt, mix_sr, mix_ch, mix_bits, mix_subfmt, false)
            } else {
                let target_sr = nearest_supported_dsp_rate(mix_sr);
                let f = WaveFormat::new(32, 32, SampleType::Float, target_sr as usize, 1, None);
                (f, target_sr, 1usize, 32u16, SampleType::Float, true)
            };

        let mode = StreamMode::EventsShared {
            autoconvert,
            buffer_duration_hns: WASAPI_BUFFER_DURATION_HNS,
        };

        if audio_client
            .initialize_client(&capture_fmt, Direction::Capture, mode, None)
            .is_err()
        {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
            continue;
        }

        let Ok(event_handle) = audio_client.set_get_eventhandle() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
            continue;
        };
        let Ok(capture_client) = audio_client.get_audiocaptureclient() else {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
            continue;
        };

        current_tier = EngineTier::from_u32(shared.requested_tier.load(Ordering::Acquire));
        if first_open {
            last_status = pipeline.reconfigure(capture_sr, current_tier);
            hotswap.fade_in_mut().arm();
            first_open = false;
        } else {
            last_status = hotswap.complete_recovery(capture_sr, &mut pipeline, current_tier);
            shared
                .hotswap_count
                .store(hotswap.hotswap_count(), Ordering::Release);
        }

        // Apply latest UI params before starting capture.
        if let Some(p) = unsafe { shared.params_buf.try_read_rt() } {
            pipeline.snap_params(p);
        }

        shared
            .active_sample_rate_hz
            .store(mix_sr, Ordering::Release);
        shared
            .bt_profile_kind
            .store(bt_kind as u32, Ordering::Release);
        update_tier_atomics(&shared, &pipeline, last_status);
        shared
            .notification_dirty
            .store(false, Ordering::Release);

        if audio_client.start_stream().is_err() {
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
            continue;
        }

        shared.capture_active.store(true, Ordering::Release);
        shared
            .engine_state
            .store(EngineState::Running as u32, Ordering::Release);
        let _ = is_buds; // Reserved for future per-device telemetry diagnostics

        let bytes_per_frame = (capture_bits as usize / 8).max(2) * capture_ch;
        let mut invalidated_hr = 0u32;

        // Real-time capture + DSP loop — ZERO heap allocations, ZERO mutex locks.
        while !shared.stop_flag.load(Ordering::Acquire) {
            // Atomic lock-free swap of an off-thread pre-built GTCRN pipeline (0 allocs, 0 deallocs in RT!).
            let pending_ptr = shared
                .pending_pipeline
                .swap(core::ptr::null_mut(), Ordering::AcqRel);
            if !pending_ptr.is_null() {
                let mut next_pipe = unsafe { Box::from_raw(pending_ptr) };
                if next_pipe.input_sample_rate() == capture_sr {
                    next_pipe.snap_params(pipeline.params());
                    let old_pipe = core::mem::replace(&mut pipeline, next_pipe);
                    // Retire old pipeline atomically for off-thread deallocation (never dealloc on RT thread).
                    let prev_retired = shared
                        .retired_pipeline
                        .swap(Box::into_raw(old_pipe), Ordering::AcqRel);
                    if !prev_retired.is_null() {
                        // Store back if a prior retired pointer was still unclaimed; will be reclaimed off-RT.
                        let _ = shared.retired_pipeline.swap(prev_retired, Ordering::AcqRel);
                    }
                    hotswap.fade_in_mut().arm();
                    current_tier = pipeline.tier();
                    update_tier_atomics(&shared, &pipeline, PipelineStatus::Ok);
                } else {
                    // Rate changed mid-load: put pointer back and re-open off-packet so reconfigure runs off-RT.
                    let _ = shared.pending_pipeline.swap(Box::into_raw(next_pipe), Ordering::AcqRel);
                    break;
                }
            }
            let req_tier = EngineTier::from_u32(shared.requested_tier.load(Ordering::Acquire));
            if req_tier != current_tier && req_tier != EngineTier::Gtcrn {
                break;
            }
            // Check IMMNotificationClient invalidation trigger.
            if shared.notification_dirty.swap(false, Ordering::AcqRel) {
                if capture_device_format_or_state_changed(&dev, mix_sr) {
                    invalidated_hr = crate::state_machine::AUDCLNT_E_DEVICE_INVALIDATED;
                    break;
                }
            }

            // Wait for next shared-mode capture packet event.
            match event_handle.wait_for_event(50) {
                Ok(()) | Err(WasapiError::EventTimeout) => {}
                Err(e) => {
                    invalidated_hr = extract_hresult(&e);
                    break;
                }
            }

            // Drain all queued capture packets without allocating.
            let mut packet_failed = false;
            loop {
                let next_frames = match capture_client.get_next_packet_size() {
                    Ok(Some(0)) | Ok(None) => break,
                    Ok(Some(n)) => n as usize,
                    Err(e) => {
                        invalidated_hr = extract_hresult(&e);
                        packet_failed = true;
                        break;
                    }
                };

                let frames_to_read = next_frames.min(MAX_CAPTURE_MONO_SAMPLES);
                let byte_len = (frames_to_read * bytes_per_frame).min(MAX_CAPTURE_RAW_BYTES);
                let (read_frames, _info) =
                    match capture_client.read_from_device(&mut raw_cap_buf[..byte_len]) {
                        Ok(res) => res,
                        Err(e) => {
                            invalidated_hr = extract_hresult(&e);
                            packet_failed = true;
                            break;
                        }
                    };
                let n_frames = (read_frames as usize).min(MAX_CAPTURE_MONO_SAMPLES);
                if n_frames == 0 {
                    break;
                }

                // Pull latest lock-free UI params.
                if let Some(new_params) = unsafe { shared.params_buf.try_read_rt() } {
                    pipeline.set_params(new_params);
                }

                // Convert interleaved WASAPI capture buffer to mono f32.
                decode_to_mono_f32(
                    &raw_cap_buf[..n_frames * bytes_per_frame],
                    n_frames,
                    capture_ch,
                    capture_bits,
                    capture_subfmt,
                    &mut mono_in_buf[..n_frames],
                );

                // Zero-allocation shared Rust DSP processing -> 48 kHz mono output.
                let produced = pipeline.process(&mono_in_buf[..n_frames], &mut dsp_out_buf);
                if produced > 0 {
                    hotswap
                        .fade_in_mut()
                        .apply_in_place(&mut dsp_out_buf[..produced]);

                    // Keep primary ringbuf latency bounded (~80 ms max backlog).
                    let pushed = primary_prod.push_slice(&dsp_out_buf[..produced]);
                    if !shared.capture_primed.load(Ordering::Relaxed) {
                        total_primed_samples = total_primed_samples.saturating_add(pushed);
                        if total_primed_samples >= RINGBUF_PREBUFFER_SAMPLES_48K {
                            shared.capture_primed.store(true, Ordering::Release);
                        }
                    }

                    // Best-effort non-blocking push to optional local monitor sink.
                    if let Some(mon) = monitor_prod.as_mut() {
                        let _ = mon.push_slice(&dsp_out_buf[..produced]);
                    }
                }

                // Wait-free 30 Hz telemetry snapshot handoff to UI.
                unsafe {
                    shared.telemetry_buf.write_rt(pipeline.telemetry());
                }
            }

            if packet_failed {
                break;
            }
        }

        // Drop capture IAudioClient cleanly (primary render thread stays continuously alive!).
        let _ = audio_client.stop_stream();
        drop(capture_client);
        drop(audio_client);
        shared.capture_active.store(false, Ordering::Release);

        if shared.stop_flag.load(Ordering::Acquire) {
            break;
        }

        // If triggered by AUDCLNT_E_DEVICE_INVALIDATED or BT hot-swap notification, debounce 200 ms.
        if is_device_invalidated_hresult(invalidated_hr) || invalidated_hr != 0 {
            let now_ms = start_instant.elapsed().as_millis() as u64;
            let _ = hotswap.trigger_invalidation(invalidated_hr, now_ms);
            shared
                .engine_state
                .store(EngineState::RecoveringCapture as u32, Ordering::Release);
            sleep_interruptible(&shared.stop_flag, Duration::from_millis(HOTSWAP_DEBOUNCE_MS));
        }
    }
}

fn update_tier_atomics(shared: &SharedState, pipeline: &DspPipeline, status: PipelineStatus) {
    shared
        .active_tier
        .store(pipeline.tier() as u32, Ordering::Release);
    shared.fallback_to_rnnoise.store(
        status == PipelineStatus::FallbackToRnnoise,
        Ordering::Release,
    );
}

fn register_notification_listener(
    enumerator: &DeviceEnumerator,
    shared: &Arc<SharedState>,
) -> Option<wasapi::DeviceEventRegistration> {
    let mut callbacks = DeviceEventCallbacks::new();
    let s1 = Arc::clone(shared);
    callbacks.set_device_state_callback(move |_id, _state| {
        s1.notification_dirty.store(true, Ordering::Release);
    });
    let s2 = Arc::clone(shared);
    callbacks.set_device_added_callback(move |_id| {
        s2.notification_dirty.store(true, Ordering::Release);
    });
    let s3 = Arc::clone(shared);
    callbacks.set_device_removed_callback(move |_id| {
        s3.notification_dirty.store(true, Ordering::Release);
    });
    let s4 = Arc::clone(shared);
    callbacks.set_property_value_callback(move |_id, _key| {
        s4.notification_dirty.store(true, Ordering::Release);
    });
    let s5 = Arc::clone(shared);
    callbacks.set_default_device_callback(move |_dir, _role, _id| {
        s5.notification_dirty.store(true, Ordering::Release);
    });
    enumerator.register_notification_callback(callbacks).ok()
}

fn capture_device_format_or_state_changed(dev: &Device, current_sr: u32) -> bool {
    if !matches!(dev.get_state(), Ok(wasapi::DeviceState::Active)) {
        return true;
    }
    if let Ok(client) = dev.get_iaudioclient() {
        if let Ok(fmt) = client.get_mixformat() {
            if fmt.get_samplespersec() != current_sr {
                return true;
            }
        }
    }
    false
}

fn extract_hresult(err: &WasapiError) -> u32 {
    match err {
        WasapiError::Windows(w) => w.code().0 as u32,
        _ => 0,
    }
}

fn sleep_interruptible(stop_flag: &AtomicBool, total: Duration) {
    let step = Duration::from_millis(10);
    let mut elapsed = Duration::ZERO;
    while elapsed < total && !stop_flag.load(Ordering::Acquire) {
        let d = step.min(total - elapsed);
        thread::sleep(d);
        elapsed += d;
    }
}

/// Converts interleaved IEEE float32 or PCM16/24/32 capture frames into mono normalized `f32`.
fn decode_to_mono_f32(
    raw: &[u8],
    frames: usize,
    channels: usize,
    bits: u16,
    subfmt: SampleType,
    out: &mut [f32],
) {
    let inv_ch = 1.0 / (channels.max(1) as f32);
    match (subfmt, bits) {
        (SampleType::Float, 32) => {
            let stride = channels * 4;
            for f in 0..frames {
                let mut sum = 0.0_f32;
                let base = f * stride;
                for c in 0..channels {
                    let off = base + c * 4;
                    if off + 4 <= raw.len() {
                        sum += f32::from_le_bytes([
                            raw[off],
                            raw[off + 1],
                            raw[off + 2],
                            raw[off + 3],
                        ]);
                    }
                }
                out[f] = sum * inv_ch;
            }
        }
        (SampleType::Int, 16) => {
            const INV_16: f32 = 1.0 / 32768.0;
            let stride = channels * 2;
            for f in 0..frames {
                let mut sum = 0.0_f32;
                let base = f * stride;
                for c in 0..channels {
                    let off = base + c * 2;
                    if off + 2 <= raw.len() {
                        let v = i16::from_le_bytes([raw[off], raw[off + 1]]);
                        sum += (v as f32) * INV_16;
                    }
                }
                out[f] = sum * inv_ch;
            }
        }
        (SampleType::Int, 32) => {
            const INV_32: f32 = 1.0 / 2_147_483_648.0;
            let stride = channels * 4;
            for f in 0..frames {
                let mut sum = 0.0_f32;
                let base = f * stride;
                for c in 0..channels {
                    let off = base + c * 4;
                    if off + 4 <= raw.len() {
                        let v = i32::from_le_bytes([
                            raw[off],
                            raw[off + 1],
                            raw[off + 2],
                            raw[off + 3],
                        ]);
                        sum += (v as f32) * INV_32;
                    }
                }
                out[f] = sum * inv_ch;
            }
        }
        _ => {
            out[..frames].fill(0.0);
        }
    }
}
