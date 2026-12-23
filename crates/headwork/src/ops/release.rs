//! `release`: releases headwork from the newest commit of `master`, on the user's word, then updates this machine
//! (`docs/autoupdate.md`, "Releasing: `headwork release`").
//!
//! The decision is [`headwork_core::release::decide`]; this module gathers its facts through [`Workflows`], waits for the
//! gate, dispatches `release.yml`, follows the run to its end and tells the user how it went. The gate is Linux only; the
//! release run itself does the full Windows and macOS tests first, unless a green `full.yml` run of the commit exists. The repository is
//! [`Config::update_repo`]; the workflow and the branch are constants, so no caller chooses what is released.
//!
//! One release runs at a time on a machine, under `<home>/release.lock`, held from the first check until the update is
//! done. The desk, the console and headwork's workers start the command detached through the `release` tool ([`start`]),
//! which checks first whose word it runs on. The process may end with the session that started it: the release then
//! still finishes on GitHub, but the update and the notice are lost
//! (`docs/decisions/2026-12-22-release-on-the-users-word.md`).
//!
//! Events: `release-asked` (the tool started the command), `release-triggered` (the workflow was dispatched), then
//! `release-published`, `release-failed` or `release-unwatched`; `release-refused` when nothing was dispatched.

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_adapters::git::GitHostError;
use headwork_adapters::host::TerminalHost;
use headwork_adapters::workflows::Workflows;
use headwork_core::release::{self, Facts, Refusal, Released, Run, Step, short};
use headwork_core::{Actor, Config, FindingId};
use headwork_store::{EVENT_RELEASE_TRIGGERED, Store, TaskId};
use serde::Serialize;
use serde_json::{Value, json};

use super::home_lock::HomeLock;
use super::update::{Clock, LOCK_GRACE, Started, UpdateReport, UpdateStarter};
use crate::home::Home;

/// The lock one release holds while it runs.
pub const LOCK_FILE: &str = "release.lock";
/// How often GitHub is asked while the gate or the release runs.
pub const POLL_EVERY: Duration = Duration::from_secs(30);

const FIND_EVERY: Duration = Duration::from_secs(5);
const FIND_TRIES: u32 = 24;
const TAG_EVERY: Duration = Duration::from_secs(15);
const TAG_TRIES: u32 = 4;
const READ_FAILURES: u32 = 5;
const WATCH_FAILURES: u32 = 20;
/// How long a release run is followed. Its jobs in a row, each at its time limit and each waiting the 15 minutes after
/// which GitHub gives up on a runner, take about 165 minutes: 10 for the guard, 90 for the full tests, 10 for the
/// summary and the version, 45 for the build, 10 to publish.
const WATCH_LIMIT_MS: u64 = 3 * 60 * 60_000;
const RECORD_TRIES: u32 = 5;
const RECORD_EVERY: Duration = Duration::from_secs(5);

/// Whether a release runs on this machine now.
///
/// # Errors
///
/// Fails when the lock file cannot be opened.
pub fn is_running(home: &Home) -> Result<bool> {
    Ok(HomeLock::try_take(home, LOCK_FILE)?.is_none())
}

/// Everything a release acts with.
#[derive(Debug, Clone, Copy)]
pub struct ReleaseEnv<'a> {
    /// The home folder.
    pub home: &'a Home,
    /// The machine config.
    pub config: &'a Config,
    /// GitHub, or a fake.
    pub github: &'a dyn Workflows,
    /// Time.
    pub clock: &'a dyn Clock,
    /// The terminal host, for the notice of the result; `None` when there is none.
    pub host: Option<&'a dyn TerminalHost>,
    /// Who asked for the release: the actor and the `by` of its events.
    pub by: Actor,
    /// The worker's task that asked, when a worker did.
    pub task: Option<TaskId>,
}

/// What `release` was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseOptions {
    /// Print the decision and change nothing.
    pub dry_run: bool,
    /// Update this machine once the release is out.
    pub update: bool,
}

