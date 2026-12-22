//! A lock file in the headwork home that one process at a time holds, such as `update.lock` and `release.lock`. The
//! system frees it when its holder ends, however it ends.

use std::fs::File;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::home::Home;

/// A held lock file; released when dropped.
#[derive(Debug)]
pub struct HomeLock {
    _file: File,
}

impl HomeLock {
    /// Takes the lock `name` in the home when it is free; `None` when another process holds it.
    ///
    /// # Errors
    ///
    /// Fails when the lock file cannot be opened or locked for another reason.
    pub fn try_take(home: &Home, name: &str) -> Result<Option<Self>> {
        std::fs::create_dir_all(home.root())
            .with_context(|| format!("creating {}", home.root().display()))?;
        let path = home.root().join(name);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("locking {}", path.display()))
            }
        }
    }

    /// Takes the lock, waiting up to `wait` for its holder; `None` when it stayed taken.
    ///
    /// # Errors
    ///
    /// Fails when the lock file cannot be opened or locked for another reason.
    pub fn take_waiting(home: &Home, name: &str, wait: Duration) -> Result<Option<Self>> {
        let started = Instant::now();
        loop {
            if let Some(lock) = Self::try_take(home, name)? {
                return Ok(Some(lock));
            }
            if started.elapsed() >= wait {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}
