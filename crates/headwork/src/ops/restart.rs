//! `restart`: park everything, stop headwork's own tick and dashboard processes, name what still holds a task folder,
//! start the tick again and resume what was parked.
//!
//! The park is [`super::park`]'s and the resume [`super::resume`]'s, so every session comes back
//! from its recap. A park that is not safe stops the restart before anything is ended; the machine stays parked and
//! `headwork resume` undoes it. After the first process is ended every step runs whatever the one before came to, so
//! the tick is started and the resume attempted even when a kill failed; what failed is in
//! [`RestartReport::problems`]. What holds a task folder (the cause of os error 32 on a worktree removal) is named and
//! never killed. The dashboard is ended but not started again: it runs in the foreground of a terminal. The tick is one
//! long-lived `tick --loop` under the launcher `headworkw`: the scheduled run is ended first (`schtasks /End`), then any
//! launcher and loop of this home that is left, the launcher before the loop it supervises, and `schtasks /Run` starts
//! the loop again, which takes its life lock once the old one is gone.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_adapters::proc;
use headwork_core::TaskState;
use headwork_core::restart::{Daemon, Holder, Seen, daemons, holders};
use headwork_store::Store;
use serde::Serialize;

use super::Env;
use super::park::{ParkOptions, ParkReport, park};
use super::resume::{ResumeOptions, ResumeReport, SURFACE_VARS, resume};
use super::schedule::{self, Scheduler};

/// How a restart runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartOptions {
    /// How long the park waits for recaps and checkpoints.
    pub deadline: Duration,
    /// How long the resume waits for the terminal host to answer.
    pub wait_for_host: Duration,
    /// How long an ended process may take to be gone.
    pub settle: Duration,
    /// How often that is checked.
    pub poll: Duration,
}

impl RestartOptions {
    /// The options a restart started from the command line runs with.
    #[must_use]
    pub const fn new(deadline: Duration, wait_for_host: Duration) -> Self {
        Self {
            deadline,
            wait_for_host,
            settle: Duration::from_secs(10),
            poll: Duration::from_millis(250),
        }
    }
}

/// The machine's processes, or a fake of them in tests.
pub trait Processes {
    /// Every running process.
    fn seen(&self) -> Vec<Seen>;

    /// Ends a process and its descendants; `false` when it was not running.
    ///
    /// # Errors
    ///
    /// Fails with the reason the process could not be ended.
    fn kill(&self, pid: u32) -> Result<bool, String>;

    /// Whether a process runs; an error when that cannot be told.
    ///
    /// # Errors
    ///
    /// Fails with the reason it cannot be told.
    fn alive(&self, pid: u32) -> Result<bool, String>;
}

/// The system's processes.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProcesses;

impl Processes for SystemProcesses {
    fn seen(&self) -> Vec<Seen> {
        proc::seen_snapshot()
    }

    fn kill(&self, pid: u32) -> Result<bool, String> {
        proc::kill_tree(pid).map_err(|error| error.to_string())
    }

    fn alive(&self, pid: u32) -> Result<bool, String> {
        proc::is_alive(pid).map_err(|error| error.to_string())
    }
}

/// One tick or dashboard process the restart tried to end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stopped {
    /// Its id and kind.
    #[serde(flatten)]
    pub daemon: Daemon,
    /// Why ending it failed, when it did.
    pub error: Option<String>,
    /// It was gone within [`RestartOptions::settle`].
    pub gone: bool,
}

/// What a restart did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestartReport {
    /// The park.
    pub park: ParkReport,
    /// A running scheduled tick was ended.
    pub scheduler_run_ended: bool,
    /// The tick and dashboard processes it tried to end.
    pub stopped: Vec<Stopped>,
    /// What holds the folder of a parked task, left running.
    pub holders: Vec<Holder>,
    /// The scheduled tick was started again.
    pub tick_started: bool,
    /// The resume; absent when the park was not safe and the restart stopped, or the resume failed.
    pub resume: Option<ResumeReport>,
    /// What went wrong after the park, each in a sentence; empty when all went well.
    pub problems: Vec<String>,
}

impl RestartReport {
    /// Everything worked: a safe park, nothing left running, no task failed to come back.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.park.safe_to_restart
            && self.problems.is_empty()
            && self.resume.as_ref().is_some_and(|resumed| {
                resumed
                    .tasks
                    .iter()
                    .all(|task| !matches!(task.outcome, super::resume::TaskOutcome::Failed { .. }))
            })
    }
}

