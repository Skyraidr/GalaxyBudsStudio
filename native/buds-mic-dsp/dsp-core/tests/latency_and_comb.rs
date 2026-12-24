//! Phase 2 Gate Tests:
//! - Exact sample latency measurement via cross-correlation (`D_total` match to 0 samples)
//! - RNNoise software latency strictly `< 22 ms`
//! - Zero comb-filtering verification at 50% wet/dry slider (`s = 0.5`)
//! - Monitor Residual Mode exact dry cancellation at `s = 0.0`

use core::f32::consts::PI;
use dsp_core::rnnoise::RnnoiseEnhancer;
use dsp_core::{DspParams, DspPipeline, EnhancerTier};

fn cross_correlate_lag(reference: &[f32], delayed: &[f32], max_lag: usize) -> (usize, f32) {
    let mut best_lag = 0usize;
    let mut best_corr = f32::NEG_INFINITY;
    let n = reference.len().min(delayed.len());
    for lag in 0..=max_lag.min(n.saturating_sub(1)) {
        let mut dot = 0.0_f64;
        let mut e_ref = 0.0_f64;
        let mut e_del = 0.0_f64;
        for i in 0..(n - lag) {
            let r = reference[i] as f64;
            let d = delayed[i + lag] as f64;
            dot += r * d;
            e_ref += r * r;
            e_del += d * d;
        }
        let denom = (e_ref * e_del).sqrt().max(1e-12);
        let norm_corr = (dot / denom) as f32;
        if norm_corr > best_corr {
            best_corr = norm_corr;
            best_lag = lag;
        }
    }
    (best_lag, best_corr)
}

#[test]
fn rnnoise_raw_algo_delay_matches_480_samples_exact() {
    // Feed a speech-band harmonic burst (300 Hz..2400 Hz) so RNNoise preserves it with high VAD
    // and measure exact integer cross-correlation lag between input and RNNoise output.
    let mut rnn = RnnoiseEnhancer::new();
    let total = 480 * 30;
    let mut input = vec![0.0_f32; total];
    for (i, s) in input.iter_mut().enumerate() {
        let t = i as f32 / 48_000.0;
        let env = if i > 480 * 4 && i < 480 * 24 {
            0.5 * (1.0 - (2.0 * PI * (i - 480 * 4) as f32 / (480 * 20) as f32).cos())
        } else {
            0.0
        };
        // Voiced speech-like glottal harmonics (150 Hz fundamental + formants)
        let sig = 0.30 * (2.0 * PI * 150.0 * t).sin()
            + 0.25 * (2.0 * PI * 450.0 * t).sin()
            + 0.20 * (2.0 * PI * 900.0 * t).sin()
            + 0.15 * (2.0 * PI * 1650.0 * t).sin()
            + 0.10 * (2.0 * PI * 2400.0 * t).sin();
        *s = 0.35 * env * sig;
    }

    let mut output = vec![0.0_f32; total];
    let mut frame_in = [0.0_f32; RnnoiseEnhancer::FRAME_SIZE];
    let mut frame_out = [0.0_f32; RnnoiseEnhancer::FRAME_SIZE];
    for chunk_idx in 0..(total / RnnoiseEnhancer::FRAME_SIZE) {
        let off = chunk_idx * RnnoiseEnhancer::FRAME_SIZE;
        frame_in.copy_from_slice(&input[off..off + RnnoiseEnhancer::FRAME_SIZE]);
        rnn.process_frame(&frame_in, &mut frame_out);
        output[off..off + RnnoiseEnhancer::FRAME_SIZE].copy_from_slice(&frame_out);
    }

    let (lag, corr) = cross_correlate_lag(&input, &output, 1200);
    assert_eq!(
        lag,
        RnnoiseEnhancer::ALGO_DELAY_SAMPLES,
        "RNNoise algorithmic lag mismatch: measured={lag} (corr={corr:.4}), expected={}",
        RnnoiseEnhancer::ALGO_DELAY_SAMPLES
    );
    assert!(corr > 0.80, "Expected strong correlation at exact lag, got {corr:.4}");
}

