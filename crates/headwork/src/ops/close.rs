//! `close`: end a task's session, pane, process tree and worktree, and mark it `closed` only once each is verified
//! gone.
//!
//! The order is the one today's `close-child.sh` learned: everything else first, the pane (or the workspace it leaves
//! empty) next, ending the program last, because a worker usually closes itself from inside the pane being closed.
//! Under headwork a close first climbs the exit ladder ([`super::exit`]) in the session's pane, so `claude` leaves on
//! its own and archives its Remote Control session at claude.ai, and ends `claude`'s tree only when it has not left
//! after the last step. A self-close from the `headwork close` command runs inside the session's own tool call, so it
//! hands the ladder to a detached closer (`headwork self-exit`) that starts once the command is gone. When `claude`
//! exits with the task `closing`, the launcher starts a detached `headwork finish` that outlives the pane, and closes
//! its own pane as its last act. `finish` waits for the launcher to be gone, removes the worktree, verifies, and marks
//! the task `closed`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use headwork_adapters::git::GitHost;
use headwork_adapters::host::{SurfaceId, TerminalHost, WorkspaceId};
use headwork_adapters::proc;
use headwork_adapters::worktree::{BranchEnd, WorktreeError, Worktrees, delete_rest, retried};
use headwork_core::config::{REVIEW_KIND, TaskVars, WorktreeCommand};
use headwork_core::exit::ExitMode;
use headwork_core::guard::DEFAULT_BRANCHES;
use headwork_core::lifecycle::{
    CleanupFacts, CloseCause, CloseFacts, CloseGo, FinishFacts, MergeSource, PrEnd, Trigger,
    WorktreeEnd,
};
use headwork_core::removal::{RemovalDecision, RemovalFailure, classify, decide};
use headwork_core::{Actor, Config, JobMove, SessionState, TaskShape, TaskState};
use headwork_store::{
    RemovalAttempts, SessionRow, Store, StoreError, Task, TaskId, UsageTotal, WorktreeRow,
};
use serde::Serialize;

use super::close_steps::{CloseSteps, Step, running_step};
use super::hook::{Git, GitProbe};
use super::refusal::Refusal;
use super::session_procs;
use super::{Env, slashed};

/// How long a close from outside the session waits for the `claude` it ended and for the launcher to be gone.
const LAUNCHER_GRACE: Duration = Duration::from_secs(60);

/// How long the last checks wait for processes to vanish.
const PROCESS_GRACE: Duration = Duration::from_secs(10);

/// How long a finisher retries a held close claim: a child another thread forked while the claim was held shares the
/// lock until it starts its program, so a claim just released can still look held for a moment.
const CLAIM_WAIT: Duration = Duration::from_secs(2);

/// How long a close from outside the session waits for a finisher that already holds the claim, such as the one the
/// launcher starts once `claude` has left, before it reports the close as another finisher's.
const FINISHER_WAIT: Duration = Duration::from_secs(120);

/// Where a close ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CloseReport {
    /// `<project>-<slug>`.
    pub name: String,
    /// The task's state afterwards.
    pub state: TaskState,
    /// Why it is not `closed` yet, when it is not.
    pub pending: Option<String>,
    /// The tokens the task and its parts spent, once it is closed (`docs/usage.md`).
    pub usage: Option<UsageTotal>,
}

/// What a self-close reports: the session's launcher finishes the close once `claude` has left.
pub const LAUNCHER_FINISHES: &str = "the launcher finishes the close";

/// What a self-close from the `headwork close` command reports: a detached closer asks the session to exit once the
/// command is gone, and the launcher finishes the close.
pub const CLOSER_ASKS: &str = "a detached closer asks the session to exit once this command ends; the launcher finishes the close";

/// How long the detached closer waits for the self-closing command to be gone before it asks anyway.
pub const CLOSER_WAIT: Duration = Duration::from_secs(120);

/// How a self-close has its own session asked to exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnExit {
    /// The `headwork close` command runs inside the session's own tool call, and `/exit` waits behind that call: a
    /// detached closer climbs the ladder once the command is gone.
    Detached,
    /// The ladder runs here, in the caller's process. The MCP `done` asks during its own call, before its answer is
    /// written; the detached closer asks after the `headwork close` command is gone.
    Here,
}

impl CloseReport {
    /// Whether the close was left to the session's launcher, which runs in the very session that closed. Its caller is
    /// about to end with `claude` and must start nothing more, such as a queued task, that it could leave half done;
    /// the finisher runs the queue.
    #[must_use]
    pub fn left_to_launcher(&self) -> bool {
        matches!(
            self.pending.as_deref(),
            Some(LAUNCHER_FINISHES | CLOSER_ASKS)
        )
    }
}

/// Force-closes a task, as the user.
///
/// Every state that is not over goes to `closing` at once. `own_session` is the session the caller runs in, from
/// `HEADWORK_SESSION`: closing that session ends the caller, so the launcher finishes the close. A worker never
/// force-closes; it finishes its own task with [`close_own`].
///
/// # Errors
///
/// Fails when the store fails, the task cannot start closing, or the actor is a worker.
pub fn close(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    own_session: Option<&str>,
) -> Result<CloseReport> {
    super::sandbox::refuse_outside(env.home, "closing a task")?;
    if env.actor == Actor::Worker {
        return Err(Refusal::guard(
            "a worker does not force-close a task: finish your own task with `done` or `headwork close <your name>`, \
             and ask the user to close anything else",
        )
        .into());
    }
    close_with_git(
        store,
        env,
        super::git_host(env.home).as_ref(),
        id,
        own_session,
    )
}

/// [`close`] with the git host that answers the pull request lookup of a task closed from `interrupted` or `parked`.
///
/// # Errors
///
/// As [`close`].
pub fn close_with_git(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    own_session: Option<&str>,
) -> Result<CloseReport> {
    super::sandbox::refuse_outside(env.home, "closing a task")?;
    if env.actor == Actor::Worker {
        return Err(Refusal::guard(
            "a worker does not force-close a task: finish your own task with `done` or `headwork close <your name>`, \
             and ask the user to close anything else",
        )
        .into());
    }
    close_now(store, env, git, id, own_session)
}

/// What a drop and its close did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropReport {
    /// The task, as `<project>-<slug>`.
    pub task: String,
    /// Its parts, closed ones included.
    pub parts: Vec<String>,
    /// The parts this call dropped with the task, none when it was dropped already.
    pub dropped: Vec<String>,
    /// Where the close ended.
    pub close: CloseReport,
}

/// Drops a task with its parts, records the user's words as the `drop-reason`, and closes it.
///
/// A task already dropped (an earlier drop whose close failed) skips the drop and its second `drop-reason`, and goes
/// straight to the close, so a retry is not refused.
///
/// # Errors
///
/// Fails with the drop's refusal, or with the close's error with the note that the drop was committed.
pub fn drop_and_close(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    words: &str,
) -> Result<DropReport> {
    let names = |store: &Store, ids: &[TaskId]| -> Result<Vec<String>> {
        ids.iter()
            .map(|task| Ok(store.task(*task)?.name.to_string()))
            .collect()
    };
    let task = store.task(id)?;
    let parts = names(store, &store.parts(id)?)?;
    let dropped = if task.state == TaskState::Dropped {
        Vec::new()
    } else {
        let ids = store.drop_task(id, env.actor)?;
        store.append_event(
            env.actor,
            Some(id),
            None,
            "drop-reason",
            &serde_json::json!({ "user_words": words }),
        )?;
        names(store, &ids)?
    };
    let close = close(store, env, id, None).with_context(|| {
        format!(
            "{} (and its parts) was dropped, but closing it failed: press Close on the task",
            task.name
        )
    })?;
    Ok(DropReport {
        task: task.name.to_string(),
        parts,
        dropped,
        close,
    })
}

/// Closes a part its lead dropped, for the lead's `part_drop`: the one close a worker may run on another task.
///
/// # Errors
///
/// Fails when the task is not a part of `lead`, is not dropped, or the close fails.
pub fn close_dropped_part(
    store: &mut Store,
    env: &Env<'_>,
    lead: TaskId,
    part: TaskId,
) -> Result<CloseReport> {
    let task = store.task(part)?;
    if task.shape.parent() != Some(lead) {
        bail!("{} is not a part of this lead", task.name);
    }
    if task.state != TaskState::Dropped {
        bail!("{} is {}, not dropped", task.name, task.state);
    }
    close_now(store, env, super::git_host(env.home).as_ref(), part, None)
}

