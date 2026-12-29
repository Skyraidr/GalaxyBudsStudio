//! Phase 2 Gate Tests:
//! - Exact sample latency measurement via cross-correlation (`D_total` match to 0 samples)
//! - RNNoise software latency strictly `< 22 ms`
//! - Zero comb-filtering verification at 50% wet/dry slider (`s = 0.5`)
//! - Monitor Residual Mode exact dry cancellation at `s = 0.0`
//! - Reconfigure overlap-state reset across Bluetooth rate switches

use core::f32::consts::PI;
use dsp_core::rnnoise::RnnoiseEnhancer;
use dsp_core::{DspParams, DspPipeline, EngineTier, PipelineStatus};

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
        let dsp = DspPipeline::with_config(rate, 48_000, EngineTier::Rnnoise);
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
    let cases: Vec<(DspPipeline, &str)> = vec![
        (DspPipeline::with_config(48_000, 48_000, EngineTier::Rnnoise), "48k->48k Rnnoise"),
        (DspPipeline::with_config(32_000, 48_000, EngineTier::Rnnoise), "32k->48k Rnnoise"),
        (DspPipeline::with_config(16_000, 48_000, EngineTier::Rnnoise), "16k->48k Rnnoise"),
        (DspPipeline::with_config(8_000, 48_000, EngineTier::Rnnoise), "8k->48k Rnnoise"),
        (DspPipeline::with_gtcrn_stft_identity_for_test(16_000, 48_000), "16k->48k GtcrnTest"),
        (DspPipeline::with_gtcrn_stft_identity_for_test(48_000, 48_000), "48k->48k GtcrnTest"),
        (DspPipeline::with_gtcrn_stft_identity_for_test(16_000, 16_000), "16k->16k GtcrnTest"),
    ];

    for (mut dsp, label) in cases {
        let in_rate = dsp.input_sample_rate();
        let out_rate = dsp.output_sample_rate();
        let mut params = DspParams::default();
        params.hpf_enabled = false;
        params.bypass = true;
        dsp.snap_params(params);

        let expected_lag = dsp.latency_samples();
        let impulse_in_idx = (in_rate as usize / 100) * 4; // 40 ms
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
        assert!(peak_val.abs() > 0.15, "Impulse peak too small ({peak_val}) for {label}");
        assert_eq!(
            measured_lag, expected_lag,
            "Latency mismatch for {label}: measured={measured_lag}, reported={expected_lag}"
        );
    }
}

