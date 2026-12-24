//! Tier 1 Neural Speech Enhancer: Pure-Rust RNNoise (`nnnoiseless`, BSD-3, 48 kHz, 10 ms hop).
//!
//! Strictly zero heap allocations inside `process_frame()`.

use nnnoiseless::DenoiseState;

/// 48 kHz RNNoise enhancer with pre-allocated scratch buffers.
pub struct RnnoiseEnhancer {
    state: Box<DenoiseState<'static>>,
    in_scaled: [f32; DenoiseState::FRAME_SIZE],
    out_scaled: [f32; DenoiseState::FRAME_SIZE],
    last_vad: f32,
}

impl Default for RnnoiseEnhancer {
    fn default() -> Self {
        Self::new()
    }
}

impl RnnoiseEnhancer {
    pub const SAMPLE_RATE: u32 = 48_000;
    pub const FRAME_SIZE: usize = DenoiseState::FRAME_SIZE; // 480 samples (10.0 ms)

    /// Exact algorithmic overlap-add delay of `nnnoiseless::DenoiseState::process_frame`
    /// verified by cross-correlation tests (`FRAME_SIZE = 480` samples = 10.0 ms).
    pub const ALGO_DELAY_SAMPLES: usize = DenoiseState::FRAME_SIZE;

    const SCALE_IN: f32 = 32768.0;
    const SCALE_OUT: f32 = 1.0 / 32768.0;

    pub fn new() -> Self {
        // Pre-warm nnnoiseless's lazy global/thread-local FFT plans and constant tables
        // off the real-time audio callback so the very first `process_frame()` allocates 0 bytes.
        Self::warm_up_thread_fft_plans();
        Self {
            state: DenoiseState::new(),
            in_scaled: [0.0; DenoiseState::FRAME_SIZE],
            out_scaled: [0.0; DenoiseState::FRAME_SIZE],
            last_vad: 0.0,
        }
    }

    /// Ensures `nnnoiseless` / `easyfft` lazy FFT plans and `common()` tables are initialized
    /// on the calling thread before entering a zero-allocation real-time audio loop.
    pub fn warm_up_thread_fft_plans() {
        let mut tmp = DenoiseState::new();
        let mut dummy_in = [0.0_f32; DenoiseState::FRAME_SIZE];
        let mut dummy_out = [0.0_f32; DenoiseState::FRAME_SIZE];
        // Non-zero excitation ensures `!silence` branch (RNN + pitch_filter + iFFT) executes.
        for (i, s) in dummy_in.iter_mut().enumerate() {
            *s = ((i as f32) * 0.1).sin() * 2000.0;
        }
        let _ = tmp.process_frame(&mut dummy_out, &dummy_in);
    }

    pub fn reset(&mut self) {
        // Re-initialize in place by zeroing a fresh state? To keep reset zero-alloc if needed,
        // flush with silence frames during non-RT reset or replace Box off-thread.
        // Here `reset()` is only called off the audio callback (during format hot-swap).
        self.state = DenoiseState::new();
        self.in_scaled.fill(0.0);
        self.out_scaled.fill(0.0);
        self.last_vad = 0.0;
    }

    /// Processes exactly `FRAME_SIZE` (480) normalized `[-1.0, 1.0]` samples in-place into `out`.
    /// Returns the RNNoise Voice Activity Detection probability in `[0.0, 1.0]`.
    pub fn process_frame(&mut self, input: &[f32; DenoiseState::FRAME_SIZE], output: &mut [f32; DenoiseState::FRAME_SIZE]) -> f32 {
        for i in 0..Self::FRAME_SIZE {
            self.in_scaled[i] = input[i] * Self::SCALE_IN;
        }
        let vad = self.state.process_frame(&mut self.out_scaled, &self.in_scaled);
        for i in 0..Self::FRAME_SIZE {
            output[i] = self.out_scaled[i] * Self::SCALE_OUT;
        }
        self.last_vad = vad;
        vad
    }

    #[inline]
    pub fn last_vad(&self) -> f32 {
        self.last_vad
    }
}