/// What `release` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum ReleaseReport {
    /// A dry run: what the command would do now.
    Planned {
        /// `dispatch`, `wait` or `refuse`.
        would: &'static str,
        /// The decision in words.
        detail: String,
        /// The newest commit of `master`.
        commit: String,
        /// The migration notes the release would carry; `None` when they could not be read.
        notes: Option<Vec<String>>,
    },
    /// Nothing was dispatched.
    Refused {
        /// The short reason word.
        reason: &'static str,
        /// The reason in words.
        detail: String,
        /// The run it is about.
        url: Option<String>,
    },
    /// The release is out.
    Published {
        /// Its tag; `None` when GitHub did not name it in time.
        tag: Option<String>,
        /// The run's page.
        url: String,
        /// The commit released.
        commit: String,
        /// The migration notes it carries; `None` when they could not be read.
        notes: Option<Vec<String>>,
        /// How the update of this machine went.
        update: Option<Updated>,
    },
    /// The release run ended without a release.
    Failed {
        /// The run's page.
        url: String,
        /// The job that failed it.
        job: Option<String>,
        /// Whether it failed only for want of a runner.
        no_runner: bool,
    },
    /// The release was dispatched, but the command lost sight of its run.
    Unwatched {
        /// The run's page, when the run was found.
        url: Option<String>,
        /// Why.
        reason: String,
    },
}

/// How the update after a release went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Updated {
    /// Whether it failed.
    pub failed: bool,
    /// What `headwork update` said.
    pub detail: String,
}

impl ReleaseReport {
    /// Whether the command should exit non-zero.
    #[must_use]
    pub const fn failed(&self) -> bool {
        match self {
            Self::Planned { .. } => false,
            Self::Published { update, .. } => match update {
                Some(updated) => updated.failed,
                None => false,
            },
            Self::Refused { .. } | Self::Failed { .. } | Self::Unwatched { .. } => true,
        }
    }
}

fn notes_text(notes: Option<&[String]>) -> String {
    match notes {
        None => "; its migration notes could not be read".to_owned(),
        Some([]) => String::new(),
        Some(notes) => format!("; migration notes: {}", notes.join(", ")),
    }
}

impl fmt::Display for ReleaseReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Planned { detail, notes, .. } => write!(
                f,
                "{detail}{} (dry run, nothing changed)",
                notes_text(notes.as_deref())
            ),
            Self::Refused { detail, .. } => write!(f, "no release: {detail}"),
            Self::Published {
                tag,
                url,
                commit,
                notes,
                update,
            } => {
                write!(
                    f,
                    "released {} from {}{}: {url}",
                    tag.as_deref().unwrap_or("headwork"),
                    short(commit),
                    notes_text(notes.as_deref())
                )?;
                update
                    .as_ref()
                    .map_or(Ok(()), |update| write!(f, "\nupdate: {}", update.detail))
            }
            Self::Failed {
                url,
                job,
                no_runner,
            } => {
                write!(f, "the release failed")?;
                if let Some(job) = job {
                    write!(f, " in {job}")?;
                }
                if *no_runner {
                    write!(f, " (no runner was available)")?;
                }
                write!(f, ": {url}")
            }
            Self::Unwatched { url, reason } => {
                write!(
                    f,
                    "the release was asked for, but its result is unknown: {reason}"
                )?;
                url.as_ref().map_or(Ok(()), |url| write!(f, ": {url}"))
            }
        }
    }
}

/// The checks passed: what goes out.
struct Cleared {
    head: String,
    newest: Option<Released>,
    known: Vec<i64>,
}

/// Runs one release. `say` gets a line for each thing the command starts to wait for; `update` is the ordinary
/// `headwork update`, called once when the release is out and `opts` asks for it.
///
/// # Errors
///
/// Fails over a sandbox home, without a repository to release, when a dry run cannot read GitHub, and when the lock or,
/// before the dispatch, the store cannot be used; the user is told ([`tell_error`]). A refusal, a failed release and a
/// failed update are reports, not errors. Once the workflow is dispatched nothing here fails: a record that cannot be
/// written is told and the release is followed on.
pub fn release(
    env: &ReleaseEnv<'_>,
    opts: ReleaseOptions,
    say: &mut dyn FnMut(&str),
    update: &mut dyn FnMut() -> Result<UpdateReport>,
) -> Result<ReleaseReport> {
    super::sandbox::refuse_outside(env.home, "a release")?;
    if opts.dry_run {
        return plan(env, repo_of(env.config)?);
    }
    run(env, opts, say, update)
        .inspect_err(|error| tell_error(env.home, env.host, env.by, env.task, error))
}

