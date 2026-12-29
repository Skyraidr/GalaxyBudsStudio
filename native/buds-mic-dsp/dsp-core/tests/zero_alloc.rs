//! Phase 2 Gate Test: Proves ZERO heap allocations inside `DspPipeline::process()`
//! across all Bluetooth sample rates (8, 16, 32, 48 kHz), parameter sweeps, residual monitor,
//! noise gate, 5-band mic EQ, and both Tier 1 (RNNoise) and Tier 2 (GTCRN STFT unit-test mode).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use dsp_core::{DspParams, DspPipeline, EngineTier};

struct CountingAllocator;

static COUNTING_ENABLED: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static REALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING_ENABLED.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING_ENABLED.load(Ordering::Relaxed) {
            REALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn assert_zero_alloc_in_process(mut dsp: DspPipeline, label: &str) {
    let in_rate = dsp.input_sample_rate();
    let out_rate = dsp.output_sample_rate();
    let mut params = DspParams::default();
    params.eq_enabled = true;
    params.eq_bands[1].gain_db = 3.0;
    params.vocal_compressor_enabled = true;
    params.gate.enabled = true;
    params.makeup_gain_db = 4.0;
    dsp.set_params(params);

    // Pre-allocate caller test buffers before enabling allocation counter.
    let block_in = 240usize;
    let mut input = vec![0.0_f32; block_in];
    let mut output = vec![0.0_f32; block_in * 8];
    for (i, s) in input.iter_mut().enumerate() {
        *s = 0.15 * ((2.0 * core::f32::consts::PI * 440.0 * i as f32) / in_rate as f32).sin();
    }

    ALLOC_COUNT.store(0, Ordering::SeqCst);
    REALLOC_COUNT.store(0, Ordering::SeqCst);
    COUNTING_ENABLED.store(true, Ordering::SeqCst);

    for step in 0..80 {
        params.suppression_strength = (step as f32) / 79.0;
        params.monitor_residual = step % 20 == 10;
        dsp.set_params(params);
        let _written = dsp.process(&input, &mut output);
        let _telemetry = dsp.telemetry();
    }

    COUNTING_ENABLED.store(false, Ordering::SeqCst);
    let allocs = ALLOC_COUNT.load(Ordering::SeqCst);
    let reallocs = REALLOC_COUNT.load(Ordering::SeqCst);
    assert_eq!(
        allocs, 0,
        "Expected 0 heap allocations in process() for {in_rate}->{out_rate} Hz ({label}), got {allocs}"
    );
    assert_eq!(
        reallocs, 0,
        "Expected 0 heap reallocations in process() for {in_rate}->{out_rate} Hz ({label}), got {reallocs}"
    );
}

#[test]
fn zero_heap_allocations_across_all_bt_rates_and_tiers() {
    for &rate in &[48_000_u32, 32_000, 16_000, 8_000] {
        assert_zero_alloc_in_process(
            DspPipeline::with_config(rate, 48_000, EngineTier::Rnnoise),
            "Rnnoise",
        );
    }
    for &rate in &[48_000_u32, 32_000, 16_000, 8_000] {
        assert_zero_alloc_in_process(
            DspPipeline::with_gtcrn_stft_identity_for_test(rate, 48_000),
            "GtcrnStftIdentityTest",
        );
    }
}
