//! `park`: the graceful shutdown before a restart (design section 6.1).
//!
//! Every running session is asked for a recap and brought to a safe point; registered jobs are stopped at a
//! checkpoint, stopped for a rerun, or recorded as left running; the store records everything, and the panes close.
//! A session that has not written its recap by the deadline gets a mechanical one.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use crate::home::Home;

use anyhow::{Context, Result};
use headwork_adapters::host::{Key, SurfaceId};
use headwork_core::config::ParkPolicy;
use headwork_core::exit::ExitMode;
use headwork_core::lifecycle::{ParkedFacts, Trigger};
use headwork_core::{
    JobMove, JobState, MachineMode, ParkCause, RecapKind, SessionState, TaskState,
};
use headwork_store::{JobRow, NewRecap, SessionRow, Store, Task};
use serde::Serialize;

use super::close::{close_pane, wait_until};
use super::exit::ExitTarget;
use super::refusal::Refusal;
use super::{Env, jobs, park_lock, recap};

/// Why a second park process does not run beside the live one.
pub const PARK_RUNNING: &str = "a park is already running";

/// What a session is told when a park begins.
pub const PARK_PROMPT: &str = "headwork: the machine is about to restart. Reach a safe point now and call the \
    headwork `recap` tool once. After the restart a new session with an empty context takes over from your recap and \
    your brief alone, so write it to continue from without this conversation: what was done and what is left; the \
    decisions you took and why; open questions and anything waiting on the user; the exact next step; the files, \
    branch, worktree and pull requests involved; what runs, with the command to start it again; and the user's \
    standing constraints and wishes from this conversation. Register any long process with `job_register`. Do not \
    start new work.";

/// How a park waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParkOptions {
    /// How long to wait for recaps and checkpoints before forcing what is left.
    pub deadline: Duration,
    /// How often to look.
    pub poll: Duration,
}

impl Default for ParkOptions {
    fn default() -> Self {
        Self {
            deadline: Duration::from_secs(300),
            poll: Duration::from_secs(2),
        }
    }
}

/// Whose recap a parked session left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RecapSource {
    /// The session wrote it.
    Session,
    /// The tool wrote it at the deadline.
    Mechanical,
}

/// One parked session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParkedSession {
    /// `<project>-<slug>`.
    pub name: String,
    /// The state it returns to.
    pub was: TaskState,
    /// Whose recap it left.
    pub recap: RecapSource,
    /// The handoff file.
    pub handoff: String,
    /// The safety copy of uncommitted changes, when there were any.
    pub snapshot: Option<String>,
    /// The question it had open, to be asked again after the resume.
    pub open_question: Option<String>,
    /// Why the pane or process could not be closed, when it could not.
    pub problem: Option<String>,
}

/// What happened to one job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParkedJob {
    /// The job.
    pub id: i64,
    /// Its label.
    pub label: String,
    /// What happened.
    pub outcome: String,
    /// It runs on and a restart will end it.
    pub left_running: bool,
}

/// What a park did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParkReport {
    /// The park's id.
    pub park: i64,
    /// The sessions, in the order they were parked.
    pub sessions: Vec<ParkedSession>,
    /// The jobs.
    pub jobs: Vec<ParkedJob>,
    /// Everything stopped cleanly: it is safe to restart.
    pub safe_to_restart: bool,
}

struct Target {
    task: Task,
    session: Option<SessionRow>,
    asked: Vec<(String, String)>,
    expects_recap: bool,
}

