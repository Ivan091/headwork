//! `resume`: bring parked sessions back after a restart (design section 6.2).
//!
//! Each parked (and, by hand, interrupted) task gets its pane again in its project's workspace, running
//! `headwork launch --fresh`: a new Claude session under the same name that starts from the task's brief and its
//! recap, never the old conversation, so the context stays small. What a session knew therefore
//! travels in its recap (`park`, `recap`). Jobs that asked to be restarted run again, and a summary is written to
//! `recaps/park-<id>.md`.
//!
//! Every session comes back in the permission mode it was last in: the last `permissionMode`
//! its transcript records (the user may have switched it with shift+tab), else the one its hooks last reported, else
//! the task's default.
//!
//! A lead comes back before its parts (`docs/leads.md`, section 4), so its workspace is open again when each part
//! becomes a tab in it, in the order the parts were made; a part whose lead did not come back waits for it.
//!
//! Resume is run by hand, or by whatever the user schedules at logon (`--logon`, which leaves a crashed
//! session to the user); headwork installs nothing itself.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_adapters::host::{SurfaceId, TerminalHost};
use headwork_core::backlog::{BacklogSection, render_backlog_section};
use headwork_core::config::{ResumeOccasion, own_surface as surface_from_env};
use headwork_core::exit::ExitMode;
use headwork_core::lifecycle::Trigger;
use headwork_core::{JobState, MachineMode, ParkCause, PermissionMode, RecapKind, Role, TaskState};
use headwork_store::{NewSession, SessionRow, Store, Task};
use serde::Serialize;

use super::exit::ExitTarget;
use super::place::{self, Opening};
use super::{Env, jobs, resume_backlog, spawn};

/// How a resume runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeOptions {
    /// Started by a logon task: interrupted sessions are left to the user, who is asked whether to resume them.
    pub logon: bool,
    /// How long to wait for the terminal host to answer.
    pub wait_for_host: Duration,
    /// Claude's config folder, where transcripts live.
    pub claude_dir: PathBuf,
}

/// What became of one task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum TaskOutcome {
    /// A new session starts in a new pane from the brief and the recap.
    Fresh {
        /// The host surface.
        surface: String,
        /// Why it is new.
        reason: String,
    },
    /// Left alone, with the reason.
    Skipped {
        /// Why.
        reason: String,
    },
    /// The pane could not be opened; the task is `failed`.
    Failed {
        /// Why.
        error: String,
    },
    /// Not restored: every backlog item it worked on ended while it was parked, so it was dropped and closed.
    Dropped {
        /// Why, with what the close said when it did not finish.
        reason: String,
    },
}

/// One task of a resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumedTask {
    /// `<project>-<slug>`.
    pub name: String,
    /// What happened.
    #[serde(flatten)]
    pub outcome: TaskOutcome,
    /// The question it had open, which it is told to ask again.
    pub open_question: Option<String>,
}

/// One job of a resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestartedJob {
    /// Its label.
    pub label: String,
    /// What happened.
    pub outcome: String,
}

/// A job a resume did not start: it was stopped on purpose and waits for a start by its id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoppedJob {
    /// The id it starts by.
    pub id: i64,
    /// Its label.
    pub label: String,
}

/// What a resume did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResumeReport {
    /// The park it undoes, none after a crash.
    pub park: Option<i64>,
    /// The tasks.
    pub tasks: Vec<ResumedTask>,
    /// The jobs.
    pub jobs: Vec<RestartedJob>,
    /// The jobs left alone because their session stopped them on purpose.
    pub stopped: Vec<StoppedJob>,
    /// The summary file.
    pub summary: String,
    /// Tasks started from the queue afterwards.
    pub queue_started: usize,
    /// What became of the backlog: items back in progress, respawned, still blocked, started by the runner.
    pub backlog: BacklogSection,
    /// What a dispatch pause left alone (the lost-item respawn, the queue, the runners), when dispatch was paused.
    pub left_by_pause: Option<String>,
}

