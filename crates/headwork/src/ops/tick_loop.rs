//! `headwork tick --loop`: the tick run over and over in one long-lived process.
//!
//! The loop holds `tick-loop.lock` for its life, so a second loop (the scheduler's watchdog, a by-hand `--loop`) leaves
//! at once. Each run takes `tick.lock` like a single `headwork tick`, so `tick-hung` and a by-hand run keep working.
//! Before each run the loop reads the config again and stops with [`RESTART_EXIT`] when the installed program is not the
//! build it started from or the store was migrated by a newer one; whoever started it starts the new build.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use headwork_core::Actor;
use headwork_core::config::Config;
use headwork_core::tick_loop::{Poll, RESTART_EXIT, Restart, Timetable, restart_reason};
use headwork_store::{Store, StoreError};

use crate::home::Home;
use crate::ops::build_watch::{build_changed, build_stamp, installed_beside};
use crate::ops::install::Stamp;
use crate::ops::tick_lock::{self, now_s};
use crate::ops::windowless::{LOG_LIMIT, LOG_NAME};

const LOCK_FILE: &str = "tick-loop.lock";

/// What the command line asks of the loop beyond running until stopped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoopOptions {
    /// Stop after this many runs (a test knob).
    pub runs: Option<u64>,
    /// Seconds between runs instead of `[tick] every_s` (a test knob; 0 runs back to back).
    pub every_s: Option<u64>,
}

/// The life lock, held until this value is dropped.
#[derive(Debug)]
pub struct LoopLock {
    file: File,
}

impl Drop for LoopLock {
    fn drop(&mut self) {
        drop(self.file.unlock());
    }
}

/// Takes the life lock under `root`; `None` when another loop holds it.
///
/// # Errors
///
/// Fails when the lock file cannot be opened or locked.
pub fn acquire(root: &Path) -> Result<Option<LoopLock>> {
    let path = root.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(LoopLock { file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("locking {}", path.display()))
        }
    }
}

/// Starts `tick.log` afresh when it is over the size limit; a missing log is left alone. The forwarder checks the size
/// only when it opens the file, which a loop that runs for days never does again.
///
/// # Errors
///
/// Fails when the log exists but cannot be emptied.
pub fn start_log_afresh(root: &Path) -> Result<bool> {
    let path = root.join(LOG_NAME);
    if !std::fs::metadata(&path).is_ok_and(|meta| meta.len() > LOG_LIMIT) {
        return Ok(false);
    }
    OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&path)
        .with_context(|| format!("emptying {}", path.display()))?;
    Ok(true)
}

struct Watch {
    installed: Option<PathBuf>,
    started: Option<Stamp>,
}

impl Watch {
    fn new() -> Self {
        let installed = std::env::current_exe()
            .ok()
            .and_then(|running| installed_beside(&running));
        let started = build_stamp(installed.as_deref());
        Self { installed, started }
    }

    fn restart(&self, home: &Home) -> Option<Restart> {
        let changed = build_changed(self.started, build_stamp(self.installed.as_deref()));
        let too_new = matches!(
            Store::schema_of(&home.store_path()),
            Err(StoreError::SchemaTooNew { .. })
        );
        restart_reason(changed, too_new)
    }
}

fn record(store: &mut Option<Store>, home: &Home, kind: &str, data: &serde_json::Value) {
    if store.is_none() {
        *store = home.open_store().ok();
    }
    let Some(open) = store.as_ref() else { return };
    if open
        .append_event(Actor::Tick, None, None, kind, data)
        .is_err()
    {
        *store = None;
    }
}

const HANG_LOOK_EVERY: Duration = Duration::from_secs(30);

/// Ends this process with [`RESTART_EXIT`] when its own run has held `tick.lock` past the hung threshold, so a hung stage
/// cannot stop the loop on any platform; whoever started the loop (the launcher, launchd) starts it again.
fn watch_own_hang(home: Home) {
    let spawned = std::thread::Builder::new()
        .name("tick-hang-watch".to_owned())
        .spawn(move || {
            loop {
                std::thread::sleep(HANG_LOOK_EVERY);
                let Some(stamp) = tick_lock::own_hang(home.root(), std::process::id(), now_s()) else {
                    continue;
                };
                let mut store = None;
                record(
                    &mut store,
                    &home,
                    "tick-loop-restart",
                    &serde_json::json!({ "reason": "tick-hung", "held_s": now_s().saturating_sub(stamp.started_s) }),
                );
                drop(writeln!(std::io::stderr(), "tick-hung: this run held tick.lock past the limit; ending the loop"));
                std::process::exit(i32::from(RESTART_EXIT));
            }
        });
    drop(spawned);
}

