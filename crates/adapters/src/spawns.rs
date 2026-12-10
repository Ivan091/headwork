//! A count of the child processes this process started through the adapters (`timed` runs and the process tools), so the
//! tick can report how many each pass cost.

use std::sync::atomic::{AtomicU64, Ordering};

static STARTED: AtomicU64 = AtomicU64::new(0);

/// Records that a child process is about to start.
pub fn note() {
    STARTED.fetch_add(1, Ordering::Relaxed);
}

/// The child processes started so far by this process.
#[must_use]
pub fn started() -> u64 {
    STARTED.load(Ordering::Relaxed)
}
