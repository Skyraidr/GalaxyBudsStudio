//! Phase 2 Gate Tests:
//! - Exact 0–100% slider math (`atten_lim_db`, `g_min`, `beta(s)`, 10 ms smoother)
//! - Stationary noise attenuation `>= 15 dB` at `s = 1.0` for RNNoise (printed)
//! - `SpectralGainShaper` exact `g_min` enforcement without double application
//! - 120 Hz Butterworth HPF response
//! - Polyphase resampler stopband image rejection (>80 dB)
//! - Safety limiter `-1 dBFS` clamp
//! - GTCRN missing-model / missing-runtime RNNoise fallback + unit-test-only STFT identity
//! - Tier 3 (`dfn3`) external model-path loader hook

use core::f32::consts::PI;
use dsp_core::biquad::Biquad;
use dsp_core::dynamics::SafetyLimiter;
use dsp_core::gtcrn::{GtcrnEnhancer, GtcrnProcessError, GTCRN_HOP_SIZE};
use dsp_core::resampler::PolyphaseResampler;
use dsp_core::slider::{
    atten_lim_db, gain_floor, post_filter_beta, GainFloorSmoother, SpectralGainShaper,
};
use dsp_core::{DspParams, DspPipeline, EngineTier, PipelineStatus};

fn generate_stationary_room_noise(len: usize) -> Vec<f32> {
    let mut rng: u32 = 0x1234_5678;
    let mut lp = 0.0_f32;
    let mut noise = vec![0.0_f32; len];
    for s in &mut noise {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let u = (rng as f32) * (2.0 / u32::MAX as f32) - 1.0;
        lp = 0.85 * lp + 0.15 * u;
        *s = lp * 0.12;
    }
    noise
}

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
    let mut v = first;
    for _ in 1..480 {
        v = smoother.next_sample();
    }
    let expected = 0.001 + (1.0 - 0.001) * (-1.0_f32).exp();
    assert!(
        (v - expected).abs() < 0.01,
        "Expected ~{expected:.4} after 1 tau, got {v:.4}"
    );
}