/// Parks the machine.
///
/// The run holds `park.lock` from before it reads the machine mode until it returns, so a `parking` machine whose lock
/// is free is a park whose process died, and this run carries it on; a held lock is a park that is running.
///
/// # Errors
///
/// Fails with a [`Refusal`] when another park process holds the lock or the machine is not in `normal` (or `parking`,
/// to carry on a park that was cut short), or when the store fails.
pub fn park(store: &mut Store, env: &Env<'_>, opts: ParkOptions) -> Result<ParkReport> {
    let Some(_lock) = park_lock::acquire(env.home.root(), park_lock::PARK_LOCK_WAIT)? else {
        return Err(Refusal::wrong_state(PARK_RUNNING).into());
    };
    park_lock::clear_starting(env.home.root())?;
    let mode = store.machine_mode()?;
    if let Some(why) = headwork_core::vocabulary::park_refusal(mode) {
        return Err(Refusal::wrong_state(why).into());
    }
    let record = if mode == MachineMode::Normal {
        store.begin_park(opts.deadline.as_secs(), env.actor)?
    } else {
        store
            .current_park()?
            .context("the machine is parking but no park is recorded")?
    };
    let began = SystemTime::now();
    let limit = Instant::now() + opts.deadline;
    let targets = begin_sessions(store, env)?;
    let mut parked_jobs = stop_fast_jobs(store, env)?;

    loop {
        let mut waiting = settle_jobs(store, env, began, &mut parked_jobs)?;
        for target in &targets {
            if target.expects_recap
                && store
                    .session_park_recap(record.id, target.task.id)?
                    .is_none()
                && target_alive(env.home, target)
            {
                waiting = true;
            }
        }
        if !waiting || Instant::now() >= limit {
            break;
        }
        std::thread::sleep(opts.poll);
    }

    force_jobs(store, env, &mut parked_jobs)?;
    exit_sessions(store, env, &targets)?;
    let mut sessions = Vec::new();
    for target in &targets {
        sessions.push(finish_session(store, env, record.id, target)?);
    }
    let safe =
        sessions.iter().all(|s| s.problem.is_none()) && parked_jobs.iter().all(|j| !j.left_running);
    store.finish_park(record.id, env.actor)?;
    if let Err(error) = env
        .host
        .notify(&parked_notice(record.id, &sessions, &parked_jobs))
    {
        store.append_event(
            env.actor,
            None,
            None,
            "park-notify-failed",
            &serde_json::json!({ "park": record.id, "error": error.to_string() }),
        )?;
    }
    Ok(ParkReport {
        park: record.id,
        sessions,
        jobs: parked_jobs,
        safe_to_restart: safe,
    })
}

/// The notification a finished park sends.
///
/// It reaches the user: how many sessions were parked and whether it is safe
/// to restart, naming how many sessions and how many jobs did not stop. Pure.
#[must_use]
pub fn parked_notice(park: i64, sessions: &[ParkedSession], jobs: &[ParkedJob]) -> String {
    let stuck_sessions = sessions.iter().filter(|s| s.problem.is_some()).count();
    let stuck_jobs = jobs.iter().filter(|j| j.left_running).count();
    let verdict = if stuck_sessions == 0 && stuck_jobs == 0 {
        "safe to restart".to_owned()
    } else {
        let mut parts = Vec::new();
        if stuck_sessions > 0 {
            parts.push(format!("{stuck_sessions} session(s)"));
        }
        if stuck_jobs > 0 {
            parts.push(format!("{stuck_jobs} job(s)"));
        }
        let named = jobs
            .iter()
            .filter(|job| job.left_running)
            .fold(String::new(), |named, job| {
                named + " Job `" + &job.label + "`: " + &job.outcome + "."
            });
        format!(
            "not safe to restart yet: {} did not stop; `headwork board` shows what is left.{named}",
            parts.join(" and ")
        )
    };
    format!(
        "headwork park {park}: parked {} session(s); {verdict}",
        sessions.len()
    )
}