/// Tells the user that `headwork release` stopped on an error before it released anything.
///
/// It sends the notice, logs `release-refused` and raises the finding. The command runs detached, so its own output reaches nobody.
pub fn tell_error(
    home: &Home,
    host: Option<&dyn TerminalHost>,
    by: Actor,
    task: Option<TaskId>,
    error: &anyhow::Error,
) {
    if home.is_sandbox() {
        return;
    }
    let detail = format!("the command failed: {error:#}");
    if let Some(host) = host {
        drop(host.notify(&format!("headwork: no release: {detail}")));
    }
    let data = json!({ "by": by.as_str(), "reason": "error", "detail": detail });
    drop(home.open_store().and_then(|mut store| {
        store.append_event(by, task, None, "release-refused", &data)?;
        raise(&mut store, by, &detail, &data)
    }));
}

fn run(
    env: &ReleaseEnv<'_>,
    opts: ReleaseOptions,
    say: &mut dyn FnMut(&str),
    update: &mut dyn FnMut() -> Result<UpdateReport>,
) -> Result<ReleaseReport> {
    let repo = repo_of(env.config)?;
    let Some(_lock) = HomeLock::take_waiting(env.home, LOCK_FILE, LOCK_GRACE)? else {
        return Ok(refuse(env, &Refusal::Busy));
    };
    let cleared = match clear(env, repo, say) {
        Ok(cleared) => cleared,
        Err(refusal) => return Ok(refuse(env, &refusal)),
    };
    drop(env.home.open_store()?);
    let notes = notes_of(env, repo, &cleared.head, cleared.newest.as_ref());
    say(&format!(
        "releasing {}{}",
        short(&cleared.head),
        notes_text(notes.as_deref())
    ));
    let sent = env.github.dispatch(repo);
    let found = find_run(env, repo, &cleared);
    if let (Err(error), Ok(None)) = (&sent, &found) {
        let error = error.to_string();
        return Ok(refuse(env, &Refusal::NotDispatched { error }));
    }
    let run = found.as_ref().ok().and_then(Option::as_ref);
    log(
        env,
        EVENT_RELEASE_TRIGGERED,
        &json!({
            "by": env.by.as_str(),
            "commit": run.map_or(&cleared.head, |run| &run.head_sha),
            "run": run.map(|run| run.id),
            "url": run.map(|run| &run.url),
            "notes": notes,
        }),
    );
    let run = match found {
        Ok(Some(run)) => run,
        Ok(None) => {
            let reason = "its run did not show up on GitHub".to_owned();
            return Ok(unwatched(env, None, reason));
        }
        Err(error) => {
            let reason = format!("GitHub could not be read after the dispatch: {error}");
            return Ok(unwatched(env, None, reason));
        }
    };
    say(&format!("the release runs: {}", run.url));
    let ended = match watch(env, repo, run.id) {
        Ok(ended) => ended,
        Err(reason) => return Ok(unwatched(env, Some(run.url), reason)),
    };
    if !ended.succeeded() {
        return Ok(failed(env, repo, &ended));
    }
    let tag = tag_of(env, repo, &ended.head_sha);
    let mut report = ReleaseReport::Published {
        tag: tag.clone(),
        url: ended.url.clone(),
        commit: ended.head_sha.clone(),
        notes,
        update: None,
    };
    notify(env, &report.to_string());
    log(
        env,
        "release-published",
        &json!({ "tag": tag, "run": ended.id, "url": ended.url, "commit": ended.head_sha }),
    );
    clear_finding(env);
    if opts.update {
        say("updating this machine");
        let updated = run_update(env, update);
        if let ReleaseReport::Published { update, .. } = &mut report {
            *update = Some(updated);
        }
    }
    Ok(report)
}