fn pause(seconds: u64) {
    std::thread::sleep(Duration::from_secs(seconds));
}

/// Runs the loop over `home` until it is stopped, `options.runs` runs are done, or a newer build is installed.
///
/// `once` is one run of the tick over an open store and the config just read; an error from it is logged and the store
/// is opened again before the next run. Returns [`RESTART_EXIT`] when the installed program changed or the store's
/// schema is newer than this build knows, and success when another loop already runs or the runs are done.
///
/// # Errors
///
/// Fails when the life lock or the first config read fails; later failures are logged and the loop goes on.
pub fn run<W: Write>(
    home: &Home,
    options: LoopOptions,
    mut once: impl FnMut(&mut Store, &Config, &mut W) -> Result<()>,
    out: &mut W,
) -> Result<ExitCode> {
    let Some(_life) = acquire(home.root())? else {
        writeln!(out, "a tick loop is running")?;
        return Ok(ExitCode::SUCCESS);
    };
    let first = home.load_config()?;
    let every_of = |config: &Config| {
        options
            .every_s
            .unwrap_or_else(|| u64::from(config.tick.every_s))
    };
    watch_own_hang(home.clone());
    let watch = Watch::new();
    let mut table = Timetable::start(now_s(), every_of(&first));
    let mut store: Option<Store> = home.open_store().ok();
    let mut done: u64 = 0;
    writeln!(out, "tick loop started, every {} s", every_of(&first))?;
    out.flush()?;
    loop {
        match table.poll(now_s()) {
            Poll::Sleep(seconds) => {
                pause(seconds);
                continue;
            }
            Poll::Wake { gap_s } => {
                writeln!(
                    out,
                    "tick-woke: the clock moved {gap_s} s since the last look"
                )?;
                record(
                    &mut store,
                    home,
                    "tick-woke",
                    &serde_json::json!({ "gap_s": gap_s }),
                );
            }
            Poll::Run => {}
        }
        if let Some(reason) = watch.restart(home) {
            writeln!(out, "tick-loop-restart: {}", reason.as_str())?;
            record(
                &mut store,
                home,
                "tick-loop-restart",
                &serde_json::json!({ "reason": reason.as_str(), "runs": done }),
            );
            out.flush()?;
            return Ok(ExitCode::from(RESTART_EXIT));
        }
        if let Err(error) = start_log_afresh(home.root()) {
            writeln!(out, "tick-loop: {error:#}")?;
        }
        match home.load_config() {
            Ok(config) => {
                table.set_every(every_of(&config));
                if store.is_none() {
                    store = home.open_store().ok();
                }
                match store.as_mut() {
                    Some(open) => {
                        if let Err(error) = once(open, &config, out) {
                            writeln!(out, "tick-loop: run failed: {error:#}")?;
                            store = None;
                        }
                    }
                    None => writeln!(
                        out,
                        "tick-loop: the store did not open; trying again next run"
                    )?,
                }
            }
            Err(error) => writeln!(out, "tick-loop: config not read, run skipped: {error:#}")?,
        }
        done += 1;
        record(
            &mut store,
            home,
            "tick-loop-run",
            &serde_json::json!({ "run": done, "every_s": table.every_s() }),
        );
        table.ran(now_s());
        out.flush()?;
        if options.runs.is_some_and(|limit| done >= limit) {
            return Ok(ExitCode::SUCCESS);
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    #[test]
    fn a_second_loop_cannot_take_the_life_lock() {
        let dir = tempfile::tempdir().unwrap();
        let first = acquire(dir.path()).unwrap();
        assert!(first.is_some(), "the first takes it");
        assert!(
            acquire(dir.path()).unwrap().is_none(),
            "the second finds it held"
        );
        drop(first);
        assert!(
            acquire(dir.path()).unwrap().is_some(),
            "free again once dropped"
        );
    }

    #[test]
    fn the_log_starts_afresh_only_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!start_log_afresh(dir.path()).unwrap(), "no log");
        let path = dir.path().join(LOG_NAME);
        std::fs::write(&path, b"small").unwrap();
        assert!(!start_log_afresh(dir.path()).unwrap(), "small");
        std::fs::write(&path, vec![b'x'; usize::try_from(LOG_LIMIT).unwrap() + 1]).unwrap();
        assert!(start_log_afresh(dir.path()).unwrap(), "over the limit");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0, "emptied");
    }
}
