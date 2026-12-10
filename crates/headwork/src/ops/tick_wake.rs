//! The nudge file `<home>/tick.wake`.
//!
//! Touching it makes a running `headwork tick --loop` run its fast stages within one sleep slice instead of waiting for the
//! next fast pass. Hooks, the dashboard and `headwork tick --nudge` touch it.

use std::path::{Path, PathBuf};

/// The name of the nudge file in the home folder.
pub const WAKE_FILE: &str = "tick.wake";

fn path(root: &Path) -> PathBuf {
    root.join(WAKE_FILE)
}

/// Touches the nudge file under `root`. A failure is ignored: a missed nudge only costs the wait for the next fast pass.
pub fn nudge(root: &Path) {
    drop(std::fs::write(path(root), b""));
}

/// Takes the nudge: whether the file was there, and removes it.
#[must_use]
pub fn take(root: &Path) -> bool {
    std::fs::remove_file(path(root)).is_ok()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    #[test]
    fn a_nudge_is_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!take(dir.path()), "none yet");
        nudge(dir.path());
        nudge(dir.path());
        assert!(take(dir.path()), "taken");
        assert!(!take(dir.path()), "gone");
    }
}