/// The permission mode Claude's transcript of a session last records, when it has one headwork knows.
#[must_use]
pub fn transcript_mode(claude_dir: &Path, session: &str) -> Option<PermissionMode> {
    let file = format!("{session}.jsonl");
    std::fs::read_dir(claude_dir.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|folder| folder.path().join(&file))
        .find(|path| path.is_file())
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| last_mode(&text))
}

/// The last top-level `permissionMode` among the transcript lines in `text`; none when there is none or the last one
/// is a mode headwork cannot start a session in.
#[must_use]
pub fn last_mode(text: &str) -> Option<PermissionMode> {
    text.lines()
        .rev()
        .filter(|line| line.contains("\"permissionMode\""))
        .find_map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()?
                .get("permissionMode")?
                .as_str()
                .map(str::to_owned)
        })
        .and_then(|word| word.parse().ok())
}

/// The permission mode a session comes back in: its transcript's last, else the one its hooks last reported.
fn parked_mode(opts: &ResumeOptions, session: Option<&SessionRow>) -> Option<PermissionMode> {
    let session = session?;
    transcript_mode(&opts.claude_dir, &session.id).or(session.permission_mode)
}

/// Waits for the host to answer, up to `wait`.
fn wait_for_host(host: &dyn TerminalHost, wait: Duration) -> Result<()> {
    let start = Instant::now();
    loop {
        match host.ping() {
            Ok(()) => return Ok(()),
            Err(error) if start.elapsed() >= wait => {
                return Err(error)
                    .context("the terminal host does not answer; start it, then run resume again");
            }
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}

/// Resumes the machine.
///
/// # Errors
///
/// Fails when the machine is parking, the host does not answer, or the store fails. A task whose pane cannot be
/// opened is reported as failed and does not stop the rest.
pub fn resume(store: &mut Store, env: &Env<'_>, opts: &ResumeOptions) -> Result<ResumeReport> {
    if let Some(why) = headwork_core::vocabulary::resume_refusal(store.machine_mode()?) {
        bail!("{why}");
    }
    if opts.logon && nothing_parked(store)? {
        return Ok(ResumeReport::nothing_parked());
    }
    wait_for_host(env.host, opts.wait_for_host)?;
    let park = store.current_park()?;
    let was_parked = store.machine_mode()? == MachineMode::Parked;
    let since = match park.as_ref().filter(|park| park.resumed_at.is_none()) {
        Some(park) => store.event_mark_before(&park.started_at)?,
        None => store.last_event_id()?,
    };
    store.set_machine_mode(MachineMode::Resuming, env.actor)?;
    close_restored_panes(store, env)?;

    let (tasks, task_notes) = restore_tasks(store, env, opts)?;

    let (jobs, stopped) = restart_jobs(store, env)?;
    let summary = write_summary(
        store,
        env,
        park.as_ref().map(|p| p.id),
        was_parked,
        &tasks,
        &jobs,
        &stopped,
    )?;
    store.finish_resume(
        park.as_ref().map(|p| p.id),
        &super::slashed(&summary),
        env.actor,
    )?;
    let (mut settled, left_by_pause) = if store.dispatch()?.is_running() {
        (resume_backlog::settle(store, env, since, &tasks), None)
    } else {
        (
            resume_backlog::settle_paused(store, env, &tasks),
            Some(left_by_pause(store)?),
        )
    };
    settled.section.errors.splice(0..0, task_notes);
    settled
        .section
        .dropped
        .extend(tasks.iter().filter_map(|task| match &task.outcome {
            TaskOutcome::Dropped { reason } => Some(format!("{}: {reason}", task.name)),
            TaskOutcome::Fresh { .. }
            | TaskOutcome::Skipped { .. }
            | TaskOutcome::Failed { .. } => None,
        }));
    if let Err(error) = append_backlog(&summary, &settled.section) {
        store.append_event(
            env.actor,
            None,
            None,
            "resume-summary-error",
            &serde_json::json!({ "error": format!("{error:#}") }),
        )?;
    }
    let pumped = settled.pumped;
    drop(env.host.notify(&format!(
            "headwork resumed {} session(s); summary at {}",
            tasks
                .iter()
                .filter(|t| matches!(
                    t.outcome,
                    TaskOutcome::Fresh { .. }
                ))
                .count(),
            super::slashed(&summary)
        )));
    Ok(ResumeReport {
        park: park.map(|p| p.id),
        tasks,
        jobs,
        stopped,
        summary: super::slashed(&summary),
        queue_started: pumped
            .iter()
            .filter(|p| matches!(p.outcome, spawn::Outcome::Started { .. }))
            .count(),
        backlog: settled.section,
        left_by_pause,
    })
}

/// Whether a logon resume has nothing to do: no park left unresumed and no parked or interrupted task.
/// Running it again after a resume, or on a machine that never parked, stops here.
fn nothing_parked(store: &Store) -> Result<bool> {
    if store.machine_mode()? != MachineMode::Normal {
        return Ok(false);
    }
    let unresumed = store
        .current_park()?
        .is_some_and(|park| park.resumed_at.is_none());
    Ok(!unresumed && to_resume(store)?.is_empty())
}

impl ResumeReport {
    /// The report of a logon resume that found nothing parked.
    #[must_use]
    pub fn nothing_parked() -> Self {
        Self {
            park: None,
            tasks: Vec::new(),
            jobs: Vec::new(),
            stopped: Vec::new(),
            summary: String::new(),
            queue_started: 0,
            backlog: BacklogSection::default(),
            left_by_pause: None,
        }
    }

    /// Whether this is the report of a resume that found nothing parked.
    #[must_use]
    pub const fn is_nothing_parked(&self) -> bool {
        self.summary.is_empty()
    }
}

/// Adds the `## Backlog` section to the summary file.
fn append_backlog(summary: &Path, section: &BacklogSection) -> Result<()> {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(summary)
        .with_context(|| format!("opening {}", summary.display()))?;
    file.write_all(render_backlog_section(section).as_bytes())
        .with_context(|| format!("writing {}", summary.display()))
}

/// The id of a backlog item that ended while `task` was parked, when every item linked to the task is done or cancelled
/// and there is at least one: the work is over, so the task is not restored.
fn ended_item(store: &Store, task: &Task) -> Result<Option<i64>> {
    let items = store.backlog_items_of_task(task.id)?;
    Ok(items
        .iter()
        .all(|item| !item.draft.status.is_open())
        .then(|| items.first().map(|item| item.id))
        .flatten())
}

/// Drops and closes a parked task whose backlog item ended, through the checked drop; a close that did not finish is
/// part of the reason. A refused drop returns the refusal as a note, and the task is resumed as usual.
fn drop_ended(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    item: i64,
) -> std::result::Result<ResumedTask, String> {
    let mut reason = format!("its backlog item #{item} ended while parked");
    if let Err(error) = store.drop_task(task.id, env.actor) {
        return Err(format!(
            "task {}: its item #{item} ended while parked, but the drop was refused: {error}; resumed",
            task.name
        ));
    }
    let outcome = store
        .append_event(
            env.actor,
            Some(task.id),
            None,
            "drop-reason",
            &serde_json::json!({ "user_words": "its backlog item ended while parked", "item": item }),
        )
        .map_err(anyhow::Error::from)
        .and_then(|()| super::close::close(store, env, task.id, None));
    match outcome {
        Ok(report) => {
            if let Some(pending) = report.pending {
                let _ = write!(reason, " (close not finished: {pending})");
            }
        }
        Err(error) => {
            let _ = write!(reason, " (not closed: {error:#})");
        }
    }
    Ok(ResumedTask {
        name: task.name.to_string(),
        outcome: TaskOutcome::Dropped { reason },
        open_question: None,
    })
}

/// Brings each parked or interrupted task back, one outcome per task: dropped when its backlog items ended, skipped while its
/// lead is not back or after a crash at logon, else a new session.
fn restore_tasks(
    store: &mut Store,
    env: &Env<'_>,
    opts: &ResumeOptions,
) -> Result<(Vec<ResumedTask>, Vec<String>)> {
    let mut tasks = Vec::new();
    let mut notes = Vec::new();
    let paused = !store.dispatch()?.is_running() && !store.despite_pause();
    for (task, crash) in to_resume(store)? {
        tasks.push(restore_one(
            store,
            env,
            (opts, MachineMode::Resuming),
            (&task, crash, paused),
            &mut notes,
        )?);
    }
    Ok((tasks, notes))
}

/// The outcome for one parked or interrupted task; a refused drop of an ended item adds its note and the task resumes.
fn restore_one(
    store: &mut Store,
    env: &Env<'_>,
    (opts, machine): (&ResumeOptions, MachineMode),
    (task, crash, paused): (&Task, bool, bool),
    notes: &mut Vec<String>,
) -> Result<ResumedTask> {
    if let Some(item) = ended_item(store, task)? {
        match drop_ended(store, env, task, item) {
            Ok(dropped) => return Ok(dropped),
            Err(note) => notes.push(note),
        }
    }
    if let Some(reason) = waiting_for_lead(store, task)? {
        return Ok(ResumedTask {
            name: task.name.to_string(),
            outcome: TaskOutcome::Skipped { reason },
            open_question: None,
        });
    }
    if crash && paused {
        return Ok(ResumedTask {
            name: task.name.to_string(),
            outcome: TaskOutcome::Skipped {
                reason: "dispatch is paused; it stays interrupted until dispatch runs again; \
                         resume it by hand with `headwork resume --despite-pause`"
                    .to_owned(),
            },
            open_question: None,
        });
    }
    if crash && opts.logon && !ResumeOccasion::Logon.resumes_after_crash() {
        return Ok(ResumedTask {
            name: task.name.to_string(),
            outcome: TaskOutcome::Skipped {
                reason: "interrupted by a crash; the user decides whether to resume it".to_owned(),
            },
            open_question: None,
        });
    }
    resume_task(store, env, (opts, machine), (task, crash))
}

/// Brings one interrupted task back as a crash resume does.
///
/// It runs outside a whole-machine resume: the task is dropped when its backlog items ended, skipped while its lead is not
/// back, else a new session starts from its brief and recap. The tick's automatic recovery uses it, with the machine mode it
/// read, which the resume guard checks.
///
/// # Errors
///
/// Fails when the store fails; a pane that cannot be opened is reported as `failed`.
pub fn resume_interrupted(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    machine: MachineMode,
) -> Result<ResumedTask> {
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: env.home.claude_dir().to_path_buf(),
    };
    restore_one(
        store,
        env,
        (&opts, machine),
        (task, true, false),
        &mut Vec::new(),
    )
}

/// The parked tasks, then the interrupted ones (`true`), each oldest first, with every part moved behind the leads
/// and plain tasks, grouped by its lead in the order the parts were made.
fn to_resume(store: &Store) -> Result<Vec<(Task, bool)>> {
    let mut ids: Vec<(headwork_store::TaskId, bool)> = store
        .tasks_by_age(TaskState::Parked)?
        .into_iter()
        .map(|id| (id, false))
        .collect();
    ids.extend(
        store
            .tasks_by_age(TaskState::Interrupted)?
            .into_iter()
            .map(|id| (id, true)),
    );
    let mut queue = Vec::with_capacity(ids.len());
    for (id, crash) in ids {
        queue.push((store.task(id)?, crash));
    }
    queue.sort_by_key(|(task, _)| task.shape.parent().map(|lead| (lead, task.id)));
    Ok(queue)
}

/// Why a part waits instead of resuming: its lead is not back.
fn waiting_for_lead(store: &Store, task: &Task) -> Result<Option<String>> {
    let Some(parent) = task.shape.parent() else {
        return Ok(None);
    };
    let lead = store.task(parent)?;
    Ok((!lead.state.has_session()).then(|| {
        format!(
            "its lead {} is {}, not back; the part resumes with its lead",
            lead.name, lead.state
        )
    }))
}

fn resume_task(
    store: &mut Store,
    env: &Env<'_>,
    (opts, machine): (&ResumeOptions, MachineMode),
    (task, crash): (&Task, bool),
) -> Result<ResumedTask> {
    let name = task.name.to_string();
    let open_question = store.latest_recap(task.id)?.and_then(|recap| {
        recap.body.lines().find_map(|line| {
            line.strip_prefix("- ask this again after the resume: ")
                .map(str::to_owned)
        })
    });
    let dir = env.task_dir(task)?;
    if !dir.is_dir() {
        store.transition(task.id, &Trigger::Resume { machine }, env.actor)?;
        store.transition(task.id, &Trigger::LaunchFailed, env.actor)?;
        return Ok(ResumedTask {
            name,
            outcome: TaskOutcome::Failed {
                error: format!("the folder {} is gone", dir.display()),
            },
            open_question,
        });
    }
    if let Some(reason) = place::refused(store, env, task) {
        return Ok(ResumedTask {
            name,
            outcome: TaskOutcome::Skipped { reason },
            open_question,
        });
    }
    store.transition(task.id, &Trigger::Resume { machine }, env.actor)?;
    store.supersede_dead_session_asks_of(task.id, env.actor)?;
    let mode = parked_mode(opts, store.session_of(task.id)?.as_ref());
    end_earlier_sessions(store, env, task.id)?;
    let prepared =
        ensure_handoff(store, env, task, crash).and_then(|()| session_for(store, env, task));
    let (session_id, fresh_reason) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            store.append_event(
                env.actor,
                Some(task.id),
                None,
                "launch-error",
                &super::launch::launch_error_data(&error),
            )?;
            store.transition(task.id, &Trigger::LaunchFailed, env.actor)?;
            return Ok(ResumedTask {
                name,
                outcome: TaskOutcome::Failed {
                    error: format!("{error:#}"),
                },
                open_question,
            });
        }
    };
    if let Some(mode) = mode {
        store.set_session_mode(&session_id, mode, env.actor)?;
    }
    let flags: &[&str] = if crash {
        &["--fresh", "--crash"]
    } else {
        &["--fresh"]
    };
    let opened = open_or_retry(store, env, task, &dir, (&session_id, flags));
    Ok(match opened {
        Ok(surface) => ResumedTask {
            name,
            outcome: TaskOutcome::Fresh {
                surface,
                reason: fresh_reason,
            },
            open_question,
        },
        Err(error) => {
            store.session_ended(&session_id, None)?;
            store.append_event(
                env.actor,
                Some(task.id),
                Some(&session_id),
                "launch-error",
                &super::launch::launch_error_data(&error),
            )?;
            store.transition(task.id, &Trigger::LaunchFailed, env.actor)?;
            ResumedTask {
                name,
                outcome: TaskOutcome::Failed {
                    error: format!("{error:#}"),
                },
                open_question,
            }
        }
    })
}

