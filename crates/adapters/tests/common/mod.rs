//! The temporary folder the integration tests share, inside the target folder so nothing lands in the system
//! temporary folder.

#![expect(
    clippy::unwrap_used,
    reason = "each test binary uses what it needs, and a failed fixture should fail the test loudly"
)]

use std::path::Path;

/// A temporary folder inside the target folder.
pub(crate) fn tempdir() -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(root).unwrap();
    tempfile::Builder::new().tempdir_in(root).unwrap()
}
