//! `restart`: park everything, stop headwork's own tick and dashboard processes, name what still holds a task folder,
//! start the tick again and resume what was parked.
//!
//! The park is [`super::park`]'s and the resume [`super::resume`]'s, so the orchestrator is closed last and comes back
//! from its recap. A park that is not safe stops the restart before anything is ended; the machine stays parked and
//! `headwork resume` undoes it. What holds a task folder (the cause of os error 32 on a worktree removal) is named and
//! never killed.

use std::time::{Duration, Instant};

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_adapters::proc;
use headwork_core::TaskState;
use headwork_core::restart::{Daemon, Holder, daemons, holders};
use headwork_store::Store;
use serde::Serialize;

use super::Env;
use super::park::{ParkOptions, ParkReport, park};
use super::resume::{ResumeOptions, ResumeReport, resume};
use super::schedule::{self, Scheduler};

const ENDED_WITHIN: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(250);

/// How a restart runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartOptions {
    /// How long the park waits for recaps and checkpoints.
    pub deadline: Duration,
    /// How long the resume waits for the terminal host to answer.
    pub wait_for_host: Duration,
}

/// One tick or dashboard process the restart ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stopped {
    /// Its id and kind.
    #[serde(flatten)]
    pub daemon: Daemon,
    /// It was gone within a few seconds of the kill.
    pub gone: bool,
}

/// What a restart did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestartReport {
    /// The park.
    pub park: ParkReport,
    /// A running scheduled tick was ended.
    pub scheduler_run_ended: bool,
    /// The tick and dashboard processes ended.
    pub stopped: Vec<Stopped>,
    /// What holds the folder of a parked task, left running.
    pub holders: Vec<Holder>,
    /// The scheduled tick was started again.
    pub tick_started: bool,
    /// The resume; absent when the park was not safe and the restart stopped.
    pub resume: Option<ResumeReport>,
}

/// Restarts headwork in full.
///
/// # Errors
///
/// Fails when the park or the resume fails, or the store does.
pub fn restart(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    scheduler: &dyn Scheduler,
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
        store.append_event(
            env.actor,
            None,
            None,
            "restart-stopped",
            &serde_json::json!({ "reason": "the park was not safe to restart" }),
        )?;
        return Ok(RestartReport {
            park: parked,
            scheduler_run_ended: false,
            stopped: Vec::new(),
            holders: Vec::new(),
            tick_started: false,
            resume: None,
        });
    }
    let scheduler_run_ended = cfg!(windows) && schedule::stop_run(scheduler).unwrap_or(false);
    let stopped = stop_daemons();
    let holders = folder_holders(store, env, &stopped)?;
    let tick_started = cfg!(windows) && schedule::start_run(scheduler).unwrap_or(false);
    store.append_event(
        env.actor,
        None,
        None,
        "restart-stopped-processes",
        &serde_json::json!({
            "stopped": stopped,
            "holders": holders,
            "scheduler_run_ended": scheduler_run_ended,
            "tick_started": tick_started,
        }),
    )?;
    let resumed = resume(
        store,
        env,
        git,
        &ResumeOptions {
            logon: false,
            wait_for_host: options.wait_for_host,
            claude_dir: env.home.claude_dir().to_path_buf(),
        },
    )?;
    Ok(RestartReport {
        park: parked,
        scheduler_run_ended,
        stopped,
        holders,
        tick_started,
        resume: Some(resumed),
    })
}

fn stop_daemons() -> Vec<Stopped> {
    let mut stopped: Vec<Stopped> = daemons(&proc::seen_snapshot(), std::process::id())
        .into_iter()
        .filter(|daemon| proc::kill_tree(daemon.pid).unwrap_or(false))
        .map(|daemon| Stopped {
            daemon,
            gone: false,
        })
        .collect();
    let limit = Instant::now() + ENDED_WITHIN;
    loop {
        for item in &mut stopped {
            item.gone = !proc::is_alive(item.daemon.pid).unwrap_or(true);
        }
        if stopped.iter().all(|item| item.gone) || Instant::now() >= limit {
            return stopped;
        }
        std::thread::sleep(POLL);
    }
}

fn folder_holders(store: &Store, env: &Env<'_>, stopped: &[Stopped]) -> Result<Vec<Holder>> {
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
    Ok(holders(&folders, &proc::seen_snapshot(), &except))
}
