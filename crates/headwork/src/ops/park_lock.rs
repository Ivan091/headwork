//! The park's lock.
//!
//! `park.lock` under the home folder is held by the one live `headwork park` process, from before it begins or joins a
//! park until after its last step, so a second process, and the dashboard, can tell a park that runs from one whose
//! process died: the system frees the lock when a process dies.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

const LOCK_FILE: &str = "park.lock";

/// How long a park waits for the lock before it takes the park to be running: a reader (the dashboard checking it)
/// holds it for a moment.
pub const PARK_LOCK_WAIT: Duration = Duration::from_secs(3);

/// The lock, held until this value is dropped.
#[derive(Debug)]
pub struct ParkLock {
    file: File,
}

impl Drop for ParkLock {
    fn drop(&mut self) {
        drop(self.file.unlock());
    }
}

fn open(root: &Path) -> Result<(File, PathBuf)> {
    let path = root.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    Ok((file, path))
}

fn try_lock(file: &File, path: &Path) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("locking {}", path.display()))
        }
    }
}

/// Takes the lock under `root`, retrying for up to `wait`. `None` when another process holds it for the whole wait.
///
/// # Errors
///
/// Fails when the lock file cannot be opened or locked.
pub fn acquire(root: &Path, wait: Duration) -> Result<Option<ParkLock>> {
    let (file, path) = open(root)?;
    let start = Instant::now();
    loop {
        if try_lock(&file, &path)? {
            return Ok(Some(ParkLock { file }));
        }
        if start.elapsed() >= wait {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether a live process holds the lock under `root`. The lock is only tried, never kept.
///
/// # Errors
///
/// Fails when the lock file cannot be opened or tried.
pub fn held(root: &Path) -> Result<bool> {
    let (file, path) = open(root)?;
    if try_lock(&file, &path)? {
        drop(file.unlock());
        Ok(false)
    } else {
        Ok(true)
    }
}