#[test]
fn rnnoise_pipeline_latency_is_strictly_under_22ms_across_bt_rates() {
    for &rate in &[48_000_u32, 32_000, 16_000, 8_000] {
        let dsp = DspPipeline::with_config(rate, 48_000, EnhancerTier::Rnnoise);
        let latency_ms = dsp.latency_ms();
        assert!(
            latency_ms < 22.0,
            "RNNoise software latency at {rate} Hz must be < 22 ms, got {latency_ms:.2} ms ({} samples)",
            dsp.latency_samples()
        );
    }
}

#[test]
fn impulse_delay_matches_reported_latency_exact_zero_sample_error() {
    // Check bypass mode (exact dry path) across all BT input rates and both tiers.
    let cases = [
        (48_000_u32, 48_000_u32, EnhancerTier::Rnnoise),
        (32_000, 48_000, EnhancerTier::Rnnoise),
        (16_000, 48_000, EnhancerTier::Rnnoise),
        (8_000, 48_000, EnhancerTier::Rnnoise),
        (16_000, 48_000, EnhancerTier::Gtcrn),
        (48_000, 48_000, EnhancerTier::Gtcrn),
        (16_000, 16_000, EnhancerTier::Gtcrn),
    ];

    for (in_rate, out_rate, tier) in cases {
        let mut dsp = DspPipeline::with_config(in_rate, out_rate, tier);
        let mut params = DspParams::default();
        params.hpf_enabled = false;
        params.bypass = true;
        dsp.snap_params(params);

        let expected_lag = dsp.latency_samples();
        // Place a clean impulse at an exact input sample that maps to an integer output sample.
        let impulse_in_idx = (in_rate as usize / 100) * 4; // 40 ms -> always exact integer at 8/16/32/48 kHz
        let impulse_out_idx = (impulse_in_idx * out_rate as usize) / in_rate as usize;
        let total_in = in_rate as usize / 4; // 250 ms
        let mut input = vec![0.0_f32; total_in];
        input[impulse_in_idx] = 0.8;

        let mut output = vec![0.0_f32; (total_in * out_rate as usize) / in_rate as usize + 1024];
        let written = dsp.process(&input, &mut output);
        let out_slice = &output[..written];

        let (peak_idx, peak_val) = out_slice
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .unwrap();
        let measured_lag = peak_idx.saturating_sub(impulse_out_idx);
        assert!(peak_val.abs() > 0.15, "Impulse peak too small ({peak_val}) for {in_rate}->{out_rate} ({tier:?})");
        assert_eq!(
            measured_lag, expected_lag,
            "Latency mismatch for {in_rate}->{out_rate} ({tier:?}): measured={measured_lag}, reported={expected_lag}"
        );
    }
}