/// Runs the update and tells the user when it leaves this machine on its old build: `headwork update` itself says
/// nothing of a first transient failure, and nobody reads this command's output.
fn run_update(env: &ReleaseEnv<'_>, update: &mut dyn FnMut() -> Result<UpdateReport>) -> Updated {
    let (failed, behind, detail) = match update() {
        Ok(done) => (
            done.failed(),
            done.failed()
                || matches!(
                    done,
                    UpdateReport::Waiting { .. } | UpdateReport::Skipped { .. }
                ),
            done.to_string(),
        ),
        Err(error) => (true, true, format!("it did not run: {error:#}")),
    };
    if behind {
        notify(
            env,
            &format!("the release is out, but this machine was not updated: {detail}"),
        );
    }
    Updated { failed, detail }
}

fn repo_of(config: &Config) -> Result<&str> {
    Ok(config
        .update_repo()
        .with_context(|| {
            format!(
                "[update] project `{}` is not configured with an allowed_repos entry to release",
                config.update.project
            )
        })?
        .as_str())
}

fn read(
    env: &ReleaseEnv<'_>,
    repo: &str,
    head: String,
    waited_ms: u64,
    head_waited_ms: u64,
) -> Result<Facts, GitHostError> {
    let newest = env.github.newest_release(repo)?;
    let releases = env.github.release_runs(repo)?;
    let gates = env.github.gate_runs(repo, &head)?;
    let red_jobs = release::red_gate(&gates)
        .map(|run| env.github.jobs(repo, run.id))
        .transpose()?
        .unwrap_or_default();
    Ok(Facts {
        head_now: env.github.head(repo)?,
        head,
        newest,
        gates,
        releases,
        red_jobs,
        waited_ms,
        head_waited_ms,
    })
}

fn notes_of(
    env: &ReleaseEnv<'_>,
    repo: &str,
    head: &str,
    newest: Option<&Released>,
) -> Option<Vec<String>> {
    env.github
        .added_notes(repo, newest.map(|newest| newest.tag.as_str()), head)
        .ok()
}

fn wait_text(commit: &str, run: Option<&str>) -> String {
    run.map_or_else(
        || format!("for a gate run of {} to appear", short(commit)),
        |url| format!("for the gate of {}: {url}", short(commit)),
    )
}

fn plan(env: &ReleaseEnv<'_>, repo: &str) -> Result<ReleaseReport> {
    let head = env.github.head(repo)?;
    let facts = read(env, repo, head, 0, 0)?;
    let commit = facts.head_now.clone();
    let (would, detail) = match release::decide(&facts) {
        Step::Dispatch => (
            "dispatch",
            format!("would release {} of {repo}", short(&commit)),
        ),
        Step::Wait { run } => (
            "wait",
            format!("would wait {}", wait_text(&commit, run.as_deref())),
        ),
        Step::Restart => (
            "wait",
            format!(
                "would start over: {} moved to {}",
                release::BRANCH,
                short(&commit)
            ),
        ),
        Step::Refuse(refusal) => ("refuse", format!("would refuse: {refusal}")),
    };
    Ok(ReleaseReport::Planned {
        would,
        detail,
        notes: notes_of(env, repo, &commit, facts.newest.as_ref()),
        commit,
    })
}

/// Reads GitHub until the release may go out or is refused, waiting for the gate in between. A read that fails is tried
/// again a few times: a dropped connection does not end an hour of waiting.
fn clear(env: &ReleaseEnv<'_>, repo: &str, say: &mut dyn FnMut(&str)) -> Result<Cleared, Refusal> {
    let started = env.clock.now_ms();
    let mut seen: Option<(String, u64)> = None;
    let mut said = String::new();
    let mut failures = 0;
    loop {
        let round = env.github.head(repo).and_then(|head| {
            let now = env.clock.now_ms();
            let since = match &seen {
                Some((known, since)) if *known == head => *since,
                _ => now,
            };
            seen = Some((head.clone(), since));
            read(
                env,
                repo,
                head,
                now.saturating_sub(started),
                now.saturating_sub(since),
            )
        });
        let facts = match round {
            Ok(facts) => facts,
            Err(error) => {
                failures += 1;
                if failures >= READ_FAILURES {
                    return Err(Refusal::Unreadable {
                        error: error.to_string(),
                    });
                }
                env.clock.sleep(POLL_EVERY);
                continue;
            }
        };
        failures = 0;
        match release::decide(&facts) {
            Step::Dispatch => {
                return Ok(Cleared {
                    head: facts.head,
                    newest: facts.newest,
                    known: facts.releases.iter().map(|run| run.id).collect(),
                });
            }
            Step::Refuse(refusal) => return Err(refusal),
            Step::Restart => {}
            Step::Wait { run } => {
                let text = format!("waiting {}", wait_text(&facts.head, run.as_deref()));
                if text != said {
                    say(&text);
                    said = text;
                }
                env.clock.sleep(POLL_EVERY);
            }
        }
    }
}