#[test]
fn wet_dry_50_percent_mix_has_zero_comb_filtering_on_gtcrn_identity_and_rnnoise_speech() {
    // 1. GTCRN unit-test STFT identity at 50% wet/dry mix:
    let mut gtcrn_dsp = DspPipeline::with_gtcrn_stft_identity_for_test(16_000, 16_000);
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
    let mut rnn_dsp = DspPipeline::with_config(48_000, 48_000, EngineTier::Rnnoise);
    params.hpf_enabled = false;
    params.suppression_strength = 0.5;
    rnn_dsp.snap_params(params);

    let total_48k = 480 * 28;
    let mut speech = vec![0.0_f32; total_48k];
    for (i, s) in speech.iter_mut().enumerate() {
        let t = i as f32 / 48_000.0;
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
    let (measured_lag, corr) =
        cross_correlate_lag(&speech[..rnn_written], &rnn_out[..rnn_written], 1000);
    assert_eq!(measured_lag, rnn_lag, "RNNoise 50% mix lag mismatch");
    assert!(
        corr > 0.85,
        "RNNoise 50% mix coherence degraded (comb filtering?): corr={corr:.4}"
    );
}

#[test]
fn monitor_residual_mode_cancels_cleanly_at_zero_suppression() {
    let mut dsp = DspPipeline::with_config(48_000, 48_000, EngineTier::Rnnoise);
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

#[test]
fn reconfigure_clears_overlap_state_cleanly_across_bt_rate_switches() {
    let mut dsp = DspPipeline::with_config(16_000, 48_000, EngineTier::Rnnoise);
    let mut params = DspParams::default();
    params.hpf_enabled = false;
    params.bypass = true;
    dsp.snap_params(params);

    // Push a hot DC/tone burst to dirty every internal FIR, delay, and enhancer buffer.
    let hot = vec![0.75_f32; 1600];
    let mut out = vec![0.0_f32; 8192];
    let _ = dsp.process(&hot, &mut out);

    // Reconfigure 16 kHz -> 32 kHz -> 48 kHz and verify silence input produces exact zero output
    // (proving no stale overlap state leaked across rate switches).
    assert_eq!(dsp.reconfigure(32_000, EngineTier::Rnnoise), PipelineStatus::Ok);
    assert_eq!(dsp.input_sample_rate(), 32_000);
    assert_eq!(dsp.reconfigure(48_000, EngineTier::Rnnoise), PipelineStatus::Ok);
    assert_eq!(dsp.input_sample_rate(), 48_000);
    assert_eq!(dsp.latency_samples(), 480);

    let silence = vec![0.0_f32; 480 * 4];
    out.fill(1.0);
    let written = dsp.process(&silence, &mut out);
    assert_eq!(written, silence.len());
    let max_residual = out[..written]
        .iter()
        .fold(0.0_f32, |acc, &x| acc.max(x.abs()));
    assert!(
        max_residual < 1e-6,
        "Stale overlap leaked after reconfigure: max_residual={max_residual}"
    );
}

#[test]
fn broadcast_vocal_compressor_and_deesser_add_zero_latency_and_shape_dynamics() {
    use dsp_core::dynamics::BroadcastVocalProcessor;

    // 1. Exact 0-sample delay check inside full pipeline
    let mut dsp = DspPipeline::with_config(48_000, 48_000, EngineTier::Rnnoise);
    let mut params = DspParams::default();
    params.hpf_enabled = false;
    params.bypass = true;
    params.vocal_compressor_enabled = true;
    dsp.snap_params(params);

    let expected_lag = dsp.latency_samples();
    let impulse_idx = 480 * 4;
    let mut input = vec![0.0_f32; 480 * 10];
    input[impulse_idx] = 0.6;
    let mut output = vec![0.0_f32; input.len() + 480];
    let written = dsp.process(&input, &mut output);
    let (peak_idx, _) = output[..written]
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
        .unwrap();
    assert_eq!(
        peak_idx - impulse_idx,
        expected_lag,
        "BroadcastVocalProcessor must add exact 0 samples of latency"
    );

    // 2. Soft-knee compressor lifts quiet vocals (+2.5 dB makeup) while taming hot peaks
    let mut proc = BroadcastVocalProcessor::new(48_000.0);
    proc.set_enabled(true);
    let measure_steady_rms = |p: &mut BroadcastVocalProcessor, freq_hz: f32, amp: f32| -> f32 {
        p.reset();
        let n = 48_000 / 2; // 500 ms
        let mut sq = 0.0_f64;
        let start = n / 2;
        for i in 0..n {
            let x = amp * (2.0 * PI * freq_hz * i as f32 / 48_000.0).sin();
            let y = p.process_sample(x);
            if i >= start {
                sq += (y as f64) * (y as f64);
            }
        }
        (sq / (n - start) as f64).sqrt() as f32
    };

    let quiet_in_amp = 0.02; // ~ -34 dBFS peak (well below -22 dBFS threshold)
    let quiet_out_rms = measure_steady_rms(&mut proc, 400.0, quiet_in_amp);
    let quiet_in_rms = quiet_in_amp / 2.0_f32.sqrt();
    let quiet_gain_db = 20.0 * (quiet_out_rms / quiet_in_rms).log10();
    assert!(
        quiet_gain_db > 1.8 && quiet_gain_db < 3.0,
        "Quiet vocal below threshold should receive ~+2.5 dB makeup gain, got {quiet_gain_db:.2} dB"
    );

    let loud_in_amp = 0.50; // ~ -6 dBFS peak (16 dB above threshold -> compressed)
    let loud_out_rms = measure_steady_rms(&mut proc, 400.0, loud_in_amp);
    let loud_in_rms = loud_in_amp / 2.0_f32.sqrt();
    let loud_gain_db = 20.0 * (loud_out_rms / loud_in_rms).log10();
    assert!(
        loud_gain_db < quiet_gain_db - 6.0,
        "Loud vocal peaks must be compressed significantly relative to quiet speech: loud={loud_gain_db:.2} dB vs quiet={quiet_gain_db:.2} dB"
    );

    // 3. Gentle split-band de-esser attenuates hot 7.5 kHz sibilance more than equal-level 400 Hz tone
    let warm_rms = measure_steady_rms(&mut proc, 400.0, 0.20);
    let sib_rms = measure_steady_rms(&mut proc, 7_500.0, 0.20);
    let deess_diff_db = 20.0 * (sib_rms / warm_rms).log10();
    assert!(
        deess_diff_db < -1.0,
        "Hot 7.5 kHz sibilance should be attenuated relative to 400 Hz fundamental, got {deess_diff_db:.2} dB"
    );
}
