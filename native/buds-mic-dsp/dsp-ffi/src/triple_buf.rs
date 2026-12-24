//! Lock-free, wait-free (on the real-time audio thread) triple buffers for UI <-> Audio handoff.
//!
//! Design invariant:
//! - Three disjoint slots `{0, 1, 2}`: one owned by the producer, one owned by the consumer,
//!   and one published in `shared` (`bits 0..2` = slot index, `bit 2` = dirty flag).
//! - The real-time audio thread NEVER acquires any lock, NEVER spins, and NEVER allocates:
//!   it performs a single `AtomicU8::load(Acquire)` / `AtomicU8::swap(AcqRel)`.
//! - On the non-RT UI side, a UI-only `Mutex<u8>` serializes hypothetical concurrent UI callers
//!   without ever blocking or being touched by the audio thread.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

const IDX_MASK: u8 = 0b011;
const DIRTY_BIT: u8 = 0b100;

/// UI -> Real-Time Audio triple buffer (e.g. `DspParams`).
///
/// - UI thread calls `write_ui(&self, value)` (never blocks audio thread).
/// - Audio thread calls `try_read_rt(&self)` (strictly wait-free, zero locks, zero allocations).
pub struct UiToRtTripleBuffer<T: Copy> {
    slots: [UnsafeCell<T>; 3],
    shared: AtomicU8,
    ui_write_idx: Mutex<u8>,
    rt_read_idx: UnsafeCell<u8>,
}

// SAFETY: `slots` entries are strictly disjoint across writer (`ui_write_idx`), `shared`, and
// reader (`rt_read_idx`), with `AcqRel` atomic handoff establishing happens-before.
unsafe impl<T: Copy + Send> Sync for UiToRtTripleBuffer<T> {}
unsafe impl<T: Copy + Send> Send for UiToRtTripleBuffer<T> {}

impl<T: Copy> UiToRtTripleBuffer<T> {
    pub fn new(initial: T) -> Self {
        Self {
            slots: [
                UnsafeCell::new(initial),
                UnsafeCell::new(initial),
                UnsafeCell::new(initial),
            ],
            shared: AtomicU8::new(1),
            ui_write_idx: Mutex::new(0),
            rt_read_idx: UnsafeCell::new(2),
        }
    }

    /// Publishes a new snapshot from the UI/control thread without blocking the audio thread.
    pub fn write_ui(&self, value: T) {
        let mut guard = self
            .ui_write_idx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let w = *guard;
        // SAFETY: Slot `w` is exclusively owned by the UI writer until swapped into `shared`.
        unsafe {
            *self.slots[w as usize].get() = value;
        }
        let prev = self.shared.swap(w | DIRTY_BIT, Ordering::AcqRel);
        *guard = prev & IDX_MASK;
    }

    /// Wait-free read called exclusively by the real-time audio thread (or off-stream owner).
    /// Returns `Some(value)` only when a newer snapshot was published since the last read.
    ///
    /// # Safety
    /// Must only be invoked by the single audio/consumer thread (never concurrently with itself).
    #[inline]
    pub unsafe fn try_read_rt(&self) -> Option<T> {
        if (self.shared.load(Ordering::Acquire) & DIRTY_BIT) == 0 {
            return None;
        }
        // SAFETY: Single consumer owns `rt_read_idx`.
        let r_ptr = self.rt_read_idx.get();
        let old_r = unsafe { *r_ptr };
        let prev = self.shared.swap(old_r, Ordering::AcqRel);
        let new_r = prev & IDX_MASK;
        unsafe {
            *r_ptr = new_r;
            Some(*self.slots[new_r as usize].get())
        }
    }
}

/// Real-Time Audio -> UI triple buffer (e.g. `DspTelemetry`).
///
/// - Audio thread calls `write_rt(&self, value)` (strictly wait-free, zero locks, zero allocations).
/// - UI thread calls `read_ui(&self)` (never blocks audio thread).
pub struct RtToUiTripleBuffer<T: Copy> {
    slots: [UnsafeCell<T>; 3],
    shared: AtomicU8,
    rt_write_idx: UnsafeCell<u8>,
    ui_read_idx: Mutex<u8>,
}

// SAFETY: `slots` entries are strictly disjoint across writer (`rt_write_idx`), `shared`, and
// reader (`ui_read_idx`), with `AcqRel` atomic handoff establishing happens-before.
unsafe impl<T: Copy + Send> Sync for RtToUiTripleBuffer<T> {}
unsafe impl<T: Copy + Send> Send for RtToUiTripleBuffer<T> {}

impl<T: Copy> RtToUiTripleBuffer<T> {
    pub fn new(initial: T) -> Self {
        Self {
            slots: [
                UnsafeCell::new(initial),
                UnsafeCell::new(initial),
                UnsafeCell::new(initial),
            ],
            shared: AtomicU8::new(1 | DIRTY_BIT),
            rt_write_idx: UnsafeCell::new(0),
            ui_read_idx: Mutex::new(2),
        }
    }

    /// Wait-free publish called exclusively by the real-time audio thread (or off-stream owner).
    ///
    /// # Safety
    /// Must only be invoked by the single audio/producer thread (never concurrently with itself).
    #[inline]
    pub unsafe fn write_rt(&self, value: T) {
        // SAFETY: Single producer owns `rt_write_idx` and its slot until swapped into `shared`.
        let w_ptr = self.rt_write_idx.get();
        let w = unsafe { *w_ptr };
        unsafe {
            *self.slots[w as usize].get() = value;
        }
        let prev = self.shared.swap(w | DIRTY_BIT, Ordering::AcqRel);
        unsafe {
            *w_ptr = prev & IDX_MASK;
        }
    }

    /// Reads the most recently published snapshot from the UI/control thread without blocking RT.
    pub fn read_ui(&self) -> T {
        let mut guard = self
            .ui_read_idx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut r = *guard;
        if (self.shared.load(Ordering::Acquire) & DIRTY_BIT) != 0 {
            let prev = self.shared.swap(r, Ordering::AcqRel);
            r = prev & IDX_MASK;
            *guard = r;
        }
        // SAFETY: Slot `r` is exclusively owned by the UI reader while `guard` is held.
        unsafe { *self.slots[r as usize].get() }
    }
}