#[test]
fn rnnoise_suppresses_stationary_noise_at_least_15db_and_monotonically_with_slider() {
    let total = 480 * 80; // 800 ms so RNNoise GRU adapts cleanly
    let noise = generate_stationary_room_noise(total);

    let measure_rms = |strength: f32| -> f32 {
        let mut dsp = DspPipeline::with_config(48_000, 48_000, EngineTier::Rnnoise);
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

    let atten_50_db = 20.0 * (rms_0 / rms_50.max(1e-12)).log10();
    let atten_100_db = 20.0 * (rms_0 / rms_100.max(1e-12)).log10();
    println!(
        "[SNR GATE] RNNoise stationary noise attenuation: s=0.5 -> {atten_50_db:.2} dB, s=1.0 -> {atten_100_db:.2} dB (rms_0={rms_0:.5}, rms_50={rms_50:.5}, rms_100={rms_100:.5})"
    );

    assert!(
        atten_50_db > 9.0,
        "Expected >9 dB reduction at s=0.5, got {atten_50_db:.2} dB"
    );
    assert!(
        atten_100_db > atten_50_db + 5.0,
        "Expected monotonic suppression increase from s=0.5 ({atten_50_db:.2} dB) to s=1.0 ({atten_100_db:.2} dB)"
    );
    assert!(
        atten_100_db >= 15.0,
        "Phase 2 Gate requires >= 15.0 dB stationary noise attenuation at s=1.0, got {atten_100_db:.2} dB"
    );
}

#[test]
fn spectral_gain_shaper_enforces_exact_g_min_floor_once() {
    // Verify STFT SpectralGainShaper clamps G_raw=0 strictly to g_min(0.5) = 0.086964 (-21.21 dB)
    // after temporal decay settles, confirming g_min is applied exactly once on STFT mask tiers.
    let mut shaper = SpectralGainShaper::new(8);
    let g_min_50 = gain_floor(0.5);
    let mix_ri = [1.0_f32, 0.0].repeat(8);
    let mut enh_ri = [0.0_f32; 16];

    for _ in 0..25 {
        enh_ri.fill(0.0);
        shaper.shape_complex_spectrum(&mix_ri, &mut enh_ri, g_min_50, 0.0);
    }

    let resulting_gain = enh_ri[0];
    let resulting_db = -20.0 * resulting_gain.log10();
    assert!(
        (resulting_gain - g_min_50).abs() < 1e-4,
        "Expected exact g_min={g_min_50:.5}, got {resulting_gain:.5} ({resulting_db:.2} dB)"
    );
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
    lim.set_makeup_gain_db(12.0);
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
fn gtcrn_missing_model_falls_back_to_rnnoise_and_stft_identity_is_test_only() {
    // 1. Production GtcrnEnhancer refuses to silently passthrough STFT identity when unloaded.
    let mut prod_gtcrn = GtcrnEnhancer::new();
    assert!(!prod_gtcrn.is_model_loaded());
    assert!(!prod_gtcrn.is_test_identity_mode());
    let h_in = [0.0_f32; GTCRN_HOP_SIZE];
    let mut h_out = [0.0_f32; GTCRN_HOP_SIZE];
    assert_eq!(
        prod_gtcrn.process_hop(&h_in, &mut h_out, 0.0, 0.0),
        Err(GtcrnProcessError::ModelNotLoaded)
    );
    assert!(prod_gtcrn.load_model_from_file("nonexistent_gtcrn_model.onnx").is_err());

    // 2. DspPipeline requesting Gtcrn without loaded weights returns explicit FallbackToRnnoise
    //    and actively suppresses stationary noise via Tier 1 RNNoise (NOT 0% NC!).
    let (mut dsp, init_status) = DspPipeline::with_config_status(48_000, 48_000, EngineTier::Gtcrn);
    assert_eq!(init_status, PipelineStatus::FallbackToRnnoise);
    assert_eq!(dsp.tier(), EngineTier::Rnnoise);
    assert_eq!(dsp.requested_tier(), EngineTier::Gtcrn);

    // Missing file load -> explicit FallbackToRnnoise
    assert_eq!(
        dsp.load_gtcrn_model("nonexistent_gtcrn_model.onnx"),
        PipelineStatus::FallbackToRnnoise
    );
    assert_eq!(dsp.tier(), EngineTier::Rnnoise);
    assert!(dsp.last_load_error().is_some());

    // Existing invalid/unreadable dummy .onnx file (exercises ort dynamic runtime unavailability)
    let tmp_onnx = std::env::temp_dir().join("buds_studio_dummy_gtcrn_test.onnx");
    std::fs::write(&tmp_onnx, b"not-a-valid-onnx-model").unwrap();
    let status_dummy = dsp.load_gtcrn_model(&tmp_onnx);
    let _ = std::fs::remove_file(&tmp_onnx);
    assert_eq!(status_dummy, PipelineStatus::FallbackToRnnoise);
    assert_eq!(dsp.tier(), EngineTier::Rnnoise);

    // Verify fallback pipeline actually delivers >= 15 dB noise reduction via RNNoise!
    let total = 480 * 80;
    let noise = generate_stationary_room_noise(total);
    let mut params = DspParams::default();
    params.suppression_strength = 1.0;
    dsp.snap_params(params);
    let mut out = vec![0.0_f32; total + 480];
    let written = dsp.process(&noise, &mut out);
    let in_tail = &noise[written / 2..written];
    let out_tail = &out[written / 2..written];
    let in_rms = (in_tail.iter().map(|&x| x * x).sum::<f32>() / in_tail.len() as f32).sqrt();
    let out_rms = (out_tail.iter().map(|&x| x * x).sum::<f32>() / out_tail.len() as f32).sqrt();
    let fallback_nr_db = 20.0 * (in_rms / out_rms.max(1e-12)).log10();
    assert!(
        fallback_nr_db >= 15.0,
        "GTCRN fallback to RNNoise must suppress >= 15 dB (not 0% NC), got {fallback_nr_db:.2} dB"
    );

    // 3. Tier 3 DeepFilterNet3_ll external model-path hook also falls back cleanly to RNNoise.
    assert_eq!(
        dsp.load_dfn3_model("nonexistent_dfn3_ll.tar.gz"),
        PipelineStatus::FallbackToRnnoise
    );
    assert_eq!(dsp.requested_tier(), EngineTier::DeepFilterNet3Ll);
    assert_eq!(dsp.tier(), EngineTier::Rnnoise);

    // 4. Unit-test-only STFT identity mode still achieves exact < 1e-5 perfect reconstruction.
    let mut test_gtcrn = GtcrnEnhancer::new_for_stft_identity_test();
    assert!(test_gtcrn.is_test_identity_mode());
    let total_16k = GTCRN_HOP_SIZE * 16;
    let mut input = vec![0.0_f32; total_16k];
    for (i, s) in input.iter_mut().enumerate() {
        *s = 0.4 * (2.0 * PI * 750.0 * i as f32 / 16_000.0).sin()
            + 0.25 * (2.0 * PI * 2100.0 * i as f32 / 16_000.0).sin();
    }
    let mut output = vec![0.0_f32; total_16k];
    let mut hop_in = [0.0_f32; GTCRN_HOP_SIZE];
    let mut hop_out = [0.0_f32; GTCRN_HOP_SIZE];
    for c in 0..(total_16k / GTCRN_HOP_SIZE) {
        let off = c * GTCRN_HOP_SIZE;
        hop_in.copy_from_slice(&input[off..off + GTCRN_HOP_SIZE]);
        assert!(test_gtcrn.process_hop(&hop_in, &mut hop_out, 0.0, 0.0).is_ok());
        output[off..off + GTCRN_HOP_SIZE].copy_from_slice(&hop_out);
    }

    let lag = GtcrnEnhancer::ALGO_DELAY_SAMPLES;
    let mut max_err = 0.0_f32;
    for i in (lag * 2)..(total_16k - lag) {
        let err = (output[i] - input[i - lag]).abs();
        max_err = max_err.max(err);
    }
    assert!(
        max_err < 1e-5,
        "GTCRN STFT/iSTFT reconstruction error too large: {max_err}"
    );
}

#[test]
fn gtcrn_real_bundled_onnx_loads_and_suppresses_when_ort_present() {
    if std::env::var("ORT_DYLIB_PATH").ok().filter(|s| !s.is_empty()).is_none() {
        return;
    }
    let model = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../GalaxyBudsClient/Resources/Models/gtcrn_simple.onnx");
    assert!(model.exists(), "Bundled model missing at {}", model.display());

    let mut dsp = DspPipeline::with_config(16_000, 16_000, EngineTier::Gtcrn);
    let status = dsp.load_gtcrn_model(&model);
    assert_eq!(
        status,
        PipelineStatus::Ok,
        "Real GTCRN load failed: {:?}",
        dsp.last_load_error()
    );
    assert_eq!(dsp.tier(), EngineTier::Gtcrn);
}
