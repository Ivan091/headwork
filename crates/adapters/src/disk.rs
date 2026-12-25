//! Disks: free space of a volume, for the tick's disk check.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Component, Path};

/// Free space of volumes.
pub trait Disks: fmt::Debug {
    /// Bytes free to the user on the volume holding `path`.
    ///
    /// # Errors
    ///
    /// Returns the OS error.
    fn free_bytes(&self, path: &Path) -> io::Result<u64>;
}

/// The machine's disks.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemDisks;

impl Disks for SystemDisks {
    fn free_bytes(&self, path: &Path) -> io::Result<u64> {
        fs4::available_space(path)
    }
}

/// Disks with all the room there is, for a sandbox home: no volume is asked and none is ever reported low.
#[derive(Debug, Clone, Copy)]
pub struct RoomyDisks;

impl Disks for RoomyDisks {
    fn free_bytes(&self, _path: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }
}

/// Disks in memory: a volume key maps to its free bytes.
#[derive(Debug, Default)]
pub struct FakeDisks {
    free: RefCell<BTreeMap<String, u64>>,
}

impl FakeDisks {
    /// Disks with no volume until one is set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the free bytes of the volume holding `path`.
    pub fn set(&self, path: &Path, free: u64) {
        self.free.borrow_mut().insert(volume_of(path), free);
    }
}

impl Disks for FakeDisks {
    fn free_bytes(&self, path: &Path) -> io::Result<u64> {
        self.free
            .borrow()
            .get(&volume_of(path))
            .copied()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such volume"))
    }
}

/// The volume a path lives on: its drive prefix on Windows, `/` elsewhere.
#[must_use]
pub fn volume_of(path: &Path) -> String {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str().to_string_lossy().to_uppercase(),
        Some(_) | None => "/".to_owned(),
    }
}