/// The run the dispatch created: the oldest release run that was not there before it. `None` when GitHub answered and
/// had none; the error when the last look got no answer.
fn find_run(
    env: &ReleaseEnv<'_>,
    repo: &str,
    cleared: &Cleared,
) -> Result<Option<Run>, GitHostError> {
    let mut last = Ok(None);
    for _ in 0..FIND_TRIES {
        last = env.github.release_runs(repo).map(|runs| {
            runs.into_iter()
                .filter(|run| !cleared.known.contains(&run.id))
                .min_by_key(|run| run.id)
        });
        if matches!(last, Ok(Some(_))) {
            break;
        }
        env.clock.sleep(FIND_EVERY);
    }
    last
}

/// Follows a run to its end; why it could not, when it could not.
fn watch(env: &ReleaseEnv<'_>, repo: &str, id: i64) -> Result<Run, String> {
    let started = env.clock.now_ms();
    let mut failures = 0;
    loop {
        match env.github.run(repo, id) {
            Ok(run) if run.is_over() => return Ok(run),
            Ok(_) => failures = 0,
            Err(error) => {
                failures += 1;
                if failures >= WATCH_FAILURES {
                    return Err(format!("GitHub could not be read: {error}"));
                }
            }
        }
        if env.clock.now_ms().saturating_sub(started) >= WATCH_LIMIT_MS {
            return Err(format!(
                "it still ran after {} hours",
                WATCH_LIMIT_MS / 3_600_000
            ));
        }
        env.clock.sleep(POLL_EVERY);
    }
}

fn tag_of(env: &ReleaseEnv<'_>, repo: &str, commit: &str) -> Option<String> {
    for _ in 0..TAG_TRIES {
        if let Ok(Some(newest)) = env.github.newest_release(repo)
            && newest.commit == commit
        {
            return Some(newest.tag);
        }
        env.clock.sleep(TAG_EVERY);
    }
    None
}

/// Writes to the store, trying again a few times: a busy store must not end the watch of a running release. What could
/// not be written is told.
fn record(env: &ReleaseEnv<'_>, what: &str, write: &dyn Fn(&mut Store) -> Result<()>) {
    let mut tries = 1;
    loop {
        let written = env
            .home
            .open_store()
            .and_then(|mut store| write(&mut store));
        match written {
            Ok(()) => return,
            Err(error) if tries >= RECORD_TRIES => {
                notify(env, &format!("`{what}` could not be written: {error:#}"));
                return;
            }
            Err(_) => {
                tries += 1;
                env.clock.sleep(RECORD_EVERY);
            }
        }
    }
}

fn log(env: &ReleaseEnv<'_>, kind: &str, data: &Value) {
    record(env, kind, &|store| {
        store.append_event(env.by, env.task, None, kind, data)?;
        Ok(())
    });
}

fn stand(env: &ReleaseEnv<'_>, key: &str, data: &Value) {
    record(env, FindingId::ReleaseFailed.as_str(), &|store| {
        raise(store, env.by, key, data)
    });
}

fn clear_finding(env: &ReleaseEnv<'_>) {
    record(env, FindingId::ReleaseFailed.as_str(), &|store| {
        store.resolve_findings(FindingId::ReleaseFailed, &[], env.by)?;
        Ok(())
    });
}

