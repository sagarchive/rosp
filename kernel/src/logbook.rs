//! The last part of the system log, kept for the developer screen.

use alloc::vec::Vec;
use core::cell::UnsafeCell;

const SIZE: usize = 32 << 10;

struct Logbook(UnsafeCell<([u8; SIZE], usize)>);

// SAFETY: one core, and the kernel runs with interrupts masked.
unsafe impl Sync for Logbook {}

static LOGBOOK: Logbook = Logbook(UnsafeCell::new(([0; SIZE], 0)));

pub fn record(bytes: &[u8]) {
    // SAFETY: see `Sync`; nothing keeps a reference.
    let (data, written) = unsafe { &mut *LOGBOOK.0.get() };
    for byte in bytes {
        data[*written % SIZE] = *byte;
        *written += 1;
    }
}

/// The last `len` bytes, or fewer if the log is shorter.
pub fn tail(len: usize) -> Vec<u8> {
    // SAFETY: as above.
    let (data, written) = unsafe { &*LOGBOOK.0.get() };
    let from = written.saturating_sub(len.min(SIZE));
    (from..*written).map(|i| data[i % SIZE]).collect()
}
