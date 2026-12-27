//! The steps of a claimed close: which one runs, kept in `<home>/closing/<id>.step` beside the claim so that another
//! finisher can name it, and how long each took, logged once as `close-slow` when the close took long.
//!
//! The step file is separate from the lock because Windows does not let one process read a file another holds an
//! exclusive lock on. Nothing here changes how a close ends: every failure to write, read, remove or log is dropped.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use headwork_core::Actor;
use headwork_store::{Store, TaskId};
use serde::{Deserialize, Serialize};

use super::close::{close_lock_folder, close_lock_path};

/// The event a claimed close that took long is logged in, with every step's milliseconds and the total.
pub(super) const EVENT_CLOSE_SLOW: &str = "close-slow";

/// What a finisher is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    WaitingForLauncher,
    AskingToLeave,
    ClosingPane,
    EndingProcesses,
    WaitingForProcesses,
    EndingJobs,
    EndingLeftovers,
    RemovingHelpers,
    RemovingWorktree,
    RecordingEnd,
}

impl Step {
    const fn label(self) -> &'static str {
        match self {
            Self::WaitingForLauncher => "waiting for the launcher to end",
            Self::AskingToLeave => "asking the session to leave",
            Self::ClosingPane => "closing the pane",
            Self::EndingProcesses => "ending the processes",
            Self::WaitingForProcesses => "waiting for the processes to end",
            Self::EndingJobs => "ending jobs",
            Self::EndingLeftovers => "ending left-over processes",
            Self::RemovingHelpers => "removing helper worktrees",
            Self::RemovingWorktree => "removing the worktree",
            Self::RecordingEnd => "recording the end",
        }
    }
}

/// What a step file holds.
#[derive(Debug, Serialize, Deserialize)]
struct Marker {
    step: String,
    since_ms: u64,
}

/// The step another finisher is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Running {
    /// The step in plain words.
    pub(super) step: String,
    /// How many seconds it has run.
    pub(super) for_s: u64,
}

/// The step file of a task's close.
pub(super) fn step_path(home: &Path, id: TaskId) -> PathBuf {
    close_lock_folder(home).join(format!("{id}.step"))
}

/// The task a step file belongs to; `None` for any other file name.
pub(super) fn step_task(path: &Path) -> Option<i64> {
    path.file_name()?
        .to_str()?
        .strip_suffix(".step")?
        .parse()
        .ok()
}

/// The step of the finisher that holds the claim of `id`; `None` when the step file is missing, cannot be read or
/// parsed, or is older than the claim, as one a dead finisher left is.
pub(super) fn running_step(home: &Path, id: TaskId) -> Option<Running> {
    let text = std::fs::read_to_string(step_path(home, id)).ok()?;
    let marker: Marker = serde_json::from_str(&text).ok()?;
    let claimed = std::fs::metadata(close_lock_path(home, id))
        .and_then(|lock| lock.modified())
        .ok()?;
    (marker.since_ms >= unix_ms(claimed)).then(|| Running {
        step: marker.step,
        for_s: unix_ms(SystemTime::now()).saturating_sub(marker.since_ms) / 1000,
    })
}

fn unix_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, millis)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// A held close claim with the steps run under it. Dropping it removes the step file, then releases the claim.
#[derive(Debug)]
pub(super) struct CloseSteps {
    file: PathBuf,
    done: Vec<(Step, Duration)>,
    running: Option<(Step, Instant)>,
    claim: File,
}

impl CloseSteps {
    /// The steps of the close whose claim is `claim`, after waiting `waited` for the launcher, if it did. The claim's
    /// modification time is set to now, which tells its step files from older ones.
    pub(super) fn new(claim: File, home: &Path, id: TaskId, waited: Option<Duration>) -> Self {
        let steps = Self {
            file: step_path(home, id),
            done: waited
                .map(|waited| (Step::WaitingForLauncher, waited))
                .into_iter()
                .collect(),
            running: None,
            claim,
        };
        drop(steps.claim.set_modified(SystemTime::now()));
        steps
    }

    /// Ends the running step and starts `step`.
    pub(super) fn enter(&mut self, step: Step) {
        self.end_running();
        self.running = Some((step, Instant::now()));
        let marker = Marker {
            step: step.label().to_owned(),
            since_ms: unix_ms(SystemTime::now()),
        };
        if let Ok(text) = serde_json::to_string(&marker) {
            drop(std::fs::write(&self.file, text));
        }
    }

    fn end_running(&mut self) {
        if let Some((step, since)) = self.running.take() {
            self.done.push((step, since.elapsed()));
        }
    }

    /// Ends the close: logs `close-slow` when all the steps together took longer than `slow`, then releases the claim.
    pub(super) fn finish(mut self, store: &Store, actor: Actor, id: TaskId, slow: Duration) {
        self.end_running();
        let total: Duration = self.done.iter().map(|(_, took)| *took).sum();
        if total <= slow {
            return;
        }
        let steps: Vec<_> = self
            .done
            .iter()
            .map(|(step, took)| serde_json::json!({ "step": step.label(), "ms": millis(*took) }))
            .collect();
        drop(store.append_event(
            actor,
            Some(id),
            None,
            EVENT_CLOSE_SLOW,
            &serde_json::json!({ "steps": steps, "total_ms": millis(total) }),
        ));
    }
}

impl Drop for CloseSteps {
    fn drop(&mut self) {
        drop(std::fs::remove_file(&self.file));
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn a_new_claim_outdates_the_step_file_a_dead_finisher_left() {
        let home = crate::test_tmp::tempdir();
        let id = TaskId(1);
        std::fs::create_dir_all(close_lock_folder(home.path())).unwrap();
        let lock = File::create(close_lock_path(home.path(), id)).unwrap();
        lock.set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        let left = Marker {
            step: Step::RemovingWorktree.label().to_owned(),
            since_ms: unix_ms(SystemTime::now() - Duration::from_secs(3600)),
        };
        std::fs::write(
            step_path(home.path(), id),
            serde_json::to_string(&left).unwrap(),
        )
        .unwrap();
        assert!(
            running_step(home.path(), id).is_some(),
            "newer than the lock"
        );
        let _steps = CloseSteps::new(lock, home.path(), id, None);
        assert_eq!(running_step(home.path(), id), None);
    }
}