fn notify(env: &ReleaseEnv<'_>, text: &str) {
    if let Some(host) = env.host {
        drop(host.notify(&format!("headwork: {text}")));
    }
}

/// Raises the standing finding `release-failed` in place of an earlier one, as `update-failed` stands for an update.
/// `key` tells one failure from the next, since an open finding keeps its first detail.
fn raise(store: &mut Store, by: Actor, key: &str, data: &Value) -> Result<()> {
    let key = format!("release-failed:{key}");
    store.resolve_findings(FindingId::ReleaseFailed, std::slice::from_ref(&key), by)?;
    store.raise_finding(&key, FindingId::ReleaseFailed, None, data, by)?;
    Ok(())
}

fn refuse(env: &ReleaseEnv<'_>, refusal: &Refusal) -> ReleaseReport {
    let report = ReleaseReport::Refused {
        reason: refusal.reason(),
        detail: refusal.to_string(),
        url: refusal.url().map(str::to_owned),
    };
    let data = json!({
        "by": env.by.as_str(),
        "reason": refusal.reason(),
        "detail": refusal.to_string(),
        "url": refusal.url(),
    });
    notify(env, &report.to_string());
    log(env, "release-refused", &data);
    if refusal.is_problem() {
        stand(env, &refusal.to_string(), &data);
    } else if matches!(refusal, Refusal::NothingNew { .. }) {
        clear_finding(env);
    }
    report
}

fn failed(env: &ReleaseEnv<'_>, repo: &str, run: &Run) -> ReleaseReport {
    let jobs = env.github.jobs(repo, run.id).unwrap_or_default();
    let job = release::failed_job(&jobs).map(str::to_owned);
    let no_runner = release::lacked_runners(&jobs);
    let data = json!({
        "run": run.id,
        "url": run.url,
        "commit": run.head_sha,
        "conclusion": run.conclusion,
        "job": job,
        "no_runner": no_runner,
    });
    let report = ReleaseReport::Failed {
        url: run.url.clone(),
        job,
        no_runner,
    };
    notify(env, &report.to_string());
    log(env, "release-failed", &data);
    stand(env, &run.id.to_string(), &data);
    report
}

fn unwatched(env: &ReleaseEnv<'_>, url: Option<String>, reason: String) -> ReleaseReport {
    let data = json!({ "url": url, "reason": reason });
    let key = url
        .clone()
        .unwrap_or_else(|| format!("unwatched {}", env.clock.now_ms()));
    let report = ReleaseReport::Unwatched { url, reason };
    notify(env, &report.to_string());
    log(env, "release-unwatched", &data);
    stand(env, &key, &data);
    report
}

/// The arguments after `headwork` with which the `release` tool starts the command.
#[must_use]
pub fn command_args(by: Actor, task: Option<TaskId>, update: bool) -> Vec<String> {
    let mut args = vec![
        "release".to_owned(),
        "--by".to_owned(),
        by.as_str().to_owned(),
    ];
    if let Some(task) = task {
        args.push("--task".to_owned());
        args.push(task.0.to_string());
    }
    if !update {
        args.push("--no-update".to_owned());
    }
    args
}

/// Starts `headwork release` detached for the session kind `by`, a worker's with its `task`, and logs `release-asked`.
///
/// Whose word it runs on is the caller's check.
///
/// # Errors
///
/// Fails when the command does not start or the event cannot be logged.
pub fn start(
    store: &Store,
    via: &dyn UpdateStarter,
    by: Actor,
    task: Option<TaskId>,
    session: &str,
    update: bool,
) -> Result<Started> {
    let args = command_args(by, task, update);
    let started = via.start(&args);
    store.append_event(
        by,
        task,
        Some(session),
        "release-asked",
        &json!({
            "by": by.as_str(),
            "args": args,
            "pid": started.as_ref().ok().map(|started| started.pid),
            "note": started.as_ref().ok().and_then(|started| started.note.clone()),
            "error": started.as_ref().err().map(|error| format!("{error:#}")),
        }),
    )?;
    match started {
        Ok(started) => Ok(started),
        Err(error) => bail!("`headwork release` did not start: {error:#}"),
    }
}
