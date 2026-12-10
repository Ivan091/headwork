//! Telling whether the installed program is still the build a long-lived process started from: the dashboard and the
//! tick loop both hand over to a newer build.

use std::path::{Path, PathBuf};

use crate::ops::install::Stamp;

/// The installed program beside the one running: a hot-reload install moves the running copy aside and puts the new
/// build under the usual name in the same folder.
#[must_use]
pub fn installed_beside(running: &Path) -> Option<PathBuf> {
    running
        .parent()
        .map(|dir| dir.join(crate::ops::install::program_name()))
}

/// Whether the installed build differs from the one the process started with; an unreadable file counts as unchanged.
#[must_use]
pub fn build_changed(started: Option<Stamp>, now: Option<Stamp>) -> bool {
    matches!((started, now), (Some(started), Some(now)) if started != now)
}

/// The stamp of the installed program, when it can be read.
#[must_use]
pub fn build_stamp(installed: Option<&Path>) -> Option<Stamp> {
    installed.and_then(|path| Stamp::of(path).ok())
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    #[test]
    fn only_a_readable_different_build_counts_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("one");
        std::fs::write(&one, b"a").unwrap();
        let two = dir.path().join("two");
        std::fs::write(&two, b"longer").unwrap();
        let first = Stamp::of(&one).ok();
        let second = Stamp::of(&two).ok();
        assert!(build_changed(first, second), "another file");
        assert!(!build_changed(first, first), "the same file");
        assert!(!build_changed(first, None), "unreadable now");
        assert!(!build_changed(None, second), "unknown at start");
    }

    #[test]
    fn the_installed_program_sits_beside_the_running_one() {
        let installed = installed_beside(Path::new("bin/headwork.old-5.exe")).unwrap();
        assert_eq!(
            installed,
            Path::new("bin").join(crate::ops::install::program_name())
        );
    }
}