/// Opens the pane, and once more when the first try failed, unless a launcher of the task already runs: the host may
/// have made the pane though it answered with an error, and a second pane would start a second worker.
fn open_or_retry(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    dir: &Path,
    (session_id, flags): (&str, &[&str]),
) -> Result<String> {
    let first = match open_pane(store, env, task, dir, session_id, flags) {
        Ok(surface) => return Ok(surface),
        Err(first) => first,
    };
    if let Some(running) = super::launch::running_other_session(env.home, store, task.id, 0)? {
        store.append_event(
            env.actor,
            Some(task.id),
            Some(session_id),
            "resume-retry-skipped",
            &serde_json::json!({ "error": format!("{first:#}"), "running_session": running.id }),
        )?;
        return Ok(running.host_surface.unwrap_or_default());
    }
    store.append_event(
        env.actor,
        Some(task.id),
        Some(session_id),
        "resume-retry",
        &serde_json::json!({ "error": format!("{first:#}") }),
    )?;
    open_pane(store, env, task, dir, session_id, flags)
}

/// Ends the processes of every earlier session of the task that still run as themselves, so the new session is the
/// task's only worker and the handoff reads the branch after the last of them stopped committing; logs
/// `earlier-session-ended` for each.
fn end_earlier_sessions(store: &Store, env: &Env<'_>, task: headwork_store::TaskId) -> Result<()> {
    for earlier in store.sessions_of_task(task)? {
        if !super::session_procs::any_runs(env.home, &earlier) {
            continue;
        }
        let ended = super::session_procs::end_all(env.home, &earlier)?;
        ended.log(store, env.actor, Some(task), &earlier.id)?;
        store.append_event(
            env.actor,
            Some(task),
            Some(&earlier.id),
            "earlier-session-ended",
            &serde_json::json!({ "ended": ended.any }),
        )?;
    }
    Ok(())
}