fn close_now(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    own_session: Option<&str>,
) -> Result<CloseReport> {
    super::sandbox::refuse_outside(env.home, "closing a task")?;
    let before = store.task(id)?;
    if before.shape.is_lead() {
        close_parts(store, env, id)?;
    }
    if !matches!(before.state, TaskState::Closing | TaskState::Closed) {
        super::recap::note(
            store,
            env,
            &before,
            headwork_core::RecapKind::Close,
            "closing",
        );
    }
    if matches!(before.state, TaskState::Interrupted | TaskState::Parked) {
        record_prs_before_close(store, env, git, &before)?;
    }
    begin_closing(store, env, id)?;
    end_closing(store, env, id, own_session, OwnExit::Detached)
}

/// Records the pull requests of a task closed from `interrupted` or `parked`, which no pass of its own watched, before
/// its worktree goes: a merged one on the checked-out branch then ends the backlog item `done`, not `task_lost`. A host
/// that cannot answer is logged and the close goes on.
fn record_prs_before_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
) -> Result<()> {
    if let Err(error) = super::prs::lookup(store, env, git, task) {
        store.append_event(
            env.actor,
            Some(task.id),
            None,
            "pr-lookup-failed",
            &serde_json::json!({ "error": format!("{error:#}") }),
        )?;
    }
    Ok(())
}

/// Closes every part of a lead that is not closing or closed yet, before the lead itself: a force-close of
/// a lead, and a lead's drop, end its parts first.
fn close_parts(store: &mut Store, env: &Env<'_>, lead: TaskId) -> Result<()> {
    for part in store.parts(lead)? {
        if !matches!(
            store.task(part)?.state,
            TaskState::Closing | TaskState::Closed
        ) {
            close(store, env, part, None)?;
        }
    }
    Ok(())
}

/// Finishes a task stuck in `closing` whose pull requests are all merged, or that was dropped and has none, and that
/// runs no job.
///
/// The close runs once more, and a worktree the remove command still refuses is recorded `kept` instead of blocking,
/// left on disk for `headwork clean` or the user, never deleted. A pane or a process that is still there keeps
/// refusing. Only the user forces.
///
/// # Errors
///
/// Fails, changing nothing, when the actor is a worker, the task is not `closing`, a pull request of it is not merged,
/// none is found and the task was not dropped, or a job of it runs; also when the store or the git host fails.
pub fn close_forced(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    caller_session: Option<&str>,
) -> Result<CloseReport> {
    super::sandbox::refuse_outside(env.home, "closing a task")?;
    if env.actor == Actor::Worker {
        return Err(Refusal::user_only("force-close a task", caller_session).into());
    }
    let task = store.task(id)?;
    if task.state != TaskState::Closing {
        return Err(Refusal::wrong_state(format!(
            "`force` is for a task stuck in closing; {} is {}: close it without `force`",
            task.name, task.state
        ))
        .into());
    }
    let found = super::prs::lookup(store, env, git, &task)?;
    if found.seen.is_empty() && !store.was_dropped(id)? {
        return Err(Refusal::wrong_state(format!(
            "`force` closes only a task whose pull requests are all merged, or a dropped one with none, and {} has none \
             and was not dropped: close it without `force`",
            task.name
        ))
        .into());
    }
    if let Some(pr) = found
        .seen
        .iter()
        .find(|pr| pr.state != headwork_adapters::git::PrState::Merged)
    {
        return Err(Refusal::wrong_state(format!(
            "`force` closes only a task whose pull requests are all merged; {} is {}",
            pr.url,
            pr.state.as_str()
        ))
        .into());
    }
    if let Some(job) = store
        .open_jobs(Some(id))?
        .iter()
        .find(|job| super::jobs::liveness(job).is_none_or(|now| now.is_alive()))
    {
        return Err(Refusal::wrong_state(format!(
            "`force` closes only a task with no live job; job {} (`{}`) still runs: stop it first",
            job.id, job.label
        ))
        .into());
    }
    store.append_event(
        env.actor,
        Some(id),
        None,
        "force-finish",
        &serde_json::json!({ "prs": found.seen.iter().map(|pr| pr.url.as_str()).collect::<Vec<_>>() }),
    )?;
    let Some(claim) = claim_close(env, id, CLAIM_WAIT)? else {
        let (pending, _) = another_finisher(env, id);
        return report(store, id, Some(pending));
    };
    finish_claimed(
        store,
        env,
        id,
        true,
        CloseSteps::new(claim, env.home.root(), id, None),
    )
}

/// Closes a worker's own task through the checked path.
///
/// A merged pull request moves it through `in_review` and
/// `merged` to `closing`, a task without one (or whose pull request was closed unmerged) finishes from `working`, and
/// a dropped task begins closing. Every step is checked before any is applied: an open pull request, an ask waiting
/// on the user, a running job or a missing report refuses the close and leaves the task as it was.
///
/// # Errors
///
/// Fails with the refusal when the task may not close yet, or when the store or the git host fails.
pub fn close_own(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    own_session: Option<&str>,
) -> Result<CloseReport> {
    super::sandbox::refuse_outside(env.home, "closing a task")?;
    begin_own_close(store, env, git, id)?;
    end_closing(store, env, id, own_session, OwnExit::Detached)
}

/// The checked half of [`close_own`]: moves the worker's own task to `closing`, or refuses and leaves it as it was.
/// A task already closing or closed is left alone.
///
/// # Errors
///
/// Fails with the refusal when the task may not close yet, or when the store or the git host fails.
pub fn begin_own_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
) -> Result<()> {
    begin_checked_close(store, env, git, id, CloseGoBy::Task, false)
}

/// The checked close of a finished task whose session ended by itself.
///
/// It goes from `interrupted` back to the state before it and on to `closing`, by the checks [`begin_own_close`] makes, all of
/// them before anything moves.
///
/// # Errors
///
/// Fails with the refusal, the task left `interrupted`, when it may not close; also when the store or the git host fails.
pub fn begin_ended_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
) -> Result<()> {
    let mut before = task.clone();
    before.state = headwork_core::lifecycle::resume_target(task.state_before_park);
    before.state_before_park = None;
    own_steps(store, env, git, &before, CloseGoBy::Task, false)?;
    store.transition(task.id, &Trigger::CloseEnded, env.actor)?;
    begin_own_close(store, env, git, task.id)
}

/// Like [`begin_own_close`] for a `done` with outcome `partial`.
///
/// When an item of the task is blocked with reason `event`, an open pull request stays open and does not refuse the close.
///
/// # Errors
///
/// Fails with the refusal when the task may not close yet, or when the store or the git host fails.
pub fn begin_own_close_partial(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
) -> Result<()> {
    let parked = store.backlog_items_of_task(id)?.iter().any(|item| {
        item.draft
            .status
            .block()
            .is_some_and(|block| block.reason == headwork_core::backlog::BlockReason::Event)
    });
    begin_checked_close(store, env, git, id, CloseGoBy::Task, parked)
}

/// Where the go to close a lead comes from in a checked close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseGoBy {
    /// The task's own `Close` ask and close mode decide, as for a worker closing itself.
    Task,
    /// The user's close is the go itself, as when the user releases a standing session.
    User,
}

/// The checked close: moves the task to `closing` through the lifecycle's checks, or refuses and leaves it as it was.
///
/// A task already closing or closed is left alone; a `keep` task is refused, since only the user's release clears it. A
/// close that fails while another writer moves the task, as the tick does when it sees the pull request merged between
/// the lookup and the transitions, is checked once more against the new state.
///
/// # Errors
///
/// Fails with the refusal when the task may not close yet, or when the store or the git host fails.
pub fn begin_checked_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    go: CloseGoBy,
    leave_pr_open: bool,
) -> Result<()> {
    let seen = store.task(id)?.state;
    match checked_close(store, env, git, id, go, leave_pr_open) {
        Err(_) if store.task(id)?.state != seen => {
            checked_close(store, env, git, id, go, leave_pr_open)
        }
        closed => closed,
    }
}

