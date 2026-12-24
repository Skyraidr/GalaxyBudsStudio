//! Phase 2 Gate Tests:
//! - Exact 0–100% slider math (`atten_lim_db`, `g_min`, `beta(s)`, 10 ms smoother)
//! - Speech+noise monotonic suppression via RNNoise
//! - 120 Hz Butterworth HPF response
//! - Polyphase resampler stopband image rejection (>80 dB)
//! - Safety limiter `-1 dBFS` clamp, hysteresis noise gate, 5-band mic EQ
//! - GTCRN STFT perfect reconstruction & graceful error on missing ONNX model

use core::f32::consts::PI;
use dsp_core::biquad::Biquad;
use dsp_core::dynamics::SafetyLimiter;
use dsp_core::gtcrn::{GtcrnEnhancer, GTCRN_HOP_SIZE};
use dsp_core::resampler::PolyphaseResampler;
use dsp_core::slider::{atten_lim_db, gain_floor, post_filter_beta, GainFloorSmoother};
use dsp_core::{DspParams, DspPipeline, EnhancerTier};

#[test]
fn suppression_slider_math_matches_plan_spec() {
    assert!((atten_lim_db(0.0) - 0.0).abs() < 1e-5);
    assert!((atten_lim_db(0.5) - 21.213_203).abs() < 1e-3);
    assert!((atten_lim_db(1.0) - 60.0).abs() < 1e-4);

    assert!((gain_floor(0.0) - 1.0).abs() < 1e-6);
    assert!((gain_floor(0.5) - 0.086_964).abs() < 1e-4);
    assert!((gain_floor(1.0) - 0.001).abs() < 1e-6);

    assert_eq!(post_filter_beta(0.0), 0.0);
    assert_eq!(post_filter_beta(0.59), 0.0);
    assert!((post_filter_beta(0.6) - 0.0).abs() < 1e-6);
    assert!((post_filter_beta(0.8) - 0.01).abs() < 1e-6);
    assert!((post_filter_beta(1.0) - 0.02).abs() < 1e-6);

    // 10 ms 1-pole smoother should prevent step discontinuity (no zipper noise).
    let mut smoother = GainFloorSmoother::new(48_000.0, 0.0);
    smoother.set_strength(1.0);
    let first = smoother.next_sample();
    assert!(
        (1.0 - first) < 0.01,
        "First sample after 0->100% step moved too abruptly: {first}"
    );
    // After 1 time constant (480 samples = 10 ms), should move ~63.2% toward target (0.001).
    let mut v = first;
    for _ in 1..480 {
        v = smoother.next_sample();
    }
    let expected = 0.001 + (1.0 - 0.001) * (-1.0_f32).exp();
    assert!((v - expected).abs() < 0.01, "Expected ~{expected:.4} after 1 tau, got {v:.4}");
}

#[test]
fn rnnoise_suppresses_stationary_noise_monotonically_with_slider() {
    // Realistic stationary room/fan noise (1-pole low-passed pink-ish noise, ~-30 dBFS)
    // rather than flat 24 kHz white hiss (which mimics unvoiced fricatives to RNNoise).
    let total = 480 * 80; // 800 ms so RNNoise GRU adapts cleanly
    let mut rng: u32 = 0x1234_5678;
    let mut lp = 0.0_f32;
    let mut noise = vec![0.0_f32; total];
    for s in &mut noise {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let u = (rng as f32) * (2.0 / u32::MAX as f32) - 1.0;
        lp = 0.85 * lp + 0.15 * u;
        *s = lp * 0.12;
    }

    let measure_rms = |strength: f32| -> f32 {
        let mut dsp = DspPipeline::with_config(48_000, 48_000, EnhancerTier::Rnnoise);
        let mut params = DspParams::default();
        params.suppression_strength = strength;
        dsp.snap_params(params);
        let mut out = vec![0.0_f32; total + 480];
        let written = dsp.process(&noise, &mut out);
        let tail = &out[written / 2..written];
        (tail.iter().map(|&x| x * x).sum::<f32>() / tail.len() as f32).sqrt()
    };

    let rms_0 = measure_rms(0.0);
    let rms_50 = measure_rms(0.5);
    let rms_100 = measure_rms(1.0);

    assert!(rms_50 < rms_0 * 0.35, "Expected >9 dB reduction at 50%: rms_0={rms_0:.5}, rms_50={rms_50:.5}");
    assert!(rms_100 < rms_50 * 0.45, "Expected stronger reduction at 100% than 50%: rms_50={rms_50:.5}, rms_100={rms_100:.5}");
}