/// Makes sure the file the new session reads holds what the old one knew. A park wrote it; after a crash (or when it is
/// missing) it is built now from the task's newest recap and the facts the store and the worktree still hold.
fn ensure_handoff(store: &Store, env: &Env<'_>, task: &Task, crash: bool) -> Result<()> {
    if !crash && env.home.handoff_path(&task.name).is_file() {
        return Ok(());
    }
    let own = store
        .latest_recap_of_kind(task.id, RecapKind::Session)?
        .map(|recap| {
            format!(
                "(written by the session before the restart, at {})

{}",
                recap.created_at, recap.body
            )
        });
    let facts = super::recap::mechanical(
        store,
        env,
        task,
        if crash {
            "resumed after a crash"
        } else {
            "resumed with no recap on file"
        },
    )?;
    super::recap::write_handoff(env, task, own.as_deref(), &facts)?;
    Ok(())
}

fn open_pane(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    dir: &Path,
    session: &str,
    flags: &[&str],
) -> Result<String> {
    let main = env.main_path(task)?;
    super::trust::before_start(store, env, task)?;
    let (workspace, fresh) = place::workspace_for(store, env, task, &main)?;
    let mut argv = vec![
        env.exe.display().to_string(),
        "launch".to_owned(),
        "--task".to_owned(),
        task.id.to_string(),
    ];
    argv.extend(flags.iter().map(|flag| (*flag).to_owned()));
    argv.extend(["--home".to_owned(), env.home.root().display().to_string()]);
    place::open(
        store,
        env,
        &Opening {
            task,
            session,
            workspace: &workspace,
            fresh,
            dir,
            argv: &argv,
        },
    )
}

