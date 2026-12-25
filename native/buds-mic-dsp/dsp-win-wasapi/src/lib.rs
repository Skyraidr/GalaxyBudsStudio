//! Windows WASAPI shared-mode capture/render engine with Bluetooth HFP/LE Audio
//! hot-swap recovery (`PLAN.md` §3 Plane C1).
//!
//! - On Windows (`#[cfg(windows)]`), runs event-driven shared-mode WASAPI with MMCSS `Pro Audio`
//!   priority, lock-free SPSC `ringbuf`, continuously-alive 48 kHz virtual-mic render thread,
//!   and `IMMNotificationClient` + `AUDCLNT_E_DEVICE_INVALIDATED` hot-swap recovery.
//! - On non-Windows targets (Android/Linux/macOS), exposes only the OS-agnostic state machine
//!   types so workspace compilation never pulls Win32 dependencies.

pub mod state_machine;
pub mod triple_buf;

#[cfg(windows)]
pub mod endpoints;
#[cfg(windows)]
pub mod engine;

pub use state_machine::{
    classify_bt_profile, classify_galaxy_buds, classify_virtual_cable, extract_mmdevice_guid,
    is_device_invalidated_hresult, nearest_supported_dsp_rate, AudioEndpointInfo, BtProfileKind,
    EndpointDirection, EngineState, FadeInEnvelope, HotSwapController, RenderUnderrunSmoother,
    WasapiEnumerationResult, WasapiStatus, AUDCLNT_E_DEVICE_INVALIDATED, HOTSWAP_DEBOUNCE_MS,
    HOTSWAP_FADEIN_SAMPLES_48K, RENDER_SAMPLE_RATE_HZ, RINGBUF_HIGH_WATERMARK_SAMPLES_48K,
    RINGBUF_PREBUFFER_SAMPLES_48K, RINGBUF_TARGET_JITTER_SAMPLES_48K,
    UNDERRUN_FADEOUT_SAMPLES_48K,
};

#[cfg(windows)]
pub use endpoints::enumerate_endpoints;
#[cfg(windows)]
pub use engine::WasapiEngine;

#[cfg(test)]
mod tests {
    use super::*;
    use dsp_core::{DspParams, DspPipeline, EngineTier, PipelineStatus};
    use ringbuf::traits::{Producer, Split};
    use ringbuf::HeapRb;

