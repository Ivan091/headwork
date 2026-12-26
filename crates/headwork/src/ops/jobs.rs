//! The jobs registry (design sections 3.3 and 6.1): long-running processes a session registered, so a park can stop
//! them cleanly and a resume can run them again.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use headwork_adapters::gate::Claim;
use headwork_adapters::proc::{self, Liveness};
use headwork_core::config::ParkPolicy;
use headwork_core::gate::{GateClass, Owner};
use headwork_core::{Actor, JobMove, JobState, ParkCause};
use headwork_store::{JobRow, LOST_NOTE_PREFIX, NewJob, Store, Task, TaskId};
use serde::Serialize;

use super::{Env, job_hold};
use crate::home::Home;

/// What the lists, the resume summary and the recap say about a job its session stopped on purpose.
pub const STOPPED_ON_PURPOSE: &str = "stopped on purpose, waiting for a start by hand";

/// How the note of a job begins when processes of it would not go.
const LEFT_RUNNING: &str = "still running after a stop: ";

/// How the note of a `stopping` job begins when its session's stop left processes of it running.
const LEFT_BY_SESSION: &str = "still running after its session's stop: ";

/// How the note of a `stopping` job begins when a park left processes of it running.
const LEFT_BY_PARK: &str = "still running after a park's stop: ";

/// Why a `stopping` job was being stopped, when a stop gave up on it.
#[must_use]
pub fn left_by(job: &JobRow) -> Option<ParkCause> {
    let note = job.note.as_deref()?;
    if job.state != JobState::Stopping {
        None
    } else if note.starts_with(LEFT_BY_SESSION) {
        Some(ParkCause::Stopped)
    } else {
        note.starts_with(LEFT_BY_PARK).then_some(ParkCause::Park)
    }
}

/// How long a stop waits for a job without a holder to be gone.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// How long a stop waits for a job's holder to leave: longer than it takes the holder to name what would not end.
const HOLDER_WAIT: Duration = job_hold::GIVE_UP_AFTER.saturating_add(Duration::from_secs(5));

/// What the names of a job's holder files begin with: its log, told apart from another job sharing the log by the id.
fn holder_files(job: &JobRow) -> PathBuf {
    PathBuf::from(format!("{}.{}", job.log_path, job.id))
}

/// The job's recorded pid while it still names the job's process.
fn live_root(job: &JobRow) -> Option<u32> {
    job.pid
        .filter(|_| liveness(job).is_some_and(|now| now.is_alive()))
}

/// A process of the job that still runs: its recorded pid, else one of those a stop that gave up named in its note.
fn living(job: &JobRow) -> Option<u32> {
    live_root(job).or_else(|| {
        left_by(job)?;
        let (_, named) = job.note.as_deref()?.split_once(": ")?;
        named.split(", ").find_map(|process| {
            let (image, pid) = process.rsplit_once(' ')?;
            let pid = pid.parse().ok()?;
            (proc::identify(pid)?.image == image).then_some(pid)
        })
    })
}