/// Starts the parked jobs again, leaving those stopped on purpose, and returns both lists.
fn restart_jobs(store: &mut Store, env: &Env<'_>) -> Result<(Vec<RestartedJob>, Vec<StoppedJob>)> {
    let (stopped, parked): (Vec<_>, Vec<_>) = store
        .jobs_in(JobState::Parked, None)?
        .into_iter()
        .partition(|job| job.park_cause == Some(ParkCause::Stopped));
    let parked = parked.into_iter().filter(|job| job.restart).collect();
    let restarted = jobs::restart_parked(store, parked, &env.shell(), env.actor)?
        .into_iter()
        .map(|(job, outcome)| RestartedJob {
            label: job.label,
            outcome,
        })
        .collect();
    let stopped = stopped
        .into_iter()
        .map(|job| StoppedJob {
            id: job.id,
            label: job.label,
        })
        .collect();
    Ok((restarted, stopped))
}

fn write_summary(
    store: &Store,
    env: &Env<'_>,
    park: Option<i64>,
    was_parked: bool,
    tasks: &[ResumedTask],
    jobs: &[RestartedJob],
    stopped: &[StoppedJob],
) -> Result<PathBuf> {
    let dir = env.home.recaps_dir();
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let file = park.map_or_else(
        || format!("crash-{}.md", chrono_free_stamp()),
        |id| format!("park-{id}.md"),
    );
    let path = dir.join(file);
    let mut text = String::new();
    let cause = if was_parked {
        "a park"
    } else {
        "a crash or a stop without a park"
    };
    let _ = writeln!(text, "# Resume after {cause}\n");
    text.push_str(&super::digest::section(store, env.config));
    let _ = writeln!(text, "## Sessions\n");
    if tasks.is_empty() {
        text.push_str("none were parked or interrupted\n");
    }
    for task in tasks {
        let line = match &task.outcome {
            TaskOutcome::Fresh { surface, reason } => {
                format!("new session in pane {surface} from its brief and recap: {reason}")
            }
            TaskOutcome::Skipped { reason } => format!("not resumed: {reason}"),
            TaskOutcome::Failed { error } => format!("could not be resumed: {error}"),
            TaskOutcome::Dropped { reason } => format!("dropped, not resumed: {reason}"),
        };
        let _ = writeln!(text, "- {}: {line}", task.name);
        if let Some(question) = &task.open_question {
            let _ = writeln!(text, "  - waits on the user: {question}");
        }
    }
    let _ = writeln!(text, "\n## Jobs\n");
    if jobs.is_empty() {
        text.push_str("none were restarted\n");
    }
    for job in jobs {
        let _ = writeln!(text, "- {}: {}", job.label, job.outcome);
    }
    for job in stopped {
        let _ = writeln!(
            text,
            "- {} (job {}): {}",
            job.label,
            job.id,
            jobs::STOPPED_ON_PURPOSE
        );
    }
    let lost: Vec<String> = store
        .jobs_in(JobState::Failed, None)?
        .into_iter()
        .chain(store.jobs_in(JobState::Running, None)?)
        .filter_map(|job| job.note.map(|note| format!("- {}: {note}", job.label)))
        .collect();
    if !lost.is_empty() {
        let _ = writeln!(text, "\n## Lost or left behind\n");
        for line in lost {
            let _ = writeln!(text, "{line}");
        }
    }
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

fn chrono_free_stamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Why every resumed session is a new one.
pub const FRESH_REASON: &str =
    "a resume always opens a new session so its context is fresh; the recap carries what it knew";

/// The new session a task comes back as, and why it is new.
fn session_for(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<(String, String)> {
    let id = uuid::Uuid::new_v4().to_string();
    store.record_session(
        &NewSession {
            id: id.clone(),
            task_id: Some(task.id),
            role: Role::Worker,
            rc_name: super::title::shown_of(store, task)?,
            host: "zellij".to_owned(),
            host_workspace: None,
            host_surface: None,
        },
        env.actor,
    )?;
    Ok((id, FRESH_REASON.to_owned()))
}

/// Whether a resume started now would close the host surface `surface`.
///
/// It does when the surface runs a session the resume brings back, such as a session the host restored outside
/// headwork that runs the resume itself. Such a resume must run detached, or closing that surface ends it halfway.
///
/// # Errors
///
/// Fails when the store fails.
pub fn would_close(store: &Store, env: &Env<'_>, surface: &str) -> Result<bool> {
    let ids = resumed_sessions(store)?;
    let Ok(states) = env.host.surface_states() else {
        return Ok(false);
    };
    Ok(states.into_iter().any(|state| {
        state.surface.as_str() == surface && state.session_id.is_some_and(|id| ids.contains(&id))
    }))
}

pub use headwork_core::config::SURFACE_VARS;

/// The surface this process runs in, as whichever terminal host started it tells it, or `None` outside any pane.
#[must_use]
pub fn own_surface() -> Option<String> {
    surface_from_env(|name| std::env::var(name).ok())
}

/// Starts `headwork resume` again as a detached process with no surface of its own, so it outlives the surface it was
/// started in when it closes that surface. Returns its process id.
///
/// # Errors
///
/// Fails when the process does not start or the store fails.
pub fn start_detached(
    store: &Store,
    env: &Env<'_>,
    logon: bool,
    wait_for_host: Duration,
) -> Result<u32> {
    let mut process = std::process::Command::new(env.exe);
    process.arg("resume");
    if logon {
        process.arg("--logon");
    }
    if store.despite_pause() {
        process.arg("--despite-pause");
    }
    process
        .args(["--wait", &wait_for_host.as_secs().to_string()])
        .arg("--home")
        .arg(env.home.root())
        .current_dir(env.home.root());
    for var in SURFACE_VARS {
        process.env_remove(var);
    }
    let (pid, _) = headwork_adapters::proc::spawn_detached(&mut process)?;
    store.append_event(
        env.actor,
        None,
        None,
        "detached",
        &serde_json::json!({ "command": "resume", "pid": pid, "reason": "it closes the surface it was started in" }),
    )?;
    Ok(pid)
}

/// The Claude sessions a resume brings back: those of the parked and interrupted tasks.
fn resumed_sessions(store: &Store) -> Result<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    for state in [TaskState::Parked, TaskState::Interrupted] {
        for id in store.tasks_in(state)? {
            ids.extend(store.session_of(id)?.map(|session| session.id));
        }
    }
    Ok(ids)
}

/// Closes the panes the host restored by itself for sessions that are about to be resumed here, so no conversation
/// runs twice. After a reboot the host may reopen each Claude pane with a plain `claude --resume <id>`.
///
/// That `claude` runs outside headwork, so no pid of it is known: every restored pane first gets the
/// [`ExitMode::Outside`] ladder in one pass, and its `claude` counts as gone once the host no longer shows the session
/// in that pane (a host that stops answering counts as showing it). Only then are the panes closed, which ends a
/// `claude` that stayed.
fn close_restored_panes(store: &Store, env: &Env<'_>) -> Result<()> {
    let ids = resumed_sessions(store)?;
    let states = match env.host.surface_states() {
        Ok(states) => states,
        Err(error) => {
            store.append_event(
                env.actor,
                None,
                None,
                "restored-panes-unchecked",
                &serde_json::json!({ "error": error.to_string() }),
            )?;
            return Ok(());
        }
    };
    let unread = env.host.unread_sessions().unwrap_or_default();
    if !unread.is_empty() {
        store.append_event(
            env.actor,
            None,
            None,
            "restored-panes-unchecked",
            &serde_json::json!({ "sessions": unread }),
        )?;
    }
    let restored: Vec<(String, SurfaceId)> = states
        .into_iter()
        .filter_map(|state| {
            state
                .session_id
                .filter(|id| ids.contains(id))
                .map(|id| (id, state.surface))
        })
        .collect();
    let targets: Vec<ExitTarget<'_>> = restored
        .iter()
        .map(|(session, surface)| ExitTarget {
            task: None,
            session: session.clone(),
            surface: surface.clone(),
            gone: Box::new(move || !shows(env, surface, session)),
        })
        .collect();
    let asked = super::exit::ask(store, env, ExitMode::Outside, &targets)?;
    for ((session, surface), outcome) in restored.iter().zip(asked) {
        let closed = env.host.close_surface(surface);
        store.append_event(
            env.actor,
            None,
            Some(session),
            "restored-pane-closed",
            &serde_json::json!({
                "surface": surface,
                "exited": outcome.left(),
                "error": closed.err().map(|error| error.to_string()),
            }),
        )?;
    }
    Ok(())
}

/// Whether the host still shows the Claude session `session` in `surface`; a host that does not answer, or a session
/// of the host whose state is unknown, counts as showing it.
fn shows(env: &Env<'_>, surface: &SurfaceId, session: &str) -> bool {
    env.host.ensure_reachable(surface).is_err()
        || env.host.surface_states().map_or(true, |states| {
            states.iter().any(|state| {
                &state.surface == surface && state.session_id.as_deref() == Some(session)
            })
        })
}

/// The line a resume under a dispatch pause prints for what it left alone.
fn left_by_pause(store: &Store) -> Result<String> {
    let waiting = store.dispatch_waiting()?;
    Ok(format!(
        "dispatch is paused: interrupted tasks, the respawn of lost items, the queue and the runners were left alone \
         ({} queued, {} go-marked waiting); `headwork dispatch resume` starts the queue and the items; an interrupted task \
         comes back with `headwork resume --despite-pause`, and an item whose task was lost stays blocked until you unblock it",
        waiting.queued, waiting.go_marked
    ))
}
