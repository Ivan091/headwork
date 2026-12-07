//! The park's lock.
//!
//! `park.lock` under the home folder is held by the one live `headwork park` process, from before it begins or joins a
//! park until after its last step, so a second process, and the dashboard, can tell a park that runs from one whose
//! process died: the system frees the lock when a process dies.
//!
//! Between the start of a detached `headwork park` and the moment it takes the lock, the lock is free although the park
//! is not stalled. The starter writes `park.starting` before it starts the process ([`mark_starting`]), and [`running`]
//! counts a park whose marker is younger than [`PARK_START_GRACE`] as running.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

const LOCK_FILE: &str = "park.lock";

const STARTING_FILE: &str = "park.starting";

/// How long after a detached park was started its free lock still counts as a park starting, not a stalled one: the
/// process takes the lock first thing, waiting at most [`PARK_LOCK_WAIT`].
pub const PARK_START_GRACE: Duration = Duration::from_secs(30);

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

/// Records that a detached park is being started now, so [`running`] counts it until it holds the lock.
///
/// The marker's time is set explicitly: an empty rewrite of an existing file does not always move it on Windows.
///
/// # Errors
///
/// Fails when the marker cannot be written or its time set.
pub fn mark_starting(root: &Path) -> Result<()> {
    let path = root.join(STARTING_FILE);
    let file = File::create(&path).with_context(|| format!("writing {}", path.display()))?;
    file.set_modified(std::time::SystemTime::now())
        .with_context(|| format!("setting the time of {}", path.display()))
}

/// Takes back [`mark_starting`]: after the process did not start, and by the park once it holds the lock. A marker
/// already gone is no error.
///
/// # Errors
///
/// Fails when the marker exists and cannot be removed.
pub fn clear_starting(root: &Path) -> Result<()> {
    let path = root.join(STARTING_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("removing {}", path.display())),
    }
}

/// Whether a park runs or is starting: a live process holds the lock, or a park was started less than `grace` ago.
///
/// # Errors
///
/// Fails when the lock cannot be tried or the marker's time cannot be read.
pub fn running_within(root: &Path, grace: Duration) -> Result<bool> {
    if held(root)? {
        return Ok(true);
    }
    let path = root.join(STARTING_FILE);
    let modified = match std::fs::metadata(&path) {
        Ok(meta) => meta
            .modified()
            .with_context(|| format!("reading the time of {}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    Ok(match modified.elapsed() {
        Ok(age) => age < grace,
        Err(ahead) => ahead.duration() < grace,
    })
}

/// [`running_within`] with [`PARK_START_GRACE`].
///
/// # Errors
///
/// As [`running_within`].
pub fn running(root: &Path) -> Result<bool> {
    running_within(root, PARK_START_GRACE)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_held_lock_is_held_and_released_on_drop() {
        let dir = home();
        assert!(!held(dir.path()).unwrap(), "nobody holds a fresh lock");
        let lock = acquire(dir.path(), Duration::ZERO).unwrap().unwrap();
        assert!(held(dir.path()).unwrap(), "held while the value lives");
        assert!(
            acquire(dir.path(), Duration::from_millis(100))
                .unwrap()
                .is_none(),
            "a second taker waits out its wait and gets none"
        );
        drop(lock);
        assert!(!held(dir.path()).unwrap(), "released on drop");
    }

    #[test]
    fn trying_the_lock_does_not_keep_it() {
        let dir = home();
        assert!(!held(dir.path()).unwrap(), "free");
        assert!(
            acquire(dir.path(), Duration::ZERO).unwrap().is_some(),
            "held() left the lock free"
        );
    }

    #[test]
    fn acquire_waits_out_a_brief_holder() {
        let dir = home();
        let root = dir.path().to_path_buf();
        let lock = acquire(&root, Duration::ZERO).unwrap().unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(lock);
        });
        let taken = acquire(dir.path(), Duration::from_secs(5)).unwrap();
        holder.join().unwrap();
        assert!(taken.is_some(), "the lock is taken once the holder lets go");
    }

    #[test]
    fn a_fresh_start_marker_counts_as_running_until_its_grace_ends() {
        let dir = home();
        assert!(!running(dir.path()).unwrap(), "no lock, no marker");
        mark_starting(dir.path()).unwrap();
        assert!(running(dir.path()).unwrap(), "a park just started");
        assert!(
            !running_within(dir.path(), Duration::ZERO).unwrap(),
            "a marker older than the grace is a stalled park"
        );
        clear_starting(dir.path()).unwrap();
        assert!(!running(dir.path()).unwrap(), "cleared");
        clear_starting(dir.path()).unwrap();
    }

    #[test]
    fn marking_again_over_an_old_marker_counts_as_running() {
        let dir = home();
        mark_starting(dir.path()).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(600);
        File::options()
            .write(true)
            .open(dir.path().join(STARTING_FILE))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(!running(dir.path()).unwrap(), "an old marker is stalled");
        mark_starting(dir.path()).unwrap();
        assert!(
            running(dir.path()).unwrap(),
            "marked again: a park is starting"
        );
    }

    #[test]
    fn a_held_lock_is_running_without_a_marker() {
        let dir = home();
        let _lock = acquire(dir.path(), Duration::ZERO).unwrap().unwrap();
        assert!(
            running_within(dir.path(), Duration::ZERO).unwrap(),
            "the live holder counts"
        );
    }
}