fn gone_within(wait: Duration, mut left: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + wait;
    while left() {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Ends every process of a job and waits until they are gone; returns the ones that would not go.
///
/// A job with a holder is asked to stop through it, which ends what no parent link reaches. Any other job ends as the
/// tree of its recorded pid.
fn end_all(job: &JobRow) -> Result<Option<String>> {
    let Some(root) = live_root(job) else {
        return Ok(None);
    };
    let files = holder_files(job);
    if job_hold::holder_pid(&files) == Some(root) {
        let request = job_hold::file(&files, "stop");
        std::fs::write(&request, "").with_context(|| format!("writing {}", request.display()))?;
        if gone_within(HOLDER_WAIT, || live_root(job).is_some()) {
            return Ok(None);
        }
        let named = std::fs::read_to_string(job_hold::file(&files, "left")).unwrap_or_default();
        return Ok(Some(if named.is_empty() {
            job_hold::names(&[root])
        } else {
            named
        }));
    }
    let tree = proc::tree_of(root);
    proc::kill_tree(root)?;
    let alive = || {
        tree.iter()
            .filter(|(pid, identity)| proc::liveness(*pid, Some(identity), &[]).is_alive())
            .map(|(pid, identity)| format!("{} {pid}", identity.image))
            .collect::<Vec<_>>()
    };
    gone_within(STOP_WAIT, || !alive().is_empty());
    let left = alive();
    Ok((!left.is_empty()).then(|| left.join(", ")))
}

/// Why `job` must not start: a process of an earlier run of it, or of a job with the same label and command line in
/// the same folder, still runs.
///
/// # Errors
///
/// Fails when the store fails.
pub fn blocker(store: &Store, job: &JobRow) -> Result<Option<String>> {
    let living: Vec<String> = store
        .open_jobs(None)?
        .into_iter()
        .filter(|other| {
            (&other.label, &other.argv, &other.cwd) == (&job.label, &job.argv, &job.cwd)
        })
        .filter_map(|other| Some(format!("job {}: process {}", other.id, living(&other)?)))
        .collect();
    Ok((!living.is_empty()).then(|| {
        format!(
            "job `{}` was not started, its earlier processes still run ({}); start it again once they are gone",
            job.label,
            living.join("; ")
        )
    }))
}

/// What a session says about a job it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    /// What it is, in a few words.
    pub label: String,
    /// The command line that starts it again.
    pub argv: Vec<String>,
    /// The folder it runs in; the task's folder when absent.
    pub cwd: Option<String>,
    /// Its process id.
    pub pid: Option<u32>,
    /// What a park does with it; the project's `jobs.<label>` or `rerun` when absent.
    pub park_policy: Option<ParkPolicy>,
    /// The file a `checkpoint` park waits on; the project's when absent.
    pub checkpoint_path: Option<String>,
    /// Resume starts it again; true when absent.
    pub restart: Option<bool>,
    /// The gate it runs under (`headwork gate run <class> --`); none when absent.
    pub gate: Option<GateClass>,
}

/// Registers a job of a task's session.
///
/// # Errors
///
/// Fails when the command line is empty, a `checkpoint` job names no checkpoint file, or the store fails.
pub fn register(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    session: &str,
    job: &Registration,
) -> Result<JobRow> {
    ensure!(
        !job.argv.is_empty(),
        "a job needs the command line that starts it"
    );
    ensure!(!job.label.trim().is_empty(), "a job needs a label");
    let configured = env.project(task)?.jobs.get(&job.label);
    let policy = job
        .park_policy
        .or_else(|| configured.map(|c| c.park_policy))
        .unwrap_or(ParkPolicy::Rerun);
    let checkpoint = job.checkpoint_path.clone().or_else(|| {
        configured
            .and_then(|c| c.checkpoint.clone())
            .filter(|path| !path.contains('{'))
    });
    ensure!(
        policy != ParkPolicy::Checkpoint || checkpoint.is_some(),
        "a `checkpoint` job needs the checkpoint file a park waits for; pass `checkpoint_path` (a configured path \
         with a `{{placeholder}}` cannot be used as it is)"
    );
    let cwd = match &job.cwd {
        Some(cwd) => cwd.clone(),
        None => super::slashed(&env.task_dir(task)?),
    };
    let log = env
        .home
        .jobs_dir()
        .join(format!("{}-{}.log", task.name, sanitize(&job.label)));
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let identity = job.pid.and_then(proc::identify);
    let id = store.register_job(
        &NewJob {
            task_id: Some(task.id),
            session_id: Some(session),
            project: task.project().as_str(),
            label: &job.label,
            park_policy: policy,
            argv: &job.argv,
            cwd: &cwd,
            pid: job.pid,
            identity: identity.as_ref(),
            checkpoint_path: checkpoint.as_deref(),
            gate: job.gate,
            restart: job.restart.unwrap_or(true),
            log_path: &super::slashed(&log),
        },
        env.actor,
    )?;
    store
        .job(id)?
        .with_context(|| format!("job {id} vanished after it was registered"))
}

/// What a registered job's gate came to: a warning when its process holds no slot and none could be taken for it.
///
/// Takes a free slot of the job's class for its pid when the pid neither holds one nor waits for one (a gate it runs
/// takes its slot in turn); the queue keeps its order. Nothing happens for a job without a gate or a pid.
#[must_use]
pub fn claim_gate(env: &Env<'_>, task: &Task, job: &JobRow) -> Option<String> {
    let (class, pid) = (job.gate?, job.pid?);
    let gates = &env.config.gates;
    let Some(dir) = super::gate::gate_dir(env.home, gates) else {
        return Some(format!(
            "job `{}` runs over the {class} gate: no slot folder",
            job.label
        ));
    };
    let owner = Owner {
        pid,
        native: true,
        class: Some(class),
        task: task.name.to_string(),
        task_id: Some(task.id.0),
        worktree: job.cwd.clone(),
        command: job.argv.join(" "),
        ..Owner::default()
    };
    let claimed = headwork_adapters::gate::Slots::new(dir).claim_for(
        class,
        gates.count(class),
        owner,
        &super::gate::local_now(),
        headwork_adapters::gate::epoch_now(),
    );
    match claimed {
        Ok(Claim::Taken(_) | Claim::Gated) => None,
        Ok(Claim::Busy) => Some(format!(
            "job `{}` runs over the {class} gate: none of its {} slots is free for it (taken, or wanted by waiters that \
             came first) and it holds none; start gated jobs with job_start",
            job.label,
            gates.count(class)
        )),
        Err(error) => Some(format!(
            "job `{}` runs over the {class} gate: {error}",
            job.label
        )),
    }
}

/// A job as `job_status` and `headwork jobs` show it: the row, and the class it waits for a slot of.
#[derive(Debug, Clone, Serialize)]
pub struct JobStatus {
    /// The registered job.
    #[serde(flatten)]
    pub job: JobRow,
    /// The class whose slot its process waits for now.
    pub waiting_for: Option<GateClass>,
    /// [`STOPPED_ON_PURPOSE`] for a job that waits for a start by its id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<&'static str>,
}

/// The jobs with what each running gated one waits for: a live waiter file of its pid in its class.
#[must_use]
pub fn statuses(home: &Home, config: &headwork_core::Config, jobs: Vec<JobRow>) -> Vec<JobStatus> {
    let gates = &config.gates;
    let slots = super::gate::gate_dir(home, gates).map(headwork_adapters::gate::Slots::new);
    let views: Vec<_> = slots
        .iter()
        .flat_map(|slots| {
            GateClass::ALL
                .iter()
                .filter(|class| jobs.iter().any(|job| job.gate == Some(**class)))
                .map(|&class| slots.read(class, gates.count(class)))
        })
        .collect();
    jobs.into_iter()
        .map(|job| {
            let waiting_for = job.gate.filter(|class| {
                job.state == JobState::Running
                    && views.iter().any(|view| {
                        view.class == *class
                            && view
                                .live_waiters()
                                .any(|waiter| Some(waiter.pid) == job.pid)
                    })
            });
            let held = (job.park_cause == Some(ParkCause::Stopped)).then_some(STOPPED_ON_PURPOSE);
            JobStatus {
                job,
                waiting_for,
                held,
            }
        })
        .collect()
}

/// The `headwork` program a gated job runs through: `HEADWORK_EXE`, else this program.
fn gate_exe() -> PathBuf {
    std::env::var_os("HEADWORK_EXE")
        .filter(|exe| !exe.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("headwork"))
}

/// A job log larger than this is rotated when its job starts.
pub const LOG_LIMIT_BYTES: u64 = 10 * 1024 * 1024;

/// How many rotated copies (`<log>.1` newest) of a job log are kept.
pub const LOG_KEEP: u32 = 5;

/// Rotates a log larger than `limit` bytes.
///
/// The log becomes `<log>.1`, older copies shift up and the one past `keep` is dropped.
/// Best effort: a file another process holds open stays where it is and the job appends to it.
pub fn rotate_log(log: &Path, limit: u64, keep: u32) {
    let large = std::fs::metadata(log).is_ok_and(|meta| meta.len() > limit);
    if !large || keep == 0 {
        return;
    }
    let numbered = |n: u32| {
        let mut name = log.as_os_str().to_owned();
        name.push(format!(".{n}"));
        PathBuf::from(name)
    };
    std::fs::remove_file(numbered(keep)).ok();
    for n in (1..keep).rev() {
        if numbered(n).exists() {
            std::fs::rename(numbered(n), numbered(n + 1)).ok();
        }
    }
    std::fs::rename(log, numbered(1)).ok();
}

fn sanitize(label: &str) -> String {
    label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Registers a job and starts it, detached, in its folder with its output in the job log.
///
/// # Errors
///
/// Fails as [`register`] and [`restart`] do; a job that does not start is recorded as failed.
pub fn start(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    session: &str,
    job: &Registration,
) -> Result<JobRow> {
    let row = register(
        store,
        env,
        task,
        session,
        &Registration {
            pid: None,
            ..job.clone()
        },
    )?;
    match restart(store, &row, &env.shell(), env.exe, env.actor) {
        Ok(_) => store
            .job(row.id)?
            .with_context(|| format!("job {} vanished after it started", row.id)),
        Err(error) => {
            let reason = format!("{error:#}");
            store.set_job_state(row.id, JobMove::Failed, Some(&reason), env.actor)?;
            Err(error)
        }
    }
}

/// What runs under a job's pid now, judged against the identity recorded with it; `None` for a job without a pid.
#[must_use]
pub fn liveness(job: &JobRow) -> Option<Liveness> {
    job.pid
        .map(|pid| proc::liveness(pid, job.identity.as_ref(), &job.argv))
}

/// Whether a task has a `running` job whose process is still alive (or has no process id to check).
///
/// # Errors
///
/// Fails when the store fails.
pub fn has_running_job(store: &Store, task: TaskId) -> Result<bool> {
    Ok(running_job_id(store, task)?.is_some())
}

/// The oldest job of a task recorded as running, or that a stop gave up on: a task with one is not done.
///
/// # Errors
///
/// Fails when the store fails.
pub fn not_over(store: &Store, task: TaskId) -> Result<Option<JobRow>> {
    Ok(unfinished(store, task)?
        .into_iter()
        .min_by_key(|job| job.id))
}

/// Whether an unfinished job still has a process, or has no process id to check.
fn runs(job: &JobRow) -> bool {
    liveness(job).is_none_or(|now| now.is_alive()) || living(job).is_some()
}

/// The jobs of a task that run, or that a stop gave up on.
fn unfinished(store: &Store, task: TaskId) -> Result<Vec<JobRow>> {
    let mut jobs = store.jobs_in(JobState::Running, Some(task))?;
    let stopping = store.jobs_in(JobState::Stopping, Some(task))?;
    jobs.extend(stopping.into_iter().filter(|job| left_by(job).is_some()));
    Ok(jobs)
}

/// The live `running` jobs of a task as `(any, any without a gate class)`.
///
/// # Errors
///
/// Fails when the store fails.
pub fn running_job_gates(store: &Store, task: TaskId) -> Result<(bool, bool)> {
    let jobs = unfinished(store, task)?;
    let mut live = jobs.iter().filter(|job| runs(job)).peekable();
    let any = live.peek().is_some();
    Ok((any, live.any(|job| job.gate.is_none())))
}

/// The id of the oldest `running` job of a task whose process is still alive (or has no process id to check).
///
/// # Errors
///
/// Fails when the store fails.
pub fn running_job_id(store: &Store, task: TaskId) -> Result<Option<i64>> {
    Ok(unfinished(store, task)?
        .iter()
        .find(|job| runs(job))
        .map(|job| job.id))
}

/// Settles every running job whose process is gone, or whose pid another program now holds.
///
/// A job whose process vanished after a `machine-loss` event logged since it started was killed with
/// the host, not finished. A restartable one (`restart`, policy `rerun` or `checkpoint`) becomes `parked` as
/// [`ParkCause::Lost`] with a `lost:` note, which [`restart_lost`] starts again; any other becomes `failed` with the
/// same note. Without such an event the job is `done`.
///
/// # Errors
///
/// Fails when the store fails.
pub fn refresh(store: &mut Store, actor: Actor) -> Result<Vec<JobRow>> {
    let refreshed = refresh_each(store, actor)?;
    match refreshed.errors.into_iter().next() {
        Some((_, error)) => Err(error),
        None => Ok(refreshed.alive),
    }
}

/// What one run of [`refresh_each`] found.
#[derive(Debug, Default)]
pub struct Refreshed {
    /// The open jobs that are not over.
    pub alive: Vec<JobRow>,
    /// The jobs that could not be settled, with why; the others were settled all the same.
    pub errors: Vec<(JobRow, anyhow::Error)>,
}

/// [`refresh`] for a caller that goes on past a job it cannot settle.
///
/// # Errors
///
/// Fails when the open jobs cannot be listed.
pub fn refresh_each(store: &mut Store, actor: Actor) -> Result<Refreshed> {
    let mut refreshed = Refreshed::default();
    for job in store.open_jobs(None)? {
        match settle_gone(store, &job, actor) {
            Ok(true) => {}
            Ok(false) => refreshed.alive.push(job),
            Err(error) => refreshed.errors.push((job, error)),
        }
    }
    Ok(refreshed)
}

/// Records every job a stop gave up on whose processes are gone now.
///
/// # Errors
///
/// Fails when the store fails.
pub fn settle_left(store: &mut Store, actor: Actor) -> Result<()> {
    for job in store.jobs_in(JobState::Stopping, None)? {
        settle_gone(store, &job, actor)?;
    }
    Ok(())
}

/// Records a job a stop gave up on, now that its processes are gone, as that stop asked. One a park stopped is
/// `parked` as lost, so a resume or the tick starts it again.
fn settle_stopped(store: &mut Store, job: &JobRow, cause: ParkCause, actor: Actor) -> Result<bool> {
    if living(job).is_some() {
        return Ok(false);
    }
    let (to, note) = if !job.restart {
        (JobMove::Done, "its last processes ended late".to_owned())
    } else if cause == ParkCause::Stopped {
        (
            JobMove::Parked(ParkCause::Stopped),
            "stopped by its session; its last processes ended late".to_owned(),
        )
    } else {
        (
            JobMove::Parked(ParkCause::Lost),
            format!("{LOST_NOTE_PREFIX}stopped by a park; its last processes ended late"),
        )
    };
    store.set_job_state(job.id, to, Some(&note), actor)?;
    Ok(true)
}

/// Settles `job` when it is recorded as running and its process is gone, or a stop gave up on it and it is gone now;
/// returns whether it did.
fn settle_gone(store: &mut Store, job: &JobRow, actor: Actor) -> Result<bool> {
    if let Some(cause) = left_by(job) {
        return settle_stopped(store, job, cause, actor);
    }
    if job.state != JobState::Running {
        return Ok(false);
    }
    let (Some(pid), Some(now)) = (job.pid, liveness(job)) else {
        return Ok(false);
    };
    if now.is_alive() {
        return Ok(false);
    }
    let ended = now.ended_note(pid).unwrap_or_default();
    if store.host_lost_since_job_start(job.id)? {
        let note = format!("{LOST_NOTE_PREFIX}{ended}; the host was lost while it ran");
        let state = if job.restart && job.park_policy != ParkPolicy::Finish {
            JobMove::Parked(ParkCause::Lost)
        } else {
            JobMove::Failed
        };
        store.set_job_state(job.id, state, Some(&note), actor)?;
    } else {
        store.set_job_state(job.id, JobMove::Done, Some(&ended), actor)?;
    }
    Ok(true)
}

/// Starts again every job a machine loss killed (see [`refresh`]), `checkpoint` jobs first, and returns each with what
/// happened. A job that cannot start is recorded `failed`.
///
/// The stored command line runs unchanged, so a delayed job (`sleep 14400; ...`) sleeps its full delay again; a job that
/// must keep its due time computes the sleep from an absolute time written into its command line.
///
/// # Errors
///
/// Fails when the store fails.
pub fn restart_lost(
    store: &mut Store,
    shell: &Path,
    exe: &Path,
    actor: Actor,
) -> Result<Vec<(JobRow, String)>> {
    let lost = store
        .jobs_in(JobState::Parked, None)?
        .into_iter()
        .filter(JobRow::is_lost)
        .filter(|job| {
            job.task_id.is_none_or(|task| {
                store
                    .task(task)
                    .is_ok_and(|task| task.state != headwork_core::TaskState::Interrupted)
            })
        })
        .collect();
    restart_parked(store, lost, shell, exe, actor)
}

/// How the outcome of a job that runs again begins.
pub(super) const STARTED_AGAIN: &str = "started again";

/// Starts the given parked jobs again, `checkpoint` jobs first.
///
/// Returns each with what happened. A job that cannot
/// start is recorded `failed`; a failure to record that is part of its outcome, so the other jobs are still reported.
///
/// A job whose earlier processes still run (see [`blocker`]) stays `parked` for the next resume, no longer as lost,
/// so the tick says it once.
///
/// # Errors
///
/// Fails when the store fails; a failure to record a failed start is part of that job's outcome.
pub fn restart_parked(
    store: &mut Store,
    mut jobs: Vec<JobRow>,
    shell: &Path,
    exe: &Path,
    actor: Actor,
) -> Result<Vec<(JobRow, String)>> {
    jobs.sort_by_key(|job| (job.park_policy != ParkPolicy::Checkpoint, job.id));
    let mut out = Vec::new();
    for job in jobs {
        if let Some(reason) = blocker(store, &job)? {
            let held = JobMove::Parked(ParkCause::Park);
            store.set_job_state(job.id, held, Some(&reason), actor)?;
            out.push((job, reason));
            continue;
        }
        let outcome = match restart(store, &job, shell, exe, actor) {
            Ok(pid) => format!("{STARTED_AGAIN} as process {pid}"),
            Err(error) => {
                let mut text = format!("could not start again: {error:#}");
                if let Err(recorded) =
                    store.set_job_state(job.id, JobMove::Failed, Some(&text), actor)
                {
                    text = format!("{text}; and could not record it: {recorded}");
                }
                text
            }
        };
        out.push((job, outcome));
    }
    Ok(out)
}

/// Records that running jobs survived a loss.
///
/// Every running job whose process still lives and for which a `machine-loss` event was
/// logged since it started gets `job-survived`: it survived that loss (event `job-survived`), so its later normal end is `done`.
///
/// # Errors
///
/// Fails when the store fails.
pub fn note_survivors(store: &mut Store, actor: Actor) -> Result<()> {
    for job in store.jobs_in(JobState::Running, None)? {
        if liveness(&job).is_some_and(|now| now.is_alive())
            && store.host_lost_since_job_start(job.id)?
        {
            store.append_event(
                actor,
                job.task_id,
                None,
                "job-survived",
                &serde_json::json!({ "job": job.id }),
            )?;
        }
    }
    Ok(())
}

/// Ends every process of a job, and never a program that took its pid over.
///
/// Returns what the job's note should say beyond the stop: that it had ended, another program holds the pid, or which
/// processes would not go.
///
/// # Errors
///
/// Fails when the processes cannot be ended.
pub fn end_process(job: &JobRow) -> Result<Option<String>> {
    let ended = job
        .pid
        .zip(liveness(job))
        .and_then(|(pid, now)| now.ended_note(pid));
    Ok(end_all(job)?
        .map(|left| format!("{LEFT_RUNNING}{left}"))
        .or(ended))
}

/// Ends every process of a running job and, once all are gone, records it as `parked` for `cause` (when it may
/// restart) or `done`.
///
/// Returns the processes that would not go, as words for the user; the job then stays `stopping` with them in its
/// note, and is recorded as asked for once they are gone (see [`refresh`]). A job already `parked` has no process: only its cause and
/// note change, so a stop by its session holds a job
/// a park parked. A job whose pid another program took over is recorded `done` and nothing is signalled: its own
/// process ended unseen, so there is nothing to park or restart.
///
/// # Errors
///
/// Fails when the job is already over (`done` or `failed`), a process cannot be ended or the store fails.
pub fn stop(
    store: &mut Store,
    job: &JobRow,
    cause: ParkCause,
    note: &str,
    actor: Actor,
) -> Result<Option<String>> {
    ensure!(
        !matches!(job.state, JobState::Done | JobState::Failed),
        "job {} (`{}`) is already over ({})",
        job.id,
        job.label,
        job.state
    );
    if left_by(job).is_some() && live_root(job).is_none() && living(job).is_some() {
        return Ok(job.note.clone());
    }
    if job.state != JobState::Parked
        && let (Some(pid), Some(now)) = (job.pid, liveness(job))
    {
        match now {
            Liveness::Alive => {
                store.set_job_state(job.id, JobMove::Stopping, None, actor)?;
                if let Some(left) = end_all(job)? {
                    let by = if cause == ParkCause::Stopped {
                        LEFT_BY_SESSION
                    } else {
                        LEFT_BY_PARK
                    };
                    let left = format!("{by}{left}");
                    store.set_job_state(job.id, JobMove::Stopping, Some(&left), actor)?;
                    return Ok(Some(left));
                }
            }
            Liveness::Reused { .. } => {
                let ended = now.ended_note(pid).unwrap_or_default();
                store.set_job_state(job.id, JobMove::Done, Some(&ended), actor)?;
                return Ok(None);
            }
            Liveness::Gone => {}
        }
    }
    let to = if job.restart {
        JobMove::Parked(cause)
    } else {
        JobMove::Done
    };
    store.set_job_state(job.id, to, Some(note), actor)?;
    Ok(None)
}

/// Starts a parked job again by its id, whatever parked it, with its stored command line, folder, log and gate.
///
/// # Errors
///
/// Fails when the job does not exist or is not `parked`, or as [`restart`] does; the job then stays parked with its
/// cause.
pub fn start_parked(store: &mut Store, env: &Env<'_>, id: i64) -> Result<JobRow> {
    let job = store
        .job(id)?
        .with_context(|| format!("no job with id {id}"))?;
    ensure!(
        job.state == JobState::Parked,
        "job {id} (`{}`) is {}: only a parked job starts by its id",
        job.label,
        job.state
    );
    restart(store, &job, &env.shell(), env.exe, env.actor)?;
    store
        .job(id)?
        .with_context(|| format!("job {id} vanished after it started"))
}

/// Marks an open job over without touching any process, for a job whose process ended unseen or was taken over.
///
/// # Errors
///
/// Fails when the job does not exist, the reason is empty, the job is already over, or the store fails.
pub fn forget(store: &mut Store, id: i64, reason: &str, actor: Actor) -> Result<JobRow> {
    ensure!(!reason.trim().is_empty(), "say why the job is forgotten");
    let job = store
        .job(id)?
        .with_context(|| format!("no job with id {id}"))?;
    ensure!(
        store.forget_job(id, reason.trim(), actor)?,
        "job {id} (`{}`) is already over ({})",
        job.label,
        job.state
    );
    store
        .job(id)?
        .with_context(|| format!("job {id} vanished after it was forgotten"))
}

/// Opens a job log for appending with write access, which programs built on MSYS (Git Bash) need to write to it.
///
/// Append-only handles, as `OpenOptions::append` makes them, silently lose the output of such programs.
fn open_log(path: &str) -> Result<std::fs::File> {
    use std::io::Seek;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {path}"))?;
    file.seek(std::io::SeekFrom::End(0))
        .with_context(|| format!("opening {path}"))?;
    Ok(file)
}

/// The program a job runs: the configured `shell` for a bare `bash` or `sh` or WSL's `bash`, else `program` as given.
///
/// A bare `bash` makes Windows start WSL's `bash.exe` from `System32`, with another file system and no Git Bash tools.
#[must_use]
pub fn program_for(program: &str, shell: &Path) -> PathBuf {
    let path = Path::new(program);
    let bare_shell = headwork_adapters::shell::is_bare(path)
        && matches!(program, "bash" | "sh" | "bash.exe" | "sh.exe");
    if bare_shell || headwork_adapters::shell::is_wsl_bash(path) {
        shell.to_path_buf()
    } else {
        path.to_path_buf()
    }
}

/// The process that runs a job: the program itself, or `headwork gate run <class> -- <program>` for a gated job.
///
/// Either way the job does not see `MSYS2_ARG_CONV_EXCL`, which a pane of an older Zellij server may carry.
fn job_command(
    job: &JobRow,
    program: &str,
    args: &[String],
    shell: &Path,
    holder: Option<&Path>,
) -> Command {
    let mut command = holder.map_or_else(
        || job_process(job, program, args, shell),
        |exe| held_process(job, program, args, shell, exe),
    );
    command.env_remove(headwork_adapters::host::zellij::MSYS2_ARG_CONV_VAR);
    command
}

/// `headwork job hold`, which runs the job as [`job_process`] would and holds everything it starts.
fn held_process(job: &JobRow, program: &str, args: &[String], shell: &Path, exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .args(["job", "hold", "--files"])
        .arg(holder_files(job));
    if let Some(class) = job.gate {
        command.args(["--gate", class.as_str(), "--", program]);
        if let Some(task) = job.task_id {
            command.env(headwork_adapters::runtime::ENV_TASK, task.0.to_string());
        }
    } else {
        command.arg("--").arg(program_for(program, shell));
    }
    command.args(args);
    command
}

fn job_process(job: &JobRow, program: &str, args: &[String], shell: &Path) -> Command {
    let Some(class) = job.gate else {
        let mut command = Command::new(program_for(program, shell));
        command.args(args);
        return command;
    };
    let mut command = Command::new(gate_exe());
    command
        .args(["gate", "run", class.as_str(), "--", program])
        .args(args);
    if let Some(task) = job.task_id {
        command.env(headwork_adapters::runtime::ENV_TASK, task.0.to_string());
    }
    command
}

/// Starts a parked job again with its stored command line, detached, appending to its log.
///
/// # Errors
///
/// Fails when the folder is gone, an earlier process of the job still runs (see [`blocker`]), the log cannot be
/// opened, or the program does not start.
///
/// On Windows the job runs under `exe job hold` when `exe` is a file.
pub fn restart(
    store: &mut Store,
    job: &JobRow,
    shell: &Path,
    exe: &Path,
    actor: Actor,
) -> Result<u32> {
    let Some((program, args)) = job.argv.split_first() else {
        bail!("job `{}` has no command line", job.label);
    };
    ensure!(
        Path::new(&job.cwd).is_dir(),
        "the folder {} of job `{}` is gone",
        job.cwd,
        job.label
    );
    if let Some(reason) = blocker(store, job)? {
        bail!(reason);
    }
    rotate_log(Path::new(&job.log_path), LOG_LIMIT_BYTES, LOG_KEEP);
    let log = open_log(&job.log_path)?;
    let err = log
        .try_clone()
        .with_context(|| format!("opening {}", job.log_path))?;
    let holder = (cfg!(windows) && exe.is_file()).then_some(exe);
    let mut command = job_command(job, program, args, shell, holder);
    command.current_dir(&job.cwd).stdin(Stdio::null());
    let (pid, _) = proc::spawn_detached_to(&mut command, log.into(), err.into())?;
    let identity = proc::identify(pid);
    store.set_job_pid(job.id, pid, identity.as_ref(), actor)?;
    Ok(pid)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::path::Path;

    use headwork_core::JobState;
    use headwork_core::config::ParkPolicy;
    use headwork_core::gate::GateClass;
    use headwork_store::{JobRow, TaskId};

    use super::{job_command, open_log, program_for, rotate_log};

    fn row(gate: Option<GateClass>) -> JobRow {
        JobRow {
            id: 1,
            task_id: Some(TaskId(7)),
            project: "demo".to_owned(),
            label: "render".to_owned(),
            park_policy: ParkPolicy::Rerun,
            argv: vec!["cargo".to_owned(), "test".to_owned()],
            cwd: ".".to_owned(),
            pid: None,
            identity: None,
            checkpoint_path: None,
            gate,
            heavy: gate.is_some(),
            restart: true,
            state: JobState::Running,
            park_cause: None,
            log_path: "log".to_owned(),
            started_at: String::new(),
            note: None,
        }
    }

    fn line(command: &std::process::Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_gated_job_runs_through_headwork_gate_run_and_an_ungated_one_directly() {
        let shell = Path::new("bash");
        let args = ["test".to_owned()];
        let gated = job_command(&row(Some(GateClass::Gpu)), "cargo", &args, shell, None);
        assert_eq!(line(&gated), ["gate", "run", "gpu", "--", "cargo", "test"]);
        let task = gated
            .get_envs()
            .find(|(key, _)| *key == "HEADWORK_TASK")
            .and_then(|(_, value)| value);
        assert_eq!(
            task.map(|v| v.to_string_lossy().into_owned()),
            Some("7".to_owned())
        );
        let plain = job_command(&row(None), "cargo", &args, shell, None);
        assert_eq!(plain.get_program(), "cargo");
        assert_eq!(line(&plain), ["test"]);
    }

    #[test]
    fn a_job_does_not_see_the_msys2_switch() {
        let shell = Path::new("bash");
        for gate in [None, Some(GateClass::Gpu)] {
            let command = job_command(&row(gate), "cargo", &[], shell, None);
            let setting = command
                .get_envs()
                .find(|(key, _)| *key == "MSYS2_ARG_CONV_EXCL");
            assert_eq!(
                setting,
                Some((std::ffi::OsStr::new("MSYS2_ARG_CONV_EXCL"), None))
            );
        }
    }

    #[test]
    fn a_bare_shell_becomes_the_configured_one() {
        let shell = Path::new("C:/Program Files/Git/bin/bash.exe");
        for bare in ["bash", "sh", "bash.exe", "C:/Windows/System32/bash.exe"] {
            assert_eq!(program_for(bare, shell), shell, "{bare}");
        }
        for other in ["cargo", "C:/Program Files/Git/usr/bin/bash.exe", "python"] {
            assert_eq!(program_for(other, shell), Path::new(other), "{other}");
        }
    }

    #[test]
    fn the_shell_of_a_job_writes_its_output_to_the_log() {
        let shell = headwork_adapters::shell::default_shell();
        let dir = crate::test_tmp::tempdir();
        let log = dir.path().join("job.log");
        let log_text = log.to_str().unwrap();
        let file = open_log(log_text).unwrap();
        let err = file.try_clone().unwrap();
        let mut command = std::process::Command::new(program_for("bash", &shell));
        command.args(["-c", "echo out-line; echo err-line 1>&2"]);
        let (pid, _) =
            headwork_adapters::proc::spawn_detached_to(&mut command, file.into(), err.into())
                .unwrap();
        let mut text = String::new();
        for _ in 0..100 {
            text = std::fs::read_to_string(&log).unwrap();
            if text.contains("err-line") && !headwork_adapters::proc::is_alive(pid).unwrap() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(
            text.contains("out-line") && text.contains("err-line"),
            "log: {text:?}"
        );
    }

    #[test]
    fn the_log_is_opened_for_writing_and_appends() {
        use std::io::Write;
        let dir = crate::test_tmp::tempdir();
        let log = dir.path().join("job.log");
        std::fs::write(
            &log, "old
",
        )
        .unwrap();
        open_log(log.to_str().unwrap())
            .unwrap()
            .write_all(
                b"new
",
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "old
new
",
            "appended"
        );
    }

    #[test]
    fn a_large_log_rotates_and_the_oldest_copy_is_dropped() {
        let dir = crate::test_tmp::tempdir();
        let log = dir.path().join("job.log");
        std::fs::write(&log, "newest-content").unwrap();
        std::fs::write(dir.path().join("job.log.1"), "one").unwrap();
        std::fs::write(dir.path().join("job.log.2"), "two").unwrap();
        rotate_log(&log, 3, 2);
        assert!(!log.exists(), "the log moved aside");
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(read("job.log.1"), "newest-content", "newest copy");
        assert_eq!(read("job.log.2"), "one", "shifted copy");
        assert!(!dir.path().join("job.log.3").exists(), "none past keep");
    }

    #[test]
    fn a_small_log_stays() {
        let dir = crate::test_tmp::tempdir();
        let log = dir.path().join("job.log");
        std::fs::write(&log, "x").unwrap();
        rotate_log(&log, 10, 2);
        assert!(log.exists(), "under the limit");
    }
}