fn checked_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    go: CloseGoBy,
    leave_pr_open: bool,
) -> Result<()> {
    let before = store.task(id)?;
    if matches!(before.state, TaskState::Closing | TaskState::Closed) {
        return Ok(());
    }
    let checked = if before.keep {
        Err(anyhow::Error::new(Refusal::guard(
            headwork_core::Refusal::KeepTask.to_string(),
        )))
    } else {
        own_steps(store, env, git, &before, go, leave_pr_open)
    };
    let steps = match checked {
        Ok(steps) => steps,
        Err(error) => {
            store.append_event(
                env.actor,
                Some(id),
                None,
                "close-refused",
                &serde_json::json!({ "state": before.state, "reason": format!("{error:#}") }),
            )?;
            return Err(error);
        }
    };
    super::review_loop::cancel_open(store, &before, env.actor)?;
    for trigger in &steps {
        store.transition(id, trigger, env.actor)?;
    }
    if steps
        .iter()
        .any(|trigger| matches!(trigger, Trigger::Finish(facts) if facts.pr == PrEnd::LeftOpen))
    {
        let prs: Vec<String> = store
            .recorded_prs(id)?
            .into_iter()
            .map(|pr| pr.url)
            .collect();
        store.append_event(
            env.actor,
            Some(id),
            None,
            "pr-left-open",
            &serde_json::json!({ "prs": prs }),
        )?;
    }
    drop(note_auto_close(store, env, &before));
    if steps
        .iter()
        .any(|trigger| matches!(trigger, Trigger::Merged { .. }))
    {
        drop(super::pr_items::close_named_of_task(
            store, env, git, &before,
        ));
    }
    super::recap::note(
        store,
        env,
        &before,
        headwork_core::RecapKind::Close,
        "closing",
    );
    Ok(())
}

/// Whether the user's go to close is missing.
///
/// It is when the task is a lead, `[leads] ask_before_close` is on, no ask headed `Close` was answered with a go, and
/// either its close mode is `confirm` or it is `auto-when-clean` and the task is not clean (see [`is_clean`]). `merged`
/// says the task's pull request is merged.
///
/// # Errors
///
/// Fails when the store fails.
pub fn close_go(store: &Store, config: &Config, task: &Task, merged: bool) -> Result<CloseGo> {
    if !task.shape.is_lead() || store.close_go_given(task.id)? {
        return Ok(CloseGo::Clear);
    }
    if config.leads.asks_before_close(task.close) {
        return Ok(CloseGo::Awaiting);
    }
    if config.leads.closes_when_clean(task.close) && !is_clean(store, task, merged)? {
        return Ok(CloseGo::Awaiting);
    }
    Ok(CloseGo::Clear)
}

/// Whether a task may close without the user's go.
///
/// Its pull request is merged (which the gate passed), its newest review, if one ever ran, is done or was cancelled (a planned
/// review that never started is moot once the merge happened), and no ask, job, part or open review is left. A task with no
/// recorded pull request, or none still open, is clean when its report went to some session and the same
/// holds. A `keep` task is never clean.
///
/// # Errors
///
/// Fails when the store fails.
pub fn is_clean(store: &Store, task: &Task, merged: bool) -> Result<bool> {
    let id = task.id;
    if task.keep
        || store.close_kept(id)?
        || store.review_plan_broken(id)?
        || store.has_waiting_ask(id)?
        || super::jobs::has_running_job(store, id)?
    {
        return Ok(false);
    }
    if !merged
        && (store
            .recorded_prs(id)?
            .iter()
            .any(|pr| pr.state == headwork_adapters::git::PrState::Open.as_str())
            || !store.report_sent(id)?)
    {
        return Ok(false);
    }
    if store.live_parts(id)? > 0 || store.open_review(id)?.is_some() {
        return Ok(false);
    }
    let reviews = store.reviews_of(id)?;
    Ok(reviews.last().is_none_or(|newest| {
        matches!(
            newest.state,
            headwork_core::ReviewState::Done | headwork_core::ReviewState::Cancelled
        )
    }))
}

/// Records that a task closed without the user's go, so the digest tells the user for a day.
///
/// The pull requests are the event's data. Nothing is recorded for a task that is no lead, was dropped, closes by another
/// mode, or had the user's go.
///
/// # Errors
///
/// Fails when the store fails.
pub fn note_auto_close(store: &Store, env: &Env<'_>, task: &Task) -> Result<()> {
    if !task.shape.is_lead()
        || task.state == TaskState::Dropped
        || !env.config.leads.closes_when_clean(task.close)
        || store.close_go_given(task.id)?
    {
        return Ok(());
    }
    let prs: Vec<String> = store
        .recorded_prs(task.id)?
        .into_iter()
        .map(|pr| pr.url)
        .collect();
    store.append_event(
        env.actor,
        Some(task.id),
        None,
        headwork_store::EVENT_AUTO_CLOSED,
        &serde_json::json!({ "prs": prs }),
    )?;
    Ok(())
}

/// The transitions that take a worker's own task to `closing`, all checked against the lifecycle before any is
/// applied.
fn own_steps(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
    go: CloseGoBy,
    leave_pr_open: bool,
) -> Result<Vec<Trigger>> {
    let id = task.id;
    if task.state == TaskState::Dropped {
        return Ok(vec![Trigger::BeginClosing]);
    }
    if let Some(review) = store.open_review(id)? {
        if review.task_id == id {
            bail!(
                "review-open: review {} of this task is {}; it must finish before you close",
                review.id,
                review.state
            );
        }
        bail!(
            "review-unfinished: review {} is {}; finish it with `review_finish` before you close",
            review.id,
            review.state
        );
    }
    if task.state == TaskState::NeedsUser {
        bail!("{}", headwork_core::Refusal::OpenAsk);
    }
    let (pr, info) = if matches!(
        task.state,
        TaskState::Working | TaskState::InReview | TaskState::Merged
    ) {
        let found = super::prs::lookup(store, env, git, task)?;
        (found.end(), found.deciding().cloned())
    } else {
        (PrEnd::None, None)
    };
    let pr = if pr == PrEnd::Open
        && matches!(task.state, TaskState::Working | TaskState::InReview)
        && (leave_pr_open || store.close_go_current(id)?)
    {
        PrEnd::LeftOpen
    } else {
        pr
    };
    let merged_pr = pr == PrEnd::Merged || task.state == TaskState::Merged;
    let facts = FinishFacts {
        open_ask: store.has_waiting_ask(id)?,
        running_job: super::jobs::has_running_job(store, id)?,
        report_sent: store.report_sent(id)?,
        live_parts: store.live_parts(id)?,
        analysis_unfinished: super::analysis::unfinished(store, id)?,
        go: match go {
            CloseGoBy::Task => close_go(store, env.config, task, merged_pr)?,
            CloseGoBy::User => CloseGo::Clear,
        },
        pr,
    };
    let close = Trigger::Close(CloseFacts {
        cause: CloseCause::Done,
        open_ask: facts.open_ask,
        running_job: facts.running_job,
        report_sent: facts.report_sent,
        live_parts: facts.live_parts,
        analysis_unfinished: facts.analysis_unfinished,
        go: facts.go,
    });
    let project = env.project(task)?;
    let merged = Trigger::Merged {
        source: MergeSource::GitHost,
        policy: project.merge,
    };
    let steps = match (task.state, pr) {
        (TaskState::Merged | TaskState::InReview, PrEnd::Open) => {
            return Err(headwork_core::Refusal::PrOpen.into());
        }
        (TaskState::Merged, _) => vec![close],
        (TaskState::Working, PrEnd::Merged) => {
            let repo_allowed = info.as_ref().is_some_and(|info| {
                project
                    .allowed_repos
                    .iter()
                    .any(|repo| repo.as_str().eq_ignore_ascii_case(&info.repo))
            });
            vec![Trigger::ReviewOpened { repo_allowed }, merged, close]
        }
        (TaskState::InReview, PrEnd::Merged) => vec![merged, close],
        (TaskState::InReview, PrEnd::Closed | PrEnd::None) => vec![
            Trigger::ChangesRequested,
            Trigger::Finish(FinishFacts {
                pr: PrEnd::Closed,
                ..facts
            }),
        ],
        _ => vec![Trigger::Finish(facts)],
    };
    let mut snapshot = task.snapshot();
    for trigger in &steps {
        let step = headwork_core::apply(&snapshot, trigger).map_err(anyhow::Error::new)?;
        snapshot.state = step.to;
        snapshot.state_before_park = step.state_before_park;
    }
    Ok(steps)
}