/// Asks every worker whose `claude` still runs to exit, in one pass of the [`ExitMode::Outside`] ladder: each step is
/// typed into every pane, then the grace is waited for all, so the park takes one ladder however many workers there
/// are. A worker that stays is ended by [`stop_session`].
fn exit_sessions(store: &Store, env: &Env<'_>, targets: &[Target]) -> Result<()> {
    let asked: Vec<ExitTarget<'static>> = targets
        .iter()
        .filter_map(|target| {
            target
                .session
                .as_ref()
                .and_then(|session| ExitTarget::of_session(env.home, Some(target.task.id), session))
        })
        .collect();
    super::exit::ask(store, env, ExitMode::Outside, &asked)?;
    Ok(())
}

fn target_alive(home: &Home, target: &Target) -> bool {
    target
        .session
        .as_ref()
        .is_some_and(|session| session_alive(home, session))
}

/// Whether a session has not ended and its `claude` (or launcher) still runs.
pub(super) fn session_alive(home: &Home, session: &SessionRow) -> bool {
    matches!(session.state, SessionState::Live | SessionState::Starting)
        && session
            .claude()
            .or_else(|| session.launcher())
            .is_some_and(|process| super::session_procs::runs(home, &process))
}

fn begin_sessions(store: &mut Store, env: &Env<'_>) -> Result<Vec<Target>> {
    let mut targets = Vec::new();
    for state in [
        TaskState::Parking,
        TaskState::Working,
        TaskState::NeedsUser,
        TaskState::InReview,
    ] {
        for id in store.tasks_in(state)? {
            let task = store.task(id)?;
            let session = store.session_of(id)?;
            let blocked = state == TaskState::NeedsUser;
            let asked = if blocked {
                store.supersede_asks(id, env.actor, headwork_store::SupersedeReason::Parked)?
            } else {
                Vec::new()
            };
            if state != TaskState::Parking {
                store.transition(id, &Trigger::Park, env.actor)?;
            }
            if let Some(surface) = session.as_ref().and_then(|s| s.host_surface.as_deref()) {
                let surface = SurfaceId(surface.to_owned());
                if blocked {
                    drop(env.host.clear_blocked(&surface));
                } else if let Err(error) = ask_for_recap(env, &surface) {
                    store.append_event(
                        env.actor,
                        Some(id),
                        None,
                        "park-notice-failed",
                        &serde_json::json!({ "error": format!("{error:#}") }),
                    )?;
                }
            }
            let mut target = Target {
                task,
                session,
                asked,
                expects_recap: !blocked,
            };
            target.expects_recap &= target_alive(env.home, &target);
            targets.push(target);
        }
    }
    Ok(targets)
}

fn ask_for_recap(env: &Env<'_>, surface: &SurfaceId) -> Result<()> {
    env.host.send_text(surface, PARK_PROMPT)?;
    env.host.send_key(surface, Key::Enter)?;
    Ok(())
}

fn stop_fast_jobs(store: &mut Store, env: &Env<'_>) -> Result<Vec<ParkedJob>> {
    let mut out = Vec::new();
    for job in jobs::refresh(store, env.actor)? {
        if let Some(cause) = jobs::left_by(&job) {
            out.push(stop_again(store, env, &job, cause)?);
        } else if job.state == JobState::Running && job.park_policy == ParkPolicy::Rerun {
            let done = if job.restart {
                "stopped, will rerun"
            } else {
                "stopped, not restarted"
            };
            let note = "stopped for the park; it runs again after the resume";
            out.push(stop_for_park(store, env, &job, note, done)?);
        }
    }
    Ok(out)
}

/// Stops a job for the park; it is left running, named with its processes, when they would not go.
fn stop_for_park(
    store: &mut Store,
    env: &Env<'_>,
    job: &JobRow,
    note: &str,
    done: &str,
) -> Result<ParkedJob> {
    let left = jobs::stop(store, job, ParkCause::Park, note, env.actor)?;
    Ok(ParkedJob {
        id: job.id,
        label: job.label.clone(),
        left_running: left.is_some(),
        outcome: left.unwrap_or_else(|| done.to_owned()),
    })
}