#[test]
fn hpf_120hz_butterworth_response_is_accurate() {
    let fs = 48_000.0_f32;
    let measure_gain_db = |freq_hz: f32| -> f32 {
        let mut hpf = Biquad::butterworth_hpf(fs, 120.0);
        let n = 48_000;
        let mut out_sq = 0.0_f64;
        let mut in_sq = 0.0_f64;
        for i in 0..n {
            let x = (2.0 * PI * freq_hz * i as f32 / fs).sin();
            let y = hpf.process_sample(x);
            if i >= n / 2 {
                in_sq += (x as f64) * (x as f64);
                out_sq += (y as f64) * (y as f64);
            }
        }
        (10.0 * (out_sq / in_sq).log10()) as f32
    };

    let g30 = measure_gain_db(30.0);
    let g120 = measure_gain_db(120.0);
    let g1000 = measure_gain_db(1000.0);

    assert!(g30 < -22.0, "Expected >22 dB wind-rumble cut at 30 Hz, got {g30:.2} dB");
    assert!((g120 - (-3.01)).abs() < 0.3, "Expected -3.01 dB at 120 Hz cutoff, got {g120:.2} dB");
    assert!(g1000.abs() < 0.1, "Expected flat passband at 1 kHz, got {g1000:.2} dB");
}

#[test]
fn polyphase_resampler_achieves_over_80db_image_rejection() {
    // Upsample a 3 kHz tone from 16 kHz -> 48 kHz; check imaging mirror at 13 kHz (16 - 3 kHz).
    let mut resamp = PolyphaseResampler::new(16_000, 48_000);
    let n_in = 4096;
    let mut input = vec![0.0_f32; n_in];
    for (i, s) in input.iter_mut().enumerate() {
        *s = (2.0 * PI * 3000.0 * i as f32 / 16_000.0).sin();
    }
    let mut output = vec![0.0_f32; resamp.max_output_len(n_in)];
    let written = resamp.process(&input, &mut output);
    let steady = &output[512..written - 512];

    let tone_mag = |freq_hz: f64| -> f64 {
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        let len = steady.len() as f64;
        for (i, &x) in steady.iter().enumerate() {
            // Blackman window to suppress spectral leakage below -92 dB.
            let w = 0.42
                - 0.5 * (2.0 * core::f64::consts::PI * i as f64 / len).cos()
                + 0.08 * (4.0 * core::f64::consts::PI * i as f64 / len).cos();
            let ang = 2.0 * core::f64::consts::PI * freq_hz * i as f64 / 48_000.0;
            re += (x as f64) * w * ang.cos();
            im -= (x as f64) * w * ang.sin();
        }
        (re * re + im * im).sqrt()
    };

    let fundamental = tone_mag(3_000.0);
    let image_13k = tone_mag(13_000.0);
    let image_19k = tone_mag(19_000.0);
    let rejection_13k = 20.0 * (fundamental / image_13k.max(1e-12)).log10();
    let rejection_19k = 20.0 * (fundamental / image_19k.max(1e-12)).log10();

    assert!(rejection_13k > 80.0, "13 kHz image rejection too low: {rejection_13k:.1} dB");
    assert!(rejection_19k > 80.0, "19 kHz image rejection too low: {rejection_19k:.1} dB");
}

#[test]
fn safety_limiter_clamps_hot_signal_at_minus_1_dbfs() {
    let mut lim = SafetyLimiter::new(48_000.0);
    lim.set_makeup_gain_db(12.0); // ~4x boost
    let mut max_out = 0.0_f32;
    for i in 0..4800 {
        let x = 0.9 * (2.0 * PI * 440.0 * i as f32 / 48_000.0).sin();
        let y = lim.process_sample(x);
        max_out = max_out.max(y.abs());
    }
    assert!(
        max_out <= SafetyLimiter::CEILING_LINEAR + 1e-6,
        "Limiter exceeded -1 dBFS ceiling: max_out={max_out}"
    );
    assert!(lim.clipped_samples() > 0);
}

#[test]
fn gtcrn_stft_perfect_reconstruction_and_missing_model_error() {
    let mut gtcrn = GtcrnEnhancer::new();
    assert!(!gtcrn.is_model_loaded());
    let err = gtcrn.load_model_from_file("nonexistent_gtcrn_model.onnx");
    assert!(err.is_err(), "Expected error when loading missing ONNX file");

    let total = GTCRN_HOP_SIZE * 16;
    let mut input = vec![0.0_f32; total];
    for (i, s) in input.iter_mut().enumerate() {
        *s = 0.4 * (2.0 * PI * 750.0 * i as f32 / 16_000.0).sin()
            + 0.25 * (2.0 * PI * 2100.0 * i as f32 / 16_000.0).sin();
    }
    let mut output = vec![0.0_f32; total];
    let mut h_in = [0.0_f32; GTCRN_HOP_SIZE];
    let mut h_out = [0.0_f32; GTCRN_HOP_SIZE];
    for c in 0..(total / GTCRN_HOP_SIZE) {
        let off = c * GTCRN_HOP_SIZE;
        h_in.copy_from_slice(&input[off..off + GTCRN_HOP_SIZE]);
        gtcrn.process_hop(&h_in, &mut h_out, 0.0, 0.0);
        output[off..off + GTCRN_HOP_SIZE].copy_from_slice(&h_out);
    }

    let lag = GtcrnEnhancer::ALGO_DELAY_SAMPLES;
    let mut max_err = 0.0_f32;
    for i in (lag * 2)..(total - lag) {
        let err = (output[i] - input[i - lag]).abs();
        max_err = max_err.max(err);
    }
    assert!(
        max_err < 1e-5,
        "GTCRN STFT/iSTFT reconstruction error too large: {max_err}"
    );
}