/// Ends a `closing` task's session, pane, process tree and worktree, and marks it `closed` once each is verified gone.
///
/// A close from outside the session climbs the [`ExitMode::Outside`] ladder, ends `claude` only when it stays, waits
/// for the launcher and finishes. A self-close (`own_session` is the task's session) leaves the finish to the launcher:
/// `own_exit` says whether the [`ExitMode::Own`] ladder runs here or in a detached closer.
///
/// # Errors
///
/// Fails when the store fails or the task is not closing.
pub fn end_closing(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    own_session: Option<&str>,
    own_exit: OwnExit,
) -> Result<CloseReport> {
    let task = store.task(id)?;
    remove_brief(env, &task.brief_path);
    drop(std::fs::remove_file(super::rules::rendered_path(
        env.home,
        &task.name.to_string(),
    )));
    if let Some(session) = store.session_of(id)?
        && let Some(launcher) = session
            .launcher()
            .filter(|record| session_procs::runs(env.home, record))
    {
        let target = session.claude().unwrap_or_else(|| launcher.clone());
        if own_session == Some(session.id.as_str()) {
            let exit = match own_exit {
                OwnExit::Detached => "detached",
                OwnExit::Here => "here",
            };
            store.append_event(
                env.actor,
                Some(id),
                Some(&session.id),
                "self-close",
                &serde_json::json!({ "exit": exit }),
            )?;
            if pinned(store, &session.id)? {
                let _logged: Result<()> =
                    start_finisher(store, env, id, &session.id, launcher.pid, "backup-finisher");
            }
            let pending = match own_exit {
                OwnExit::Here => {
                    if !super::exit::ask_session(store, env, ExitMode::Own, Some(id), &session)? {
                        session_procs::end(env.home, &[target])?.log(
                            store,
                            env.actor,
                            Some(id),
                            &session.id,
                        )?;
                    }
                    LAUNCHER_FINISHES
                }
                OwnExit::Detached => {
                    if start_closer(store, env, id, &session.id).is_ok() {
                        CLOSER_ASKS
                    } else {
                        session_procs::end(env.home, &[target])?.log(
                            store,
                            env.actor,
                            Some(id),
                            &session.id,
                        )?;
                        LAUNCHER_FINISHES
                    }
                }
            };
            return report(store, id, Some(pending.to_owned()));
        }
        if !super::exit::ask_session(store, env, ExitMode::Outside, Some(id), &session)? {
            session_procs::end(env.home, std::slice::from_ref(&target))?.log(
                store,
                env.actor,
                Some(id),
                &session.id,
            )?;
        }
        wait_until(LAUNCHER_GRACE, || {
            !session_procs::runs(env.home, &target) && !session_procs::runs(env.home, &launcher)
        });
    }
    finish_within(store, env, id, FINISHER_WAIT, None)
}

/// Starts the detached closer of a self-close from the `headwork close` command: `headwork self-exit`, which waits for
/// this process to be gone before it climbs the [`ExitMode::Own`] ladder. Logged as `closer`, with the error when it
/// does not start.
fn start_closer(store: &Store, env: &Env<'_>, id: TaskId, session: &str) -> Result<()> {
    let mut closer = Command::new(env.exe);
    closer
        .args([
            "self-exit",
            "--task",
            &id.to_string(),
            "--session",
            session,
            "--after",
            &std::process::id().to_string(),
            "--home",
        ])
        .arg(env.home.root())
        .current_dir(env.home.root());
    for var in super::resume::SURFACE_VARS {
        closer.env_remove(var);
    }
    let argv: Vec<String> = closer
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let started = proc::spawn_detached(&mut closer);
    let data = match &started {
        Ok((pid, note)) => serde_json::json!({ "closer": pid, "argv": argv, "note": note }),
        Err(error) => serde_json::json!({ "argv": argv, "error": error.to_string() }),
    };
    store.append_event(env.actor, Some(id), Some(session), "closer", &data)?;
    started?;
    Ok(())
}

/// What the detached closer of a self-close did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelfExit {
    /// The session's launcher was already gone, or the session is unknown: nothing to ask.
    Gone,
    /// The task is no longer closing (a later close finished it), so nothing was asked.
    NotClosing,
    /// `claude` left on the ladder.
    Left,
    /// `claude` stayed through the ladder and was ended.
    Ended,
}

impl SelfExit {
    /// What the closer prints.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gone => "the session was already gone",
            Self::NotClosing => "the task is no longer closing; nothing asked",
            Self::Left => "claude left on its own",
            Self::Ended => "claude stayed through every step and was ended",
        }
    }
}

/// The detached closer of a self-close: once the closing command `after` is gone, the [`ExitMode::Own`] ladder.
///
/// It waits up to [`CLOSER_WAIT`] for `after`, climbs the ladder in the session's pane and ends `claude` only when it
/// stays. It holds no close claim: the launcher's hand-off finishes the close once `claude` has left, as after any
/// self-close.
///
/// # Errors
///
/// Fails when the store fails or a process cannot be ended.
pub fn self_exit_after(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    session: &str,
    after: u32,
) -> Result<SelfExit> {
    wait_until(CLOSER_WAIT, || !proc::is_alive(after).unwrap_or(false));
    let Some((row, _)) = store.session(session)? else {
        return Ok(SelfExit::Gone);
    };
    let Some(launcher) = row
        .launcher()
        .filter(|record| session_procs::runs(env.home, record))
    else {
        return Ok(SelfExit::Gone);
    };
    if store.task(id)?.state != TaskState::Closing {
        return Ok(SelfExit::NotClosing);
    }
    let target = row.claude().unwrap_or(launcher);
    if super::exit::ask_session(store, env, ExitMode::Own, Some(id), &row)? {
        return Ok(SelfExit::Left);
    }
    session_procs::end(env.home, &[target])?.log(store, env.actor, Some(id), &row.id)?;
    Ok(SelfExit::Ended)
}

fn begin_closing(store: &mut Store, env: &Env<'_>, id: TaskId) -> Result<()> {
    super::review_loop::cancel_open(store, &store.task(id)?, env.actor)?;
    let task = store.task(id)?;
    let trigger = match task.state {
        TaskState::Closing | TaskState::Closed => return Ok(()),
        TaskState::Dropped => Trigger::BeginClosing,
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Failed
        | TaskState::Interrupted
        | TaskState::Parking
        | TaskState::Parked => Trigger::ForceClose,
    };
    store.transition(id, &trigger, env.actor)?;
    Ok(())
}

fn remove_brief(env: &Env<'_>, brief: &str) {
    let path = Path::new(brief);
    if path.starts_with(env.home.root()) || slashed(path).starts_with(&slashed(env.home.root())) {
        drop(std::fs::remove_file(path));
    }
}

/// Finishes a `closing` task from outside its pane: closes what is left of the pane, ends leftover processes, removes
/// the worktree, verifies, and marks it `closed`. Safe to run again.
///
/// # Errors
///
/// Fails when the store fails or the task is not closing.
pub fn finish(store: &mut Store, env: &Env<'_>, id: TaskId) -> Result<CloseReport> {
    finish_within(store, env, id, CLAIM_WAIT, None)
}

/// [`finish`], waiting up to `wait` for a finisher that holds the claim; once it lets go, the close it ran is
/// reported as it ended. `launcher_wait` is how long the caller waited for the launcher before.
fn finish_within(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    wait: Duration,
    launcher_wait: Option<Duration>,
) -> Result<CloseReport> {
    let Some(claim) = claim_close(env, id, wait)? else {
        let (pending, data) = another_finisher(env, id);
        store.append_event(env.actor, Some(id), None, "close-claimed", &data)?;
        return report(store, id, Some(pending));
    };
    let steps = CloseSteps::new(claim, env.home.root(), id, launcher_wait);
    finish_claimed(store, env, id, false, steps)
}