/// Tries once more to stop a job an earlier stop gave up on, keeping why it was stopped.
fn stop_again(
    store: &mut Store,
    env: &Env<'_>,
    job: &JobRow,
    cause: ParkCause,
) -> Result<ParkedJob> {
    let left = jobs::stop(store, job, cause, "stopped for the park", env.actor)?;
    Ok(ParkedJob {
        id: job.id,
        label: job.label.clone(),
        left_running: left.is_some(),
        outcome: left.unwrap_or_else(|| "stopped".to_owned()),
    })
}

fn checkpoint_fresh(job: &JobRow, since: SystemTime) -> bool {
    job.checkpoint_path
        .as_deref()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|meta| meta.modified().ok())
        .is_some_and(|modified| modified >= since)
}

fn settle_jobs(
    store: &mut Store,
    env: &Env<'_>,
    began: SystemTime,
    done: &mut Vec<ParkedJob>,
) -> Result<bool> {
    let mut waiting = false;
    for job in jobs::refresh(store, env.actor)? {
        if job.state != JobState::Running || done.iter().any(|seen| seen.id == job.id) {
            continue;
        }
        match job.park_policy {
            ParkPolicy::Checkpoint if checkpoint_fresh(&job, began) => {
                done.push(stop_for_park(
                    store,
                    env,
                    &job,
                    "stopped after a fresh checkpoint",
                    "stopped at a fresh checkpoint",
                )?);
            }
            ParkPolicy::Checkpoint | ParkPolicy::Finish => waiting = true,
            ParkPolicy::Rerun => {}
        }
    }
    Ok(waiting)
}

fn force_jobs(store: &mut Store, env: &Env<'_>, done: &mut Vec<ParkedJob>) -> Result<()> {
    for job in jobs::refresh(store, env.actor)? {
        if job.state != JobState::Running || done.iter().any(|seen| seen.id == job.id) {
            continue;
        }
        match job.park_policy {
            ParkPolicy::Checkpoint => {
                done.push(stop_for_park(
                    store,
                    env,
                    &job,
                    "stopped at the deadline without a fresh checkpoint; work since the last one is lost",
                    "stopped at the deadline, work since its last checkpoint is lost",
                )?);
            }
            ParkPolicy::Finish | ParkPolicy::Rerun => {
                let note = "left running at the park; a restart ends it";
                store.set_job_state(job.id, JobMove::Running, Some(note), env.actor)?;
                done.push(ParkedJob {
                    id: job.id,
                    label: job.label.clone(),
                    outcome: note.to_owned(),
                    left_running: true,
                });
            }
        }
    }
    Ok(())
}

fn finish_session(
    store: &mut Store,
    env: &Env<'_>,
    park: i64,
    target: &Target,
) -> Result<ParkedSession> {
    let task = store.task(target.task.id)?;
    let written = store.session_park_recap(park, task.id)?;
    let reason = if written.is_some() {
        "park"
    } else if target.expects_recap {
        "park, the session wrote no recap before the deadline"
    } else {
        "park, the session was waiting on the user"
    };
    let mut facts = recap::mechanical(store, env, &task, reason)?;
    for (question, options) in &target.asked {
        let _ = writeln!(
            facts,
            "- ask this again after the resume: {question} (options: {options})"
        );
    }
    let source = if written.is_some() {
        RecapSource::Session
    } else {
        store.add_park_recap(
            park,
            &NewRecap {
                task_id: Some(task.id),
                session_id: target.session.as_ref().map(|s| s.id.as_str()),
                kind: RecapKind::Mechanical,
                body: &facts,
            },
            env.actor,
        )?;
        RecapSource::Mechanical
    };
    let handoff = recap::write_handoff(
        env,
        &task,
        written.as_ref().map(|r| r.body.as_str()),
        &facts,
    )?;
    let snapshot = snapshot_worktree(store, env, &task)?;
    let problem = stop_session(store, env, &task, target.session.as_ref())?;
    store.transition(
        task.id,
        &Trigger::Parked(ParkedFacts {
            handoff_written: source == RecapSource::Session,
            deadline_forced: source == RecapSource::Mechanical,
        }),
        env.actor,
    )?;
    Ok(ParkedSession {
        name: task.name.to_string(),
        was: task.state_before_park.unwrap_or(task.state),
        recap: source,
        handoff: super::slashed(&handoff),
        snapshot,
        open_question: target.asked.first().map(|(question, _)| question.clone()),
        problem,
    })
}

