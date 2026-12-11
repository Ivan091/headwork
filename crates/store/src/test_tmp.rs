//! Temporary folders for unit tests, kept inside `target/tmp` so tests never write to the system temporary folder.

#![expect(
    clippy::unwrap_used,
    reason = "a failed fixture should fail the test loudly"
)]

use std::path::PathBuf;

/// The shared test temporary root, `target/tmp` of the workspace, created on first use.
pub(crate) fn root() -> PathBuf {
    let root = PathBuf::from(env!("HEADWORK_TEST_TMP").replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// A temporary folder under [`root`], removed when dropped.
pub(crate) fn tempdir() -> tempfile::TempDir {
    tempfile::Builder::new().tempdir_in(root()).unwrap()
}