    #[test]
    fn ringbuf_underrun_applies_5ms_fadeout_to_silence_without_teardown() {
        let rb = HeapRb::<f32>::new(1024);
        let (mut prod, mut cons) = rb.split();
        let mut smoother = RenderUnderrunSmoother::new(UNDERRUN_FADEOUT_SAMPLES_48K);

        // Push 128 hot samples (0.8 amplitude) then let the buffer run dry.
        let active = vec![0.8_f32; 128];
        assert_eq!(prod.push_slice(&active), 128);

        let mut render_block = vec![0.0_f32; 512];
        let triggered = smoother.drain_or_fadeout(&mut cons, &mut render_block);
        assert!(triggered, "Expected underrun edge to be detected");
        assert_eq!(smoother.underrun_events(), 1);
        assert!(smoother.is_in_underrun());

        // First 128 samples are exact live audio.
        assert!((render_block[0] - 0.8).abs() < 1e-6);
        assert!((render_block[127] - 0.8).abs() < 1e-6);

        // Next 240 samples (5 ms at 48 kHz) monotonically ramp down to 0.0 (no click).
        assert!(render_block[128] < 0.8 && render_block[128] > 0.78);
        for i in 129..(128 + UNDERRUN_FADEOUT_SAMPLES_48K) {
            assert!(
                render_block[i] <= render_block[i - 1],
                "Fade-out must be monotonic at sample {i}"
            );
        }
        // Tail past 5 ms is exact silence (0.0).
        for &s in &render_block[(128 + UNDERRUN_FADEOUT_SAMPLES_48K)..] {
            assert_eq!(s, 0.0);
        }

        // Subsequent empty blocks stay silent without incrementing underrun_events again.
        let mut next_block = vec![1.0_f32; 256];
        assert!(!smoother.drain_or_fadeout(&mut cons, &mut next_block));
        assert_eq!(smoother.underrun_events(), 1);
        assert!(next_block.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn hotswap_200ms_debounce_invalidation_and_10ms_fadein_across_bt_rates() {
        let mut pipeline = DspPipeline::with_config(16_000, 48_000, EngineTier::Rnnoise);
        let mut params = DspParams::default();
        params.hpf_enabled = false;
        params.bypass = true;
        pipeline.snap_params(params);

        let mut ctrl = HotSwapController::new(16_000);
        assert_eq!(ctrl.state(), EngineState::Running);
        assert_eq!(ctrl.hotswap_count(), 0);

        // Simulate AUDCLNT_E_DEVICE_INVALIDATED (0x88890004) at t = 1000 ms.
        assert!(ctrl.trigger_invalidation(AUDCLNT_E_DEVICE_INVALIDATED, 1000));
        assert_eq!(ctrl.state(), EngineState::RecoveringCapture);
        assert!(!ctrl.is_debounce_elapsed(1150));
        assert!(!ctrl.is_debounce_elapsed(1199));
        assert!(ctrl.is_debounce_elapsed(1200));

        // Recover at 32 kHz LE Audio -> DspPipeline::reconfigure() + 10 ms fade-in armed.
        assert_eq!(
            ctrl.complete_recovery(32_000, &mut pipeline, EngineTier::Rnnoise),
            PipelineStatus::Ok
        );
        assert_eq!(ctrl.state(), EngineState::Running);
        assert_eq!(ctrl.active_sample_rate_hz(), 32_000);
        assert_eq!(pipeline.input_sample_rate(), 32_000);
        assert_eq!(ctrl.hotswap_count(), 1);
        assert!(ctrl.fade_in_mut().is_active());

        // Verify 10 ms fade-in (480 samples at 48 kHz) ramps smoothly 0.0 -> 1.0.
        let mut resume_buf = vec![1.0_f32; 600];
        ctrl.fade_in_mut().apply_in_place(&mut resume_buf);
        assert_eq!(resume_buf[0], 0.0);
        assert!((resume_buf[240] - 0.5).abs() < 0.01);
        assert!((resume_buf[479] - (479.0 / 480.0)).abs() < 1e-4);
        assert_eq!(resume_buf[480], 1.0);
        assert!(!ctrl.fade_in_mut().is_active());

        // Cycle 32 kHz -> 48 kHz -> 16 kHz HFP -> 32 kHz LE Audio cleanly without panics/leaks.
        for &rate in &[48_000_u32, 16_000, 32_000] {
            assert!(ctrl.trigger_invalidation(AUDCLNT_E_DEVICE_INVALIDATED, 2000));
            assert_eq!(
                ctrl.complete_recovery(rate, &mut pipeline, EngineTier::Rnnoise),
                PipelineStatus::Ok
            );
            assert_eq!(pipeline.input_sample_rate(), rate);
        }
        assert_eq!(ctrl.hotswap_count(), 4);
    }

    #[test]
    fn endpoint_heuristics_and_bt_profile_classification_match_spec() {
        assert!(classify_galaxy_buds("Headset (Galaxy Buds4 Pro Hands-Free)"));
        assert!(classify_galaxy_buds("Microphone (Galaxy Buds 4 Pro LE Audio)"));
        assert!(!classify_galaxy_buds("Microphone (Realtek High Definition Audio)"));

        assert!(classify_virtual_cable("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(classify_virtual_cable("CABLE Output (VB-Audio Virtual Cable)"));
        assert!(classify_virtual_cable("VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)"));
        assert!(!classify_virtual_cable("Speakers (Realtek USB Audio)"));

        assert_eq!(classify_bt_profile(8_000), BtProfileKind::HfpCvsd8k);
        assert_eq!(classify_bt_profile(16_000), BtProfileKind::HfpMsbc16k);
        assert_eq!(classify_bt_profile(32_000), BtProfileKind::LeAudio32k);
        assert_eq!(classify_bt_profile(48_000), BtProfileKind::Fullband48k);

        assert_eq!(
            extract_mmdevice_guid("{0.0.1.00000000}.{a1b2c3d4-0000-1111-2222-333344445555}"),
            Some("{a1b2c3d4-0000-1111-2222-333344445555}")
        );
        assert_eq!(extract_mmdevice_guid("invalid-id"), None);
    }

    #[test]
    fn clock_drift_guard_clamps_ringbuf_to_bounded_25ms_30ms_watermark() {
        use ringbuf::traits::Observer;

        let rb = HeapRb::<f32>::new(8192);
        let (mut prod, mut cons) = rb.split();
        let mut smoother = RenderUnderrunSmoother::new(UNDERRUN_FADEOUT_SAMPLES_48K);

        // Push 3600 samples (75 ms at 48 kHz) simulating BT crystal clock running faster than VB-Cable.
        let burst = vec![0.25_f32; 3600];
        assert_eq!(prod.push_slice(&burst), 3600);
        assert_eq!(cons.occupied_len(), 3600);

        // Watermark guard trims excess oldest samples back to target (~35 ms = 1680 samples).
        let trimmed = smoother.clamp_clock_drift(
            &mut cons,
            RINGBUF_HIGH_WATERMARK_SAMPLES_48K,
            RINGBUF_TARGET_JITTER_SAMPLES_48K,
        );
        assert_eq!(trimmed, 3600 - RINGBUF_TARGET_JITTER_SAMPLES_48K);
        assert_eq!(cons.occupied_len(), RINGBUF_TARGET_JITTER_SAMPLES_48K);
        assert_eq!(smoother.drift_trimmed_samples(), trimmed as u64);

        // Under watermark (<= 60 ms), zero samples are dropped.
        assert_eq!(
            smoother.clamp_clock_drift(
                &mut cons,
                RINGBUF_HIGH_WATERMARK_SAMPLES_48K,
                RINGBUF_TARGET_JITTER_SAMPLES_48K,
            ),
            0
        );
    }

    #[test]
    fn prebuffer_absorbs_bt_hfp_20ms_packet_bursts_with_zero_underruns() {
        use ringbuf::traits::Observer;

        let rb = HeapRb::<f32>::new(8192);
        let (mut prod, mut cons) = rb.split();
        let mut smoother = RenderUnderrunSmoother::with_prebuffer(
            UNDERRUN_FADEOUT_SAMPLES_48K,
            RINGBUF_PREBUFFER_SAMPLES_48K,
        );
        let mut out = vec![0.0_f32; 480]; // 10 ms render period at 48 kHz

        // During initial startup priming (before 30 ms cushion), emit silence with 0 underrun counts.
        assert!(!smoother.drain_or_fadeout(&mut cons, &mut out));
        assert_eq!(smoother.underrun_events(), 0);
        assert!(out.iter().all(|&s| s == 0.0));

        // Deliver two 20 ms HFP bursts (960 samples each = 1920 >= 1440 prebuffer).
        let burst = vec![0.5_f32; 960];
        assert_eq!(prod.push_slice(&burst), 960);
        assert!(!smoother.drain_or_fadeout(&mut cons, &mut out)); // still priming (< 1440)
        assert_eq!(prod.push_slice(&burst), 960);
        assert_eq!(cons.occupied_len(), 1920);

        // Now alternate 10 ms render drains with bursty 20 ms capture arrivals (simulating HFP jitter):
        for step in 0..20 {
            if step % 2 == 1 {
                assert_eq!(prod.push_slice(&burst), 960);
            }
            assert!(!smoother.drain_or_fadeout(&mut cons, &mut out));
            assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-6));
        }
        assert_eq!(smoother.underrun_events(), 0);
    }

    #[test]
    fn startup_before_first_primed_capture_never_increments_underrun_count() {
        let rb = HeapRb::<f32>::new(8192);
        let (mut prod, mut cons) = rb.split();

        // Even with prebuffer=0, idle render callbacks before capture delivers audio must stay at 0 underruns.
        let mut no_prebuf = RenderUnderrunSmoother::new(UNDERRUN_FADEOUT_SAMPLES_48K);
        let mut out = vec![1.0_f32; 480];
        for _ in 0..5 {
            assert!(!no_prebuf.drain_or_fadeout(&mut cons, &mut out));
            assert!(out.iter().all(|&s| s == 0.0));
        }
        assert_eq!(no_prebuf.underrun_events(), 0);

        // With prebuffer=1440 and a large initial render wakeup (1920 frames > 1440),
        // priming waits until at least max(prebuffer, out.len()) samples exist so startup never triggers an underrun.
        let mut prebuf = RenderUnderrunSmoother::with_prebuffer(
            UNDERRUN_FADEOUT_SAMPLES_48K,
            RINGBUF_PREBUFFER_SAMPLES_48K,
        );
        let mut big_out = vec![0.0_f32; 1920];
        assert_eq!(prod.push_slice(&vec![0.3_f32; 1440]), 1440);
        assert!(!prebuf.drain_or_fadeout(&mut cons, &mut big_out));
        assert_eq!(prebuf.underrun_events(), 0);

        assert_eq!(prod.push_slice(&vec![0.3_f32; 480]), 480);
        assert!(!prebuf.drain_or_fadeout(&mut cons, &mut big_out));
        assert_eq!(prebuf.underrun_events(), 0);
        assert!(big_out.iter().all(|&s| (s - 0.3).abs() < 1e-6));
    }
}
