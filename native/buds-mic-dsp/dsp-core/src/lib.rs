//! Shared real-time microphone DSP core for Galaxy Buds Studio.
//!
//! Phase 1 stub: defines structural contracts only. Phase 2 will implement the
//! zero-allocation, zero-lock signal chain specified in `PLAN.md`.

#![forbid(unsafe_code)]

/// Real-time parameter snapshot updated atomically from the control plane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DspParams {
    /// Suppression strength `s` in `[0.0, 1.0]`.
    pub suppression_strength: f32,
    /// When true, outputs `x[n - D_total] - y_final[n]` (Monitor Residual Mode).
    pub monitor_residual: bool,
}

impl Default for DspParams {
    fn default() -> Self {
        Self {
            suppression_strength: 0.5,
            monitor_residual: false,
        }
    }
}

/// 30 Hz telemetry snapshot polled by UI clients.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DspTelemetry {
    pub input_peak_dbfs: f32,
    pub output_peak_dbfs: f32,
    pub noise_reduction_db: f32,
    pub vad_probability: f32,
}

/// Phase 1 stub pipeline. No DSP processing is performed yet.
#[derive(Debug, Default)]
pub struct DspPipeline {
    params: DspParams,
    sample_rate_hz: u32,
}

impl DspPipeline {
    pub fn new(sample_rate_hz: u32) -> Self {
        Self {
            params: DspParams::default(),
            sample_rate_hz,
        }
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    pub fn set_params(&mut self, params: DspParams) {
        self.params = params;
    }

    pub fn params(&self) -> DspParams {
        self.params
    }

    /// Zero-allocation, zero-lock real-time audio callback stub.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        let len = input.len().min(output.len());
        output[..len].copy_from_slice(&input[..len]);
        len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_passthrough_preserves_samples() {
        let mut dsp = DspPipeline::new(48_000);
        let input = [0.25_f32, -0.5, 0.75, 0.0];
        let mut output = [0.0_f32; 4];
        let written = dsp.process(&input, &mut output);
        assert_eq!(written, 4);
        assert_eq!(output, input);
    }
}