/// What a finisher reports, and the data of its `close-claimed` event, when another one holds the claim: with the step
/// that one is in and how long it has run, when its step file tells.
fn another_finisher(env: &Env<'_>, id: TaskId) -> (String, serde_json::Value) {
    let note = "another finisher holds this close";
    running_step(env.home.root(), id).map_or_else(
        || {
            (
                ANOTHER_FINISHER.to_owned(),
                serde_json::json!({ "note": note }),
            )
        },
        |running| {
            (
                format!(
                    "{ANOTHER_FINISHER}: {}, for {} s",
                    running.step, running.for_s
                ),
                serde_json::json!({ "note": note, "step": running.step, "for_s": running.for_s }),
            )
        },
    )
}

/// What a finisher reports when another one already runs the same close.
pub const ANOTHER_FINISHER: &str = "another finisher is closing this task";

/// The folder of the close-claim lock files.
#[must_use]
pub fn close_lock_folder(home: &Path) -> PathBuf {
    home.join("closing")
}

/// The lock file of a task's close claim.
#[must_use]
pub fn close_lock_path(home: &Path, id: TaskId) -> PathBuf {
    close_lock_folder(home).join(format!("{id}.lock"))
}

/// The task a close-claim lock file belongs to; `None` for any other file name.
#[must_use]
pub fn close_lock_task(path: &Path) -> Option<i64> {
    path.file_name()?
        .to_str()?
        .strip_suffix(".lock")?
        .parse()
        .ok()
}

/// Takes the task's close claim: an exclusive lock on `<home>/closing/<id>.lock`, held until the returned file drops
/// and released by the system if the finisher dies. `None` when another finisher holds it, so two finishers (the
/// launcher's, a backup, the tick, `headwork close`) never end the same task at once.
fn claim_close(env: &Env<'_>, id: TaskId, wait: Duration) -> Result<Option<std::fs::File>> {
    let folder = close_lock_folder(env.home.root());
    std::fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
    let path = close_lock_path(env.home.root(), id);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("locking {}", path.display()));
            }
        }
    }
}

/// Runs the close under its claim, then logs it when it was slow, however it ended.
fn finish_claimed(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    force: bool,
    mut steps: CloseSteps,
) -> Result<CloseReport> {
    let ended = close_claimed(store, env, id, force, &mut steps);
    steps.finish(store, env.actor, id, env.home.slow_close());
    ended
}

fn close_claimed(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    force: bool,
    steps: &mut CloseSteps,
) -> Result<CloseReport> {
    let task = store.task(id)?;
    match task.state {
        TaskState::Closed => return report(store, id, None),
        TaskState::Closing => {}
        state @ (TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Dropped
        | TaskState::Failed
        | TaskState::Interrupted
        | TaskState::Parking
        | TaskState::Parked) => bail!("task {} is {state}, not closing", task.name),
    }
    let session = store.session_of(id)?;
    let mut pane_gone = true;
    let mut pane_unknown = None;
    if let Some(session) = &session {
        steps.enter(Step::AskingToLeave);
        super::exit::ask_session(store, env, ExitMode::Outside, Some(id), session)?;
        steps.enter(Step::ClosingPane);
        match close_pane(store, env, &task, session) {
            Ok(gone) => pane_gone = gone,
            Err(error) if super::is_unknown(&error) => {
                pane_unknown = Some((session.id.clone(), format!("{error:#}")));
            }
            Err(error) => return Err(error),
        }
        steps.enter(Step::EndingProcesses);
        session_procs::end_all(env.home, session)?.log(store, env.actor, Some(id), &session.id)?;
    }
    let records = session
        .as_ref()
        .map(SessionRow::processes)
        .unwrap_or_default();
    steps.enter(Step::WaitingForProcesses);
    let processes_gone = wait_until(PROCESS_GRACE, || {
        !records
            .iter()
            .any(|record| session_procs::runs(env.home, record))
    });
    steps.enter(Step::EndingJobs);
    finalize_jobs(store, env, id)?;
    let worktree = if processes_gone {
        store.end_task_sessions(id, env.actor)?;
        steps.enter(Step::EndingLeftovers);
        super::reap::end_task_leftovers(store, env, id)?;
        steps.enter(Step::RemovingHelpers);
        super::helpers::remove_all(store, env, id)?;
        steps.enter(Step::RemovingWorktree);
        if !force
            && let Some(waiting) =
                removal_status(store, id)?.and_then(|status| status.waiting_note())
        {
            return report(store, id, Some(waiting));
        }
        let mode = if force {
            RemovalMode::Now
        } else {
            RemovalMode::Normal
        };
        let end = remove_worktree(store, env, id, mode)?;
        if force && end == WorktreeEnd::Present {
            keep_worktree(store, env, id)?
        } else {
            end
        }
    } else {
        WorktreeEnd::Present
    };
    steps.enter(Step::RecordingEnd);
    let facts = CleanupFacts {
        pane_gone: pane_counts_as_gone(pane_gone, pane_unknown.is_some(), processes_gone),
        processes_gone,
        worktree,
    };
    match store.transition(id, &Trigger::Cleaned(facts), env.actor) {
        Ok(_) => {
            if let Some((session, error)) = &pane_unknown {
                store.append_event(
                    env.actor,
                    Some(id),
                    Some(session),
                    EVENT_PANE_LEFT_UNKNOWN,
                    &serde_json::json!({ "error": error }),
                )?;
            }
            store.supersede_asks(id, env.actor, headwork_store::SupersedeReason::TaskClosed)?;
            record_usage_total(store, env, id);
            report(store, id, None)
        }
        Err(StoreError::Refused { refusal, .. }) => report(store, id, Some(refusal.to_string())),
        Err(error) => Err(error.into()),
    }
}

/// Whether a close counts the task's pane as gone: what closing it answered, or, for a pane in a session whose state is
/// unknown, whether the task's processes are gone.
const fn pane_counts_as_gone(closed: bool, unknown: bool, processes_gone: bool) -> bool {
    if unknown { processes_gone } else { closed }
}

/// The event logged when a close finishes although the task's pane is in a session whose state is unknown: its processes
/// are gone, so the pane is left to the host.
pub const EVENT_PANE_LEFT_UNKNOWN: &str = "pane-left-unknown";

/// The event a closed task's token total is logged in.
pub const EVENT_USAGE_TOTAL: &str = "usage-total";

/// Logs the closed task's tokens, with its parts', as `usage-total`. It never fails the close.
fn record_usage_total(store: &Store, env: &Env<'_>, id: TaskId) {
    let Ok(total) = super::usage::task_total(store, id) else {
        return;
    };
    let mut data = serde_json::to_value(total.tokens).unwrap_or_default();
    data["responses"] = total.responses.into();
    data["total"] = total.tokens.total().into();
    if let Some(estimate) = super::status::estimate(&env.config.usage, &total.models) {
        data["estimate"] = estimate.into();
    }
    drop(store.append_event(env.actor, Some(id), None, EVENT_USAGE_TOTAL, &data));
}

/// Records a worktree the remove command refused as `kept`, for a forced close: it stays on disk for `headwork clean`
/// or the user.
fn keep_worktree(store: &mut Store, env: &Env<'_>, id: TaskId) -> Result<WorktreeEnd> {
    store.set_worktree_state(id, "kept", env.actor)?;
    if let Some(ask) = store
        .topic_ask(id, super::tick::WORKTREE_TOPIC)?
        .filter(|ask| ask.state.is_waiting())
    {
        store.supersede_ask(
            ask.id,
            id,
            env.actor,
            headwork_store::SupersedeReason::QuestionGone,
        )?;
    }
    store.append_event(
        env.actor,
        Some(id),
        None,
        "worktree-kept",
        &serde_json::json!({ "reason": "forced close: left on disk for `headwork clean` or the user" }),
    )?;
    Ok(WorktreeEnd::Kept)
}

/// Ends the task's open jobs: a closed task owns nothing, so a job still running is stopped and every open job is
/// recorded `done`.
fn finalize_jobs(store: &mut Store, env: &Env<'_>, id: TaskId) -> Result<()> {
    for job in store.open_jobs(Some(id))? {
        let note = super::jobs::end_process(&job)?.map_or_else(
            || "the task closed".to_owned(),
            |left| format!("the task closed; {left}"),
        );
        store.set_job_state(job.id, JobMove::Done, Some(&note), env.actor)?;
    }
    Ok(())
}