/// The dependencies a restart acts through.
#[derive(Clone, Copy)]
pub struct Tools<'a> {
    /// The git host the resume asks about pull requests.
    pub git: &'a dyn GitHost,
    /// The scheduler that runs the tick.
    pub scheduler: &'a dyn Scheduler,
    /// The machine's processes.
    pub processes: &'a dyn Processes,
}

impl std::fmt::Debug for Tools<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tools").finish_non_exhaustive()
    }
}

/// Restarts headwork in full.
///
/// # Errors
///
/// Fails when the park fails. Later failures are in [`RestartReport::problems`].
pub fn restart(
    store: &mut Store,
    env: &Env<'_>,
    tools: Tools<'_>,
    options: &RestartOptions,
) -> Result<RestartReport> {
    let parked = park(
        store,
        env,
        ParkOptions {
            deadline: options.deadline,
            ..ParkOptions::default()
        },
    )?;
    if !parked.safe_to_restart {
        let reason = "the park was not safe to restart";
        let recorded = store.append_event(
            env.actor,
            None,
            None,
            "restart-stopped",
            &serde_json::json!({ "reason": reason }),
        );
        return Ok(RestartReport {
            park: parked,
            scheduler_run_ended: false,
            stopped: Vec::new(),
            holders: Vec::new(),
            tick_started: false,
            resume: None,
            problems: std::iter::once(reason.to_owned())
                .chain(recorded.err().map(|error| error.to_string()))
                .collect(),
        });
    }
    let mut problems = Vec::new();
    let scheduler_run_ended = stop_scheduled_run(tools.scheduler, &mut problems);
    let stopped = stop_daemons(tools.processes, env.home.root(), options, &mut problems);
    let holders = folder_holders(store, env, tools.processes, &stopped).unwrap_or_else(|error| {
        problems.push(format!("finding what holds task folders: {error}"));
        Vec::new()
    });
    let tick_started = start_scheduled_run(tools.scheduler, &mut problems);
    if let Err(error) = store.append_event(
        env.actor,
        None,
        None,
        "restart-stopped-processes",
        &serde_json::json!({
            "stopped": stopped,
            "holders": holders,
            "scheduler_run_ended": scheduler_run_ended,
            "tick_started": tick_started,
            "problems": problems,
        }),
    ) {
        problems.push(format!("recording the stopped processes: {error}"));
    }
    let resumed = resume(
        store,
        env,
        tools.git,
        &ResumeOptions {
            logon: false,
            wait_for_host: options.wait_for_host,
            claude_dir: env.home.claude_dir().to_path_buf(),
        },
    )
    .map_err(|error| problems.push(format!("the resume failed: {error}")))
    .ok();
    Ok(RestartReport {
        park: parked,
        scheduler_run_ended,
        stopped,
        holders,
        tick_started,
        resume: resumed,
        problems,
    })
}

fn stop_scheduled_run(scheduler: &dyn Scheduler, problems: &mut Vec<String>) -> bool {
    if !cfg!(windows) {
        return false;
    }
    schedule::stop_run(scheduler).unwrap_or_else(|error| {
        problems.push(format!("ending the scheduled tick: {error}"));
        false
    })
}

fn start_scheduled_run(scheduler: &dyn Scheduler, problems: &mut Vec<String>) -> bool {
    if !cfg!(windows) {
        return false;
    }
    match schedule::is_installed(scheduler) {
        Ok(false) => false,
        Ok(true) => schedule::start_run(scheduler).unwrap_or_else(|error| {
            problems.push(format!("starting the scheduled tick: {error}"));
            false
        }),
        Err(error) => {
            problems.push(format!("asking whether the tick is scheduled: {error}"));
            false
        }
    }
}

fn stop_daemons(
    processes: &dyn Processes,
    home: &Path,
    options: &RestartOptions,
    problems: &mut Vec<String>,
) -> Vec<Stopped> {
    let home_text = super::slashed(home);
    let mut stopped: Vec<Stopped> = daemons(&processes.seen(), std::process::id(), &home_text)
        .into_iter()
        .map(|daemon| {
            let error = processes.kill(daemon.pid).err();
            Stopped {
                daemon,
                error,
                gone: false,
            }
        })
        .collect();
    let limit = Instant::now() + options.settle;
    loop {
        for item in &mut stopped {
            item.gone = matches!(processes.alive(item.daemon.pid), Ok(false));
        }
        if stopped.iter().all(|item| item.gone) || Instant::now() >= limit {
            break;
        }
        std::thread::sleep(options.poll);
    }
    for item in stopped.iter().filter(|item| !item.gone) {
        problems.push(format!(
            "{} {} is still running{}",
            item.daemon.kind.word(),
            item.daemon.pid,
            item.error
                .as_ref()
                .map_or_else(String::new, |error| format!(" ({error})"))
        ));
    }
    stopped
}

