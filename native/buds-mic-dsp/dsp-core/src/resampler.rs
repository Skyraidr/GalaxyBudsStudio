//! Linear-phase Kaiser-windowed polyphase windowed-sinc FIR resampler.
//!
//! Supports dynamic Bluetooth sample rates (8, 16, 32, 48 kHz) <-> enhancer rates (16, 48 kHz)
//! with:
//! - Exact integer group delay (`delay_out_samples = H / M`, `delay_in_samples = H / L`)
//!   between 1.5 ms and 3.0 ms (0 samples for 1:1 bypass)
//! - >85 dB stopband image rejection (Kaiser `beta = 9.0`)
//! - Strictly zero heap allocations and zero locks in `process()`.

use core::f64::consts::PI;

/// Exact-integer-delay linear-phase polyphase windowed-sinc FIR resampler.
#[derive(Debug, Clone)]
pub struct PolyphaseResampler {
    in_rate: u32,
    out_rate: u32,
    up: usize,
    down: usize,
    taps_per_phase: usize,
    delay_out_samples: usize,
    delay_in_samples: usize,
    /// Flattened `[up][taps_per_phase]` polyphase filter bank.
    polyphase_taps: Vec<f32>,
    /// Pre-allocated circular input history of length `taps_per_phase`.
    history: Vec<f32>,
    history_pos: usize,
    phase: usize,
}

impl PolyphaseResampler {
    /// Creates a new resampler. All filter design and buffer allocation happens here,
    /// never inside `process()`.
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        assert!(in_rate > 0 && out_rate > 0, "Sample rates must be positive");
        let g = gcd(in_rate, out_rate);
        let up = (out_rate / g) as usize;
        let down = (in_rate / g) as usize;

        if up == 1 && down == 1 {
            return Self {
                in_rate,
                out_rate,
                up: 1,
                down: 1,
                taps_per_phase: 1,
                delay_out_samples: 0,
                delay_in_samples: 0,
                polyphase_taps: vec![1.0],
                history: vec![0.0],
                history_pos: 0,
                phase: 0,
            };
        }

        // Choose prototype half-length H as an exact multiple of `up * down`
        // so both `delay_out_samples = H / down` and `delay_in_samples = H / up` are exact integers.
        // Base factor 24 gives 1.5 ms delay for 16<->48, 32<->48, 32<->16 and 3.0 ms for 8<->48, 8<->16,
        // with >85 dB stopband image rejection under Kaiser beta = 9.0.
        let base_half_cycles: usize = 24;
        let half_proto = base_half_cycles * up * down;
        let proto_len = 2 * half_proto + 1;

        let max_factor = up.max(down) as f64;
        // Cutoff slightly below Nyquist of the lower rate for steep stopband attenuation.
        let fc_norm = 0.45 / max_factor;
        let beta = 9.0_f64;
        let i0_beta = bessel_i0(beta);

        let mut proto = vec![0.0_f64; proto_len];
        let h_f = half_proto as f64;
        for (idx, tap) in proto.iter_mut().enumerate() {
            let n = idx as f64 - h_f;
            let sinc = if n.abs() < 1e-12 {
                2.0 * fc_norm
            } else {
                (2.0 * PI * fc_norm * n).sin() / (PI * n)
            };
            let ratio = n / h_f;
            let arg = (1.0 - ratio * ratio).max(0.0).sqrt();
            let win = bessel_i0(beta * arg) / i0_beta;
            *tap = sinc * win * (up as f64);
        }

        let taps_per_phase = (proto_len + up - 1) / up;
        let mut polyphase_taps = vec![0.0_f32; up * taps_per_phase];

        for p in 0..up {
            let mut sum = 0.0_f64;
            for t in 0..taps_per_phase {
                let proto_idx = t * up + p;
                if proto_idx < proto_len {
                    sum += proto[proto_idx];
                }
            }
            let norm = if sum.abs() > 1e-12 { 1.0 / sum } else { 1.0 };
            for t in 0..taps_per_phase {
                let proto_idx = t * up + p;
                let val = if proto_idx < proto_len {
                    (proto[proto_idx] * norm) as f32
                } else {
                    0.0
                };
                polyphase_taps[p * taps_per_phase + t] = val;
            }
        }

        Self {
            in_rate,
            out_rate,
            up,
            down,
            taps_per_phase,
            delay_out_samples: half_proto / down,
            delay_in_samples: half_proto / up,
            polyphase_taps,
            history: vec![0.0_f32; taps_per_phase],
            history_pos: 0,
            phase: 0,
        }
    }

    #[inline]
    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    #[inline]
    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    #[inline]
    pub fn is_bypass(&self) -> bool {
        self.up == 1 && self.down == 1
    }

    /// Exact integer group delay in output samples.
    #[inline]
    pub fn delay_out_samples(&self) -> usize {
        self.delay_out_samples
    }

    /// Exact integer group delay in input samples.
    #[inline]
    pub fn delay_in_samples(&self) -> usize {
        self.delay_in_samples
    }

    /// Upper bound on output samples produced for `input_len` input samples.
    #[inline]
    pub fn max_output_len(&self, input_len: usize) -> usize {
        if self.is_bypass() {
            input_len
        } else {
            (input_len * self.up + self.down - 1) / self.down + 1
        }
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.history_pos = 0;
        self.phase = 0;
    }

    /// Resamples `input` into `output` without any heap allocation.
    /// Returns the number of output samples written.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        if self.is_bypass() {
            let n = input.len().min(output.len());
            output[..n].copy_from_slice(&input[..n]);
            return n;
        }

        let tpp = self.taps_per_phase;
        let mut out_idx = 0;

        for &x in input {
            // Advance circular buffer cursor and write newest sample at history_pos.
            self.history_pos = if self.history_pos == 0 {
                tpp - 1
            } else {
                self.history_pos - 1
            };
            self.history[self.history_pos] = x;

            while self.phase < self.up {
                if out_idx >= output.len() {
                    return out_idx;
                }
                let coeffs = &self.polyphase_taps[self.phase * tpp..(self.phase + 1) * tpp];
                // Split dot product across the circular buffer wrap boundary to avoid modulo in inner loop.
                let first_len = tpp - self.history_pos;
                let mut acc = 0.0_f32;
                let hist_tail = &self.history[self.history_pos..];
                for i in 0..first_len {
                    acc += coeffs[i] * hist_tail[i];
                }
                let hist_head = &self.history[..self.history_pos];
                for i in 0..self.history_pos {
                    acc += coeffs[first_len + i] * hist_head[i];
                }

                output[out_idx] = acc;
                out_idx += 1;
                self.phase += self.down;
            }
            self.phase -= self.up;
        }

        out_idx
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Zeroth-order modified Bessel function of the first kind `I_0(x)` for Kaiser window design.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0_f64;
    let mut term = 1.0_f64;
    let half_x_sq = (x * 0.5) * (x * 0.5);
    for k in 1..=40 {
        term *= half_x_sq / ((k * k) as f64);
        sum += term;
        if term < sum * 1e-15 {
            break;
        }
    }
    sum
}