/// Closes the session's pane, or its workspace when the pane is the last thing in it, then ends the host's program.
/// Returns whether the pane is gone.
///
/// A recorded surface the host now shows another task's program in is not this task's any more (Zellij numbers panes
/// from 0 again in a new session): it is left alone, logged as `stale-place-skipped`, and counts as gone.
pub(super) fn close_pane(
    store: &Store,
    env: &Env<'_>,
    task: &Task,
    session: &SessionRow,
) -> Result<bool> {
    let host = env.host;
    let Some(surface) = session
        .host_surface
        .as_deref()
        .map(|s| SurfaceId(s.to_owned()))
    else {
        return Ok(true);
    };
    host.ensure_reachable(&surface)?;
    if skip_foreign(store, env, task, &surface)? {
        return Ok(true);
    }
    let workspace = session
        .host_workspace
        .as_deref()
        .map(|w| WorkspaceId(w.to_owned()));
    if surface_present(host, workspace.as_ref(), &surface)? {
        close_surface_or_workspace(env, task.shape, workspace.as_ref(), &surface)?;
        super::place::record_host_events(store, host, env.actor, Some(task.id))?;
    }
    for pane in host.panes()? {
        if pane.surface == surface && pane.running {
            host.kill_agent(&pane.agent)?;
        }
    }
    Ok(!surface_present(host, workspace.as_ref(), &surface)?)
}

/// The label of another program running in `surface`, when the host shows one there: the surface then belongs to
/// another task, not to `task`. A pane with no label (a host that keeps none) never counts as another's.
///
/// # Errors
///
/// Returns the host's failure.
pub(super) fn foreign_label(
    host: &dyn TerminalHost,
    task: &Task,
    surface: &SurfaceId,
) -> Result<Option<String>> {
    let own = super::label(task);
    Ok(host
        .panes()?
        .into_iter()
        .find(|pane| {
            pane.running
                && &pane.surface == surface
                && pane.label.contains('/')
                && pane.label != own
        })
        .map(|pane| pane.label))
}

/// Whether `surface` now holds another program than the task's own; when it does, logs `stale-place-skipped` with the
/// task, the surface and the label found, and the caller leaves the surface alone.
///
/// # Errors
///
/// Returns the host's or the store's failure.
pub(super) fn skip_foreign(
    store: &Store,
    env: &Env<'_>,
    task: &Task,
    surface: &SurfaceId,
) -> Result<bool> {
    let Some(found) = foreign_label(env.host, task, surface)? else {
        return Ok(false);
    };
    store.append_event(
        env.actor,
        Some(task.id),
        None,
        EVENT_STALE_PLACE_SKIPPED,
        &serde_json::json!({ "task": task.name.to_string(), "surface": surface.as_str(), "label": found }),
    )?;
    Ok(true)
}

/// The event logged when a task's recorded surface holds another task's program and is left alone.
pub const EVENT_STALE_PLACE_SKIPPED: &str = "stale-place-skipped";

/// [`surface_present`] for a surface that would be called gone on this answer alone: it fails instead of answering no
/// while a session that cannot be reached may hold the surface.
pub(super) fn surface_not_lost(
    host: &dyn TerminalHost,
    workspace: Option<&WorkspaceId>,
    surface: &SurfaceId,
) -> Result<bool> {
    let present = surface_present(host, workspace, surface)?;
    if !present {
        host.ensure_not_lost(surface)?;
    }
    Ok(present)
}

pub(super) fn surface_present(
    host: &dyn TerminalHost,
    workspace: Option<&WorkspaceId>,
    surface: &SurfaceId,
) -> Result<bool> {
    let Some(workspace) = workspace else {
        return Ok(host
            .panes()?
            .iter()
            .any(|pane| &pane.surface == surface && pane.running));
    };
    let exists = host.workspace_exists(workspace)?;
    Ok(exists && host.surfaces(workspace)?.contains(surface))
}

/// Closes a session's surface, or its workspace when nothing else there holds a session; a pane left empty goes with
/// it, and a lead's part closes only its tab (see [`super::place::release`]).
///
/// # Errors
///
/// Returns the host's failure.
pub fn close_surface_or_workspace(
    env: &Env<'_>,
    shape: TaskShape<TaskId>,
    workspace: Option<&WorkspaceId>,
    surface: &SurfaceId,
) -> Result<()> {
    super::place::release(env, shape, workspace, surface)
}

/// How hard a worktree removal tries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RemovalMode {
    /// Respects the backoff of an earlier failure and never deletes changes.
    Normal,
    /// Tries now whatever the backoff says, and never deletes changes: a forced close, a user's `headwork clean`.
    Now,
    /// Tries now and deletes the changes: the user's answered `Delete`.
    Delete,
}

pub(super) fn remove_worktree(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    mode: RemovalMode,
) -> Result<WorktreeEnd> {
    if env.home.is_sandbox() {
        return Ok(WorktreeEnd::Present);
    }
    let task = store.task(id)?;
    let Some(status) = removal_status(store, id)? else {
        return Ok(WorktreeEnd::NoWorktree);
    };
    let worktree = status.worktree;
    match worktree.state.as_str() {
        "removed" => return Ok(WorktreeEnd::Removed),
        "kept" => return Ok(WorktreeEnd::Kept),
        _ => {}
    }
    if !Path::new(&worktree.path).exists() {
        store.set_worktree_state(id, "removed", env.actor)?;
        delete_empty_branch(store, env, &task, &worktree.branch)?;
        return Ok(WorktreeEnd::Removed);
    }
    if mode == RemovalMode::Normal && status.decision != RemovalDecision::Try {
        return Ok(WorktreeEnd::Present);
    }
    let branches = task_branches(&worktree);
    let main = slashed(&env.main_path(&task)?);
    let vars = TaskVars {
        slug: task.slug().as_str(),
        branch: &worktree.branch,
        main: &main,
        worktree: &worktree.path,
    };
    let command = if task.kind == REVIEW_KIND {
        &WorktreeCommand::Builtin
    } else {
        &env.project(&task)?.worktree_remove
    };
    let worktrees = env.worktrees(&task)?;
    leave_folder(env, Path::new(&worktree.path));
    if !worktrees.is_registered(Path::new(&worktree.path))? {
        let folder = Path::new(&worktree.path);
        let half_removed = status
            .attempts
            .last_error
            .as_deref()
            .is_some_and(|error| classify(error) == RemovalFailure::HalfRemoved);
        let end = if half_removed && !counts_as_empty(folder) {
            resume_removal(store, env, id, &worktree.path, status.attempts.last_at)?
        } else {
            remove_stray_folder(store, env, id, &worktree.path)?
        };
        if matches!(end, WorktreeEnd::Removed) {
            delete_empty_branches(store, env, &task, &branches)?;
        }
        return Ok(end);
    }
    let started = seconds_since_1970();
    let result = if mode == RemovalMode::Delete || task.kind == REVIEW_KIND {
        worktrees.remove_forced(command, &vars)
    } else {
        worktrees.remove(command, &vars)
    };
    let refusal = match result {
        Ok(()) if !Path::new(&worktree.path).exists() => None,
        Ok(()) => Some("the remove command left the folder in place".to_owned()),
        Err(half @ WorktreeError::HalfRemoved { .. }) => {
            return record_half_removed(store, env, id, &half, started);
        }
        Err(error) => Some(error.to_string()),
    };
    let Some(error) = refusal else {
        store.set_worktree_state(id, "removed", env.actor)?;
        delete_empty_branches(store, env, &task, &branches)?;
        return Ok(WorktreeEnd::Removed);
    };
    let not_a_worktree = classify(&error) == RemovalFailure::NotAWorktree;
    if not_a_worktree || !worktrees.is_registered(Path::new(&worktree.path))? {
        let end = remove_stray_folder(store, env, id, &worktree.path)?;
        if matches!(end, WorktreeEnd::Removed) {
            delete_empty_branches(store, env, &task, &branches)?;
        }
        return Ok(end);
    }
    if matches!(command, WorktreeCommand::Command(_)) {
        match remove_pristine(store, env, id, &worktrees, &vars, &error)? {
            Some(WorktreeEnd::Removed) => {
                delete_empty_branches(store, env, &task, &branches)?;
                return Ok(WorktreeEnd::Removed);
            }
            Some(end) => return Ok(end),
            None => {}
        }
    }
    refuse_removal(store, env, id, &error)?;
    Ok(WorktreeEnd::Present)
}