fn folder_holders(
    store: &Store,
    env: &Env<'_>,
    processes: &dyn Processes,
    stopped: &[Stopped],
) -> Result<Vec<Holder>> {
    let mut folders = Vec::new();
    for state in [TaskState::Parked, TaskState::Interrupted] {
        for id in store.tasks_in(state)? {
            let task = store.task(id)?;
            if let Ok(dir) = env.task_dir(&task) {
                folders.push((task.name.to_string(), super::slashed(&dir)));
            }
        }
    }
    let mut except: Vec<u32> = stopped.iter().map(|item| item.daemon.pid).collect();
    except.push(std::process::id());
    Ok(holders(&folders, &processes.seen(), &except))
}

/// `headwork restart --here`, to run detached with no surface of its own.
///
/// It outlives the pane or session it was started in, which the park closes. Its output goes to the restart log.
#[must_use]
pub fn detached_command(env: &Env<'_>, options: &RestartOptions) -> std::process::Command {
    let mut process = std::process::Command::new(env.exe);
    process
        .args(["restart", "--here", "--deadline"])
        .arg(options.deadline.as_secs().to_string())
        .args(["--wait", &options.wait_for_host.as_secs().to_string()])
        .arg("--home")
        .arg(env.home.root())
        .current_dir(env.home.root());
    for var in SURFACE_VARS {
        process.env_remove(var);
    }
    process
}

/// Whether a restart run here would end its own process: `in_surface` (it runs in a terminal pane).
#[must_use]
pub const fn would_end_itself(in_surface: bool) -> bool {
    in_surface
}

/// Whether a surface variable of the terminal host is set: this process runs in a pane.
#[must_use]
pub fn in_surface() -> bool {
    super::resume::own_surface().is_some()
}

/// Starts the restart detached, appending its output to `<home>/restart.log`, and records the `detached` event.
/// Returns its process id.
///
/// # Errors
///
/// Fails when the log cannot be opened, the process does not start, or the store fails.
pub fn start_detached(store: &Store, env: &Env<'_>, options: &RestartOptions) -> Result<u32> {
    use anyhow::Context as _;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(env.home.root().join("restart.log"))
        .context("opening restart.log")?;
    let (pid, _) = proc::spawn_detached_to(
        &mut detached_command(env, options),
        log.try_clone()?.into(),
        log.into(),
    )?;
    store.append_event(
        env.actor,
        None,
        None,
        "detached",
        &serde_json::json!({ "command": "restart", "pid": pid, "reason": "it closes the pane it was started in" }),
    )?;
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    struct Recording {
        seen: Vec<Seen>,
        killed: RefCell<Vec<u32>>,
    }

    impl Processes for Recording {
        fn seen(&self) -> Vec<Seen> {
            self.seen.clone()
        }

        fn kill(&self, pid: u32) -> Result<bool, String> {
            self.killed.borrow_mut().push(pid);
            Ok(true)
        }

        fn alive(&self, _pid: u32) -> Result<bool, String> {
            Ok(false)
        }
    }

    fn process(pid: u32, image: &str, args: &[&str]) -> Seen {
        Seen {
            pid,
            parent: None,
            image: image.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: None,
        }
    }

    #[test]
    fn the_launcher_is_ended_before_the_loop_it_supervises() {
        let processes = Recording {
            seen: vec![
                process(2, "headwork.exe", &["headwork", "tick", "--loop"]),
                process(3, "headworkw.exe", &["headworkw", "tick", "--loop"]),
            ],
            killed: RefCell::new(Vec::new()),
        };
        let options = RestartOptions::new(Duration::from_secs(1), Duration::from_secs(1));
        let mut problems = Vec::new();
        let stopped = stop_daemons(&processes, Path::new("S:/h"), &options, &mut problems);
        assert_eq!(
            *processes.killed.borrow(),
            [3, 2],
            "launcher first, then the loop"
        );
        assert!(stopped.iter().all(|item| item.gone), "{stopped:?}");
        assert!(problems.is_empty(), "{problems:?}");
    }
}