#[test]
fn wet_dry_50_percent_mix_has_zero_comb_filtering_on_gtcrn_identity_and_rnnoise_speech() {
    // 1. GTCRN identity (unloaded ONNX = exact STFT/iSTFT passthrough) at 50% wet/dry mix:
    // Any delay mismatch of even 1-2 samples would create deep >15 dB comb-filter notches across 500..7000 Hz.
    let mut gtcrn_dsp = DspPipeline::with_config(16_000, 16_000, EnhancerTier::Gtcrn);
    let mut params = DspParams::default();
    params.hpf_enabled = false;
    params.suppression_strength = 0.5;
    gtcrn_dsp.snap_params(params);

    let fs = 16_000.0_f32;
    let total = 256 * 24;
    let test_freqs = [400.0_f32, 850.0, 1400.0, 2100.0, 3200.0, 4700.0, 6200.0];
    let mut input = vec![0.0_f32; total];
    for (i, s) in input.iter_mut().enumerate() {
        let t = i as f32 / fs;
        let mut acc = 0.0_f32;
        for &f in &test_freqs {
            acc += (2.0 * PI * f * t).sin();
        }
        *s = acc * (0.5 / test_freqs.len() as f32);
    }

    let mut output = vec![0.0_f32; total + 512];
    let written = gtcrn_dsp.process(&input, &mut output);
    let lag = gtcrn_dsp.latency_samples();

    // Measure DFT magnitude at every probe frequency in steady state (skip first 4 hops).
    let start = lag + 256 * 4;
    let eval_len = written - start - 256;
    for &f in &test_freqs {
        let mut in_re = 0.0_f64;
        let mut in_im = 0.0_f64;
        let mut out_re = 0.0_f64;
        let mut out_im = 0.0_f64;
        for n in 0..eval_len {
            let angle = 2.0 * core::f64::consts::PI * (f as f64) * (n as f64) / (fs as f64);
            let c = angle.cos();
            let s = angle.sin();
            let xi = input[start - lag + n] as f64;
            let xo = output[start + n] as f64;
            in_re += xi * c;
            in_im -= xi * s;
            out_re += xo * c;
            out_im -= xo * s;
        }
        let mag_in = (in_re * in_re + in_im * in_im).sqrt();
        let mag_out = (out_re * out_re + out_im * out_im).sqrt();
        let ratio_db = 20.0 * (mag_out / mag_in).log10();
        assert!(
            ratio_db.abs() < 0.25,
            "Comb-filter ripple detected at {f} Hz: gain error = {ratio_db:.3} dB"
        );
    }

    // 2. RNNoise 48 kHz wet/dry alignment check at s = 0.5 on voiced speech harmonics:
    // If misaligned, wet + dry would cancel harmonics and collapse cross-correlation.
    let mut rnn_dsp = DspPipeline::with_config(48_000, 48_000, EnhancerTier::Rnnoise);
    params.hpf_enabled = false;
    params.suppression_strength = 0.5;
    rnn_dsp.snap_params(params);

    let total_48k = 480 * 28;
    let mut speech = vec![0.0_f32; total_48k];
    for (i, s) in speech.iter_mut().enumerate() {
        let t = i as f32 / 48_000.0;
        // Hann-enveloped voiced speech burst so cross-correlation has a unique global peak (no periodic ambiguity).
        let env = if i > 480 * 4 && i < 480 * 22 {
            0.5 * (1.0 - (2.0 * PI * (i - 480 * 4) as f32 / (480 * 18) as f32).cos())
        } else {
            0.0
        };
        *s = env
            * (0.15 * (2.0 * PI * 180.0 * t).sin()
                + 0.12 * (2.0 * PI * 540.0 * t).sin()
                + 0.10 * (2.0 * PI * 1260.0 * t).sin()
                + 0.08 * (2.0 * PI * 2340.0 * t).sin());
    }
    let mut rnn_out = vec![0.0_f32; total_48k + 960];
    let rnn_written = rnn_dsp.process(&speech, &mut rnn_out);
    let rnn_lag = rnn_dsp.latency_samples();
    let (measured_lag, corr) = cross_correlate_lag(&speech[..rnn_written], &rnn_out[..rnn_written], 1000);
    assert_eq!(measured_lag, rnn_lag, "RNNoise 50% mix lag mismatch");
    assert!(corr > 0.85, "RNNoise 50% mix coherence degraded (comb filtering?): corr={corr:.4}");
}

#[test]
fn monitor_residual_mode_cancels_cleanly_at_zero_suppression() {
    let mut dsp = DspPipeline::with_config(48_000, 48_000, EnhancerTier::Rnnoise);
    let mut params = DspParams::default();
    params.hpf_enabled = false;
    params.suppression_strength = 0.0;
    params.monitor_residual = true;
    dsp.snap_params(params);

    let total = 480 * 10;
    let mut input = vec![0.0_f32; total];
    for (i, s) in input.iter_mut().enumerate() {
        *s = 0.3 * (2.0 * PI * 600.0 * i as f32 / 48_000.0).sin();
    }
    let mut residual = vec![0.0_f32; total + 480];
    let written = dsp.process(&input, &mut residual);
    let max_abs = residual[480..written]
        .iter()
        .fold(0.0_f32, |acc, &x| acc.max(x.abs()));
    assert!(
        max_abs < 1e-5,
        "At s=0.0, Monitor Residual should cancel to < -100 dBFS, got max_abs={max_abs}"
    );
}