/// The fallback after a failed remove script: `git worktree remove` of a worktree that holds no work. `None` when the
/// script's refusal stands.
fn remove_pristine(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    worktrees: &Worktrees,
    vars: &TaskVars<'_>,
    script_error: &str,
) -> Result<Option<WorktreeEnd>> {
    let started = seconds_since_1970();
    match worktrees.remove_if_pristine(vars) {
        Ok(true) if !Path::new(vars.worktree).exists() => {}
        Ok(_) => return Ok(None),
        Err(half @ WorktreeError::HalfRemoved { .. }) => {
            return record_half_removed(store, env, id, &half, started).map(Some);
        }
        Err(error) => return Err(error.into()),
    }
    store.append_event(
        env.actor,
        Some(id),
        None,
        "worktree-removed-pristine",
        &serde_json::json!({ "script_error": script_error }),
    )?;
    store.set_worktree_state(id, "removed", env.actor)?;
    Ok(Some(WorktreeEnd::Removed))
}

/// Logs a refused removal and counts it, so the next attempt backs off.
fn refuse_removal(store: &mut Store, env: &Env<'_>, id: TaskId, error: &str) -> Result<()> {
    store.record_removal_failure(id, error, env.actor)?;
    Ok(())
}

/// A task's worktree with its failed removals so far and what to do about them.
#[derive(Debug, Clone)]
pub(super) struct RemovalStatus {
    /// The worktree row.
    pub worktree: WorktreeRow,
    /// The failures, the time since the last and its error.
    pub attempts: RemovalAttempts,
    /// Whether a removal runs now, waits or asks the user; `Try` for a worktree that is not present, whose folder is
    /// gone, or that never failed.
    pub decision: RemovalDecision,
}

impl RemovalStatus {
    /// Why the worktree is not tried again yet: an earlier removal failed and is backing off, or needs the user's
    /// keep-or-delete answer. `None` when a removal may run now.
    pub(super) fn waiting_note(&self) -> Option<String> {
        let error = self.attempts.last_error.as_deref().unwrap_or_default();
        let failures = self.attempts.failures;
        match self.decision {
            RemovalDecision::Try => None,
            RemovalDecision::Wait { remaining_s } => Some(format!(
                "removing the worktree failed {failures} times; next try in {remaining_s} s: {error}"
            )),
            RemovalDecision::Ask => Some(format!(
                "removing the worktree failed {failures} times; waiting for the keep-or-delete answer: {error}"
            )),
        }
    }
}

/// The one reading of a task's worktree and its removal backoff, used by close, clean and the tick. `None` without a
/// worktree.
pub(super) fn removal_status(store: &Store, id: TaskId) -> Result<Option<RemovalStatus>> {
    let Some(worktree) = store.worktree_of(id)? else {
        return Ok(None);
    };
    let attempts = store.removal_attempts(id)?;
    let decision = if worktree.state != "present"
        || !Path::new(&worktree.path).exists()
        || is_empty_folder(Path::new(&worktree.path))
        || (holds_only_a_dead_link(Path::new(&worktree.path)) && !backs_off(&attempts))
        || attempts.failures == 0
    {
        RemovalDecision::Try
    } else {
        decide(
            attempts.failures,
            attempts.since_last_s.unwrap_or(u64::MAX),
            backs_off(&attempts),
        )
    };
    Ok(Some(RemovalStatus {
        worktree,
        attempts,
        decision,
    }))
}

fn backs_off(attempts: &RemovalAttempts) -> bool {
    classify(attempts.last_error.as_deref().unwrap_or_default()).backs_off()
}

fn seconds_since_1970() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Ends a task's folder that git no longer counts as a worktree: an empty one is deleted and recorded `removed`, one
/// with files is left for the user.
fn remove_stray_folder(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    path: &str,
) -> Result<WorktreeEnd> {
    let folder = Path::new(path);
    if !folder.exists() {
        store.set_worktree_state(id, "removed", env.actor)?;
        return Ok(WorktreeEnd::Removed);
    }
    if counts_as_empty(folder) {
        leave_folder(env, folder);
        return match remove_dead_link(folder).and_then(|()| remove_empty_dir(folder)) {
            Ok(()) => {
                store.set_worktree_state(id, "removed", env.actor)?;
                Ok(WorktreeEnd::Removed)
            }
            Err(error) => {
                refuse_removal(
                    store,
                    env,
                    id,
                    &format!("deleting the empty folder {path}: {error}"),
                )?;
                Ok(WorktreeEnd::Present)
            }
        };
    }
    leave_to_the_user(store, env, id, path)
}

fn leave_to_the_user(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    path: &str,
) -> Result<WorktreeEnd> {
    let error = format!(
        "{path} is not a worktree of the repository and still holds files; remove it by hand"
    );
    refuse_removal(store, env, id, &error)?;
    Ok(WorktreeEnd::Present)
}

/// Records a removal git left halfway at `started`, when the attempt began, so a later try finishes it.
fn record_half_removed(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    error: &WorktreeError,
    started: u64,
) -> Result<WorktreeEnd> {
    store.record_removal_failure_since(id, &error.to_string(), started, env.actor)?;
    Ok(WorktreeEnd::Present)
}

/// Deletes what `git worktree remove` left when it stopped halfway: git had approved the removal, after its own check
/// or because it was forced. A failure is recorded at `started`, when this attempt began.
fn finish_removal(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    path: &str,
    started: u64,
) -> Result<WorktreeEnd> {
    match delete_rest(path) {
        Ok(()) => {
            store.set_worktree_state(id, "removed", env.actor)?;
            Ok(WorktreeEnd::Removed)
        }
        Err(error) => record_half_removed(store, env, id, &error, started),
    }
}

/// [`finish_removal`] on a later try, only while no file left has changed since the last one began, at `last_at`.
fn resume_removal(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    path: &str,
    last_at: Option<u64>,
) -> Result<WorktreeEnd> {
    let started = seconds_since_1970();
    let untouched = last_at.is_some_and(|at| {
        let last_try = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
        newest_file(Path::new(path))
            .is_ok_and(|newest| newest.is_none_or(|changed| changed <= last_try))
    });
    if untouched {
        finish_removal(store, env, id, path, started)
    } else {
        leave_to_the_user(store, env, id, path)
    }
}

/// When the newest file or link under `folder` changed, not following links; `None` without any.
fn newest_file(folder: &Path) -> std::io::Result<Option<SystemTime>> {
    let mut newest = None;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let changed = if entry.file_type()?.is_dir() {
            newest_file(&entry.path())?
        } else {
            Some(entry.metadata()?.modified()?)
        };
        newest = newest.max(changed);
    }
    Ok(newest)
}

/// Whether `folder` holds nothing worth keeping: no entry at all, or only a `.git` file whose `gitdir:` target is gone.
fn counts_as_empty(folder: &Path) -> bool {
    is_empty_folder(folder) || holds_only_a_dead_link(folder)
}

fn holds_only_a_dead_link(folder: &Path) -> bool {
    let Ok(mut entries) = std::fs::read_dir(folder) else {
        return false;
    };
    let (Some(Ok(entry)), None) = (entries.next(), entries.next()) else {
        return false;
    };
    if entry.file_name() != ".git" || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
        return false;
    }
    std::fs::read_to_string(entry.path()).is_ok_and(|text| {
        text.strip_prefix("gitdir:")
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .is_some_and(|target| matches!(folder.join(target).try_exists(), Ok(false)))
    })
}

fn remove_dead_link(folder: &Path) -> std::io::Result<()> {
    if holds_only_a_dead_link(folder) {
        retried(|| std::fs::remove_file(folder.join(".git")))
    } else {
        Ok(())
    }
}

/// Whether `folder` is a directory with nothing in it.
fn is_empty_folder(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none())
}

/// Moves this process out of `folder` when it is the working directory, so the folder can be deleted: Windows refuses
/// to delete the current directory of any process.
pub(super) fn leave_folder(env: &Env<'_>, folder: &Path) {
    let inside =
        std::env::current_dir().is_ok_and(|cwd| slashed(&cwd).starts_with(&slashed(folder)));
    if inside {
        drop(std::env::set_current_dir(env.home.root()));
    }
}