fn snapshot_worktree(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<Option<String>> {
    let dir = env.task_dir(task)?;
    if !dir.is_dir() {
        return Ok(None);
    }
    let Some(sha) = recap::git_text(&dir, &["stash", "create"]) else {
        return Ok(None);
    };
    let reference = format!("refs/headwork/park/{}", task.slug());
    drop(recap::git_text(&dir, &["update-ref", &reference, &sha]));
    if !ref_exists(&dir, &reference) {
        return Ok(None);
    }
    store.set_park_ref(task.id, &reference)?;
    Ok(Some(reference))
}

fn ref_exists(dir: &Path, reference: &str) -> bool {
    recap::git_text(dir, &["rev-parse", "--verify", "--quiet", reference]).is_some()
}

fn stop_session(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    session: Option<&SessionRow>,
) -> Result<Option<String>> {
    let Some(session) = session else {
        return Ok(None);
    };
    let id = task.id;
    let mut problem = match close_pane(store, env, task, session) {
        Ok(closed) => (!closed).then(|| "the pane is still open".to_owned()),
        Err(error) if super::is_unknown(&error) => Some(format!("{error:#}")),
        Err(error) => return Err(error),
    };
    let records = session.processes();
    super::session_procs::end(env.home, &records)?.log(store, env.actor, Some(id), &session.id)?;
    let gone = wait_until(Duration::from_secs(10), || {
        !records
            .iter()
            .any(|record| super::session_procs::runs(env.home, record))
    });
    if !gone {
        problem = Some("processes of the session are still alive".to_owned());
    }
    store.set_session_state(&session.id, SessionState::Ended, env.actor)?;
    Ok(problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(problem: Option<&str>) -> ParkedSession {
        ParkedSession {
            name: "demo-a".to_owned(),
            was: TaskState::Working,
            recap: RecapSource::Session,
            handoff: String::new(),
            snapshot: None,
            open_question: None,
            problem: problem.map(str::to_owned),
        }
    }

    fn job(left_running: bool) -> ParkedJob {
        ParkedJob {
            id: 1,
            label: "render".to_owned(),
            outcome: "still running after a stop: bash.exe 5".to_owned(),
            left_running,
        }
    }

    #[test]
    fn the_notice_names_what_did_not_stop() {
        let safe = parked_notice(3, &[session(None)], &[job(false)]);
        assert!(safe.ends_with("safe to restart"), "{safe}");
        let stuck_session = parked_notice(3, &[session(Some("pane"))], &[job(false)]);
        assert!(
            stuck_session.contains("not safe to restart yet: 1 session(s) did not stop"),
            "{stuck_session}"
        );
        assert!(!stuck_session.contains("job(s)"), "{stuck_session}");
        let stuck_job = parked_notice(3, &[session(None)], &[job(true), job(false)]);
        assert!(
            stuck_job.contains("not safe to restart yet: 1 job(s) did not stop"),
            "{stuck_job}"
        );
        assert!(!stuck_job.contains("session(s) did"), "{stuck_job}");
        assert!(
            stuck_job.contains("Job `render`: still running after a stop: bash.exe 5."),
            "{stuck_job}"
        );
        let both = parked_notice(3, &[session(Some("x"))], &[job(true)]);
        assert!(
            both.contains("1 session(s) and 1 job(s) did not stop"),
            "{both}"
        );
    }
}