/// Deletes an empty folder, [`retried`].
fn remove_empty_dir(folder: &Path) -> std::io::Result<()> {
    retried(|| std::fs::remove_dir(folder))
}

/// The branches a task's worktree leaves behind: the stored one, and the one checked out in the folder when the worker
/// renamed or switched it.
fn task_branches(worktree: &WorktreeRow) -> Vec<String> {
    let mut branches = vec![worktree.branch.clone()];
    if let Some(current) = Git.branch(&worktree.path)
        && !branches.contains(&current)
        && !DEFAULT_BRANCHES.contains(&current.as_str())
        && current != "HEAD"
    {
        branches.push(current);
    }
    branches
}

fn delete_empty_branches(
    store: &Store,
    env: &Env<'_>,
    task: &Task,
    branches: &[String],
) -> Result<()> {
    for branch in branches {
        delete_empty_branch(store, env, task, branch)?;
    }
    Ok(())
}

/// Deletes a closed task's branch when it holds no commits beyond the main checkout's `HEAD` or its upstream, so the
/// slug can be spawned again, and logs what became of it. A branch that looks unmerged is checked once more after a
/// fetch of the upstream, since its pull request was usually merged on the remote moments ago. A git failure is logged,
/// never fatal: the close is already verified.
fn delete_empty_branch(store: &Store, env: &Env<'_>, task: &Task, branch: &str) -> Result<()> {
    let worktrees = env.worktrees(task)?;
    let mut end = worktrees.delete_empty_branch(branch);
    let mut fetch_error = None;
    if matches!(end, Ok(BranchEnd::Kept)) {
        match worktrees.fetch_upstream() {
            Ok(true) => end = worktrees.delete_empty_branch(branch),
            Ok(false) => {}
            Err(error) => fetch_error = Some(error.to_string()),
        }
    }
    let (kind, data) = match end {
        Ok(BranchEnd::Absent) => return Ok(()),
        Ok(BranchEnd::Deleted) => ("branch-deleted", serde_json::json!({ "branch": branch })),
        Ok(BranchEnd::Kept) => (
            "branch-kept",
            serde_json::json!({
                "branch": branch,
                "reason": "it has commits the main checkout lacks",
                "fetch_error": fetch_error,
            }),
        ),
        Err(error) => (
            "branch-refused",
            serde_json::json!({ "branch": branch, "error": error.to_string() }),
        ),
    };
    store.append_event(env.actor, Some(task.id), None, kind, &data)?;
    Ok(())
}

/// Finishes every `closing` task whose launcher is gone, such as one that closed itself.
///
/// A task that fails is recorded as its own `tick-error` and the others are still finished; a terminal host that cannot
/// be run at all is recorded once, as `tick-error:host`.
///
/// # Errors
///
/// Fails when the store fails.
pub fn reap(store: &mut Store, env: &Env<'_>) -> Result<Vec<CloseReport>> {
    super::sandbox::refuse_outside(env.home, "finishing closing tasks")?;
    let mut out = Vec::new();
    for id in store.tasks_in(TaskState::Closing)? {
        match reap_one(store, env, id) {
            Ok(report) => out.extend(report),
            Err(error) if super::is_unknown(&error) => {}
            Err(error) => {
                let (key, task) = if super::host_cannot_run(&error) {
                    (format!("tick-error:{}", super::HOST_ERROR), None)
                } else {
                    (format!("tick-error:reap:{id}"), Some(id))
                };
                store.raise_finding(
                    &key,
                    headwork_core::FindingId::TickError,
                    task,
                    &serde_json::json!({ "error": format!("{error:#}") }),
                    env.actor,
                )?;
            }
        }
    }
    Ok(out)
}

fn reap_one(store: &mut Store, env: &Env<'_>, id: TaskId) -> Result<Option<CloseReport>> {
    let launcher_alive = store
        .session_of(id)?
        .and_then(|s| s.launcher())
        .is_some_and(|launcher| session_procs::runs(env.home, &launcher));
    if launcher_alive {
        return Ok(None);
    }
    finish(store, env, id).map(Some)
}

/// The launcher's part of a close, once `claude` has exited and the task is `closing`.
///
/// It starts a detached `headwork finish` that waits for the launcher (`launcher_pid`) to be gone, then closes this
/// pane, or the workspace it leaves empty, as the very last act.
///
/// # Errors
///
/// Fails when the finisher cannot start; the pane is closed anyway.
pub fn hand_off(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    session: &SessionRow,
    launcher_pid: u32,
) -> Result<()> {
    let started = start_finisher(store, env, id, &session.id, launcher_pid, "hand-off");
    if let Some(surface) = session.host_surface.as_deref() {
        let workspace = session
            .host_workspace
            .as_deref()
            .map(|w| WorkspaceId(w.to_owned()));
        let shape = store.task(id).map_or(TaskShape::Plain, |task| task.shape);
        close_surface_or_workspace(
            env,
            shape,
            workspace.as_ref(),
            &SurfaceId(surface.to_owned()),
        )?;
        super::place::record_host_events(store, env.host, env.actor, Some(id))?;
    }
    started?;
    Ok(())
}

/// Starts a detached `headwork finish` that waits for `launcher_pid` to be gone, and logs it as `kind`.
fn start_finisher(
    store: &Store,
    env: &Env<'_>,
    id: TaskId,
    session: &str,
    launcher_pid: u32,
    kind: &str,
) -> Result<()> {
    let mut finisher = Command::new(env.exe);
    finisher
        .args([
            "finish",
            "--task",
            &id.to_string(),
            "--wait-pid",
            &launcher_pid.to_string(),
            "--home",
        ])
        .arg(env.home.root())
        .current_dir(env.home.root());
    let started = proc::spawn_detached(&mut finisher);
    let data = match &started {
        Ok((pid, note)) => serde_json::json!({ "finisher": pid, "note": note }),
        Err(error) => serde_json::json!({ "error": error.to_string() }),
    };
    store.append_event(Actor::Worker, Some(id), Some(session), kind, &data)?;
    started?;
    Ok(())
}

/// Whether a session's launcher predates hot reload: it recorded no build, so it may not know the store's schema and
/// fail before it hands its close off.
fn pinned(store: &Store, session: &str) -> Result<bool> {
    Ok(store
        .session_event(session, super::reload::EVENT_BUILD)?
        .is_none())
}

/// The detached finisher: waits for `pid` to be gone, records the end of a session its launcher could not record,
/// then finishes the close and runs the queue.
///
/// # Errors
///
/// Fails when the store fails.
pub fn finish_after(store: &mut Store, env: &Env<'_>, id: TaskId, pid: u32) -> Result<CloseReport> {
    let started = Instant::now();
    wait_until(LAUNCHER_GRACE, || !proc::is_alive(pid).unwrap_or(false));
    let launcher_wait = started.elapsed();
    if let Some(session) = store.session_of(id)?
        && matches!(session.state, SessionState::Starting | SessionState::Live)
    {
        store.session_ended(&session.id, None)?;
    }
    let report = finish_within(store, env, id, CLAIM_WAIT, Some(launcher_wait))?;
    super::spawn::pump(store, env)?;
    Ok(report)
}

fn report(store: &Store, id: TaskId, pending: Option<String>) -> Result<CloseReport> {
    let task = store.task(id)?;
    let usage = if task.state == TaskState::Closed {
        Some(super::usage::task_total(store, id)?)
    } else {
        None
    };
    Ok(CloseReport {
        name: task.name.to_string(),
        state: task.state,
        pending,
        usage,
    })
}

pub(super) fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::pane_counts_as_gone;

    #[test]
    fn a_pane_in_an_unknown_session_is_gone_only_once_the_processes_are() {
        for (closed, unknown, processes_gone, gone) in [
            (true, false, false, true),
            (false, false, true, false),
            (true, true, false, false),
            (true, true, true, true),
        ] {
            assert_eq!(
                pane_counts_as_gone(closed, unknown, processes_gone),
                gone,
                "closed {closed}, unknown {unknown}, processes gone {processes_gone}"
            );
        }
    }
}
