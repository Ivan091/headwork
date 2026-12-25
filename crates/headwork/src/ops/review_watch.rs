//! A review whose reviewer part died or went silent (`docs/review-flows.md`, "When the reviewer part dies").
//!
//! The tick finds an open review whose part failed, could not reach the headwork MCP server (a failed `mcp-probe`), sat
//! interrupted without node progress for `[reviews] stall_after_min`, or never called `review_next` within
//! `[reviews] connect_within_min`. The first time, the reviewer part is replaced by a new one for the same review: the
//! review keeps its state, round, nodes and findings, and the replacement is not a new start by the user. The second
//! time, or when the replacement cannot start, the review fails.

use std::path::Path;

use anyhow::{Result, bail};
use headwork_adapters::worktree::Worktrees;
use headwork_core::digest::DecidedBy;
use headwork_core::lifecycle::Trigger;
use headwork_core::review::ReviewTrigger;
use headwork_core::{Resolution, ReviewState, TaskState, UnsettledFallback};
use headwork_store::{AskId, FindingBy, FindingRow, ReviewRow, Store, StoreError, Task};
use serde_json::Value;

use super::flows::load_flow;
use super::mcp_missing;
use super::review::{part_slug, spawn_reviewer};
use super::review_loop::{Decided, move_past_asking, record_decided, respawn_target};
use super::{Env, close, park, slashed};

/// Why a reviewer part is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The part's session never launched: the task is `failed`.
    LaunchFailed,
    /// The part is interrupted or has no live session, and the review made no progress for the stall window.
    WentSilent,
    /// The part's session logged an `mcp-probe` that failed: it runs without the headwork tools.
    NoMcp,
    /// The part has had a live session for `[reviews] connect_within_min` minutes and never called `review_next`.
    NeverConnected,
}

/// The event a reviewer part's first `review_next` call of a session logs on the part's task, with `review` and `session`.
/// It must not start with `review-`: the review's activity clock counts those.
pub const EVENT_CONNECTED: &str = "reviewer-connected";

impl Cause {
    /// The cause as the notice to the lead words it.
    #[must_use]
    pub const fn phrase(self) -> &'static str {
        match self {
            Self::LaunchFailed => "failed at launch",
            Self::WentSilent => "went silent",
            Self::NoMcp => "could not reach the headwork MCP server",
            Self::NeverConnected => "never called `review_next` within the connect window",
        }
    }
}

/// What the watch did about one review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A new reviewer part took the review over.
    Respawned {
        /// The new part's task name.
        part: String,
    },
    /// The review moved to `failed`.
    Failed {
        /// Why the replacement could not start, when one was tried.
        error: Option<String>,
    },
    /// The part is stalled but enforcement is off: the tick would have acted.
    Stalled,
}

/// What the watch found and did for one review.
#[derive(Debug, Clone)]
pub struct Action {
    /// The review.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// The reviewer part that is gone.
    pub part: Task,
    /// Why it is gone.
    pub cause: Cause,
    /// What was done.
    pub outcome: Outcome,
}

/// The notice the implementing lead gets when a review failed.
#[must_use]
pub fn failed_notice(action: &Action) -> String {
    let why = match &action.outcome {
        Outcome::Failed { error: Some(error) } => {
            format!("and its replacement could not start ({error})")
        }
        Outcome::Failed { error: None } | Outcome::Respawned { .. } | Outcome::Stalled => {
            "after headwork had already replaced it once".to_owned()
        }
    };
    format!(
        "headwork: review {} of {} failed: its reviewer part {} {} {why}. The review is over; your `done` no longer \
         waits on it. Ask the user whether to request a new review (`review <level>` in your tab) or go on without one.",
        action.review.id,
        action.lead.name,
        action.part.name,
        action.cause.phrase()
    )
}

/// What one look at the open reviews found and did.
#[derive(Debug, Default)]
pub struct Watched {
    /// The reviews whose reviewer part is gone, with what was done.
    pub actions: Vec<Action>,
    /// A review the watch could not handle, with why; the others were handled all the same.
    pub errors: Vec<(i64, String)>,
}

/// Looks at every open review with a reviewer part and replaces or fails the ones whose part is gone.
///
/// Only a `failed` part is dead: a dropped, closing or closed one belongs to the close path, which cancels its review. A
/// dead part is always handled. A silent one is handled only when `enforce` (the stage `TickStage::ReviewWatch` acts) is
/// true; otherwise it is reported as [`Outcome::Stalled`]. One review's failure does not stop the others.
///
/// # Errors
///
/// Fails when the list of reviews cannot be read.
pub fn watch(store: &mut Store, env: &Env<'_>, enforce: bool) -> Result<Watched> {
    let mut watched = Watched::default();
    for review in store.reviews_with_part()? {
        let id = review.id;
        match inspect(store, env, review, enforce) {
            Ok(Some(action)) => watched.actions.push(action),
            Ok(None) => {}
            Err(error) => watched.errors.push((id, format!("{error:#}"))),
        }
    }
    Ok(watched)
}

/// A review an older build left in `asking`, settled by the tick.
#[derive(Debug, Clone)]
pub struct Settled {
    /// The review.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// The reviewer part that asked.
    pub part: Task,
    /// The findings that were asked, as they stood before they became `reviewer-kept`.
    pub findings: Vec<FindingRow>,
    /// Every finding of the review that waits on the lead once it moved on (kept, rejected or open), so a tick that
    /// retries after a failed move still tells the lead all it must answer.
    pub kept: Vec<FindingRow>,
}

/// What one look at the reviews left in `asking` found and did.
#[derive(Debug, Default)]
pub struct AskingWatch {
    /// The reviews it settled.
    pub settled: Vec<Settled>,
    /// A review the watch could not handle, with why; it is tried again on the next tick, and the others were handled
    /// all the same.
    pub errors: Vec<(i64, String)>,
}

/// Settles every open review left in `asking` by an older build, at once.
///
/// Disputes no longer ask the user (#290): each `asked` finding becomes `reviewer-kept` with a `review-unsettled` event,
/// the reviewer part's open ask is answered, and the review moves on. One review's failure does not stop the others.
///
/// # Errors
///
/// Fails when the list of reviews cannot be read.
pub fn settle_asking(store: &mut Store, env: &Env<'_>) -> Result<AskingWatch> {
    let mut watch = AskingWatch::default();
    for review in store.reviews_with_part()? {
        if review.state != ReviewState::Asking {
            continue;
        }
        let id = review.id;
        match settle_asked(store, env, review) {
            Ok(Some(done)) => watch.settled.push(done),
            Ok(None) => {}
            Err(error) => watch.errors.push((id, format!("{error:#}"))),
        }
    }
    Ok(watch)
}

fn settle_asked(store: &mut Store, env: &Env<'_>, review: ReviewRow) -> Result<Option<Settled>> {
    let Some(part_id) = review.part_id else {
        return Ok(None);
    };
    let part = store.task(part_id)?;
    let lead = store.task(review.task_id)?;
    if matches!(
        lead.state,
        TaskState::Closing | TaskState::Closed | TaskState::Dropped
    ) {
        return Ok(None);
    }
    let session = store.session_of(part.id)?;
    let session_id = session.as_ref().map(|session| session.id.as_str());
    let asked: Vec<FindingRow> = store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| row.resolution == Some(Resolution::Asked))
        .collect();
    for finding in &asked {
        record_decided(
            store,
            env,
            &lead,
            session_id,
            &Decided {
                review: review.id,
                finding,
                by: DecidedBy::Reviewer,
                fallback: UnsettledFallback::Keep,
                citation: None,
            },
        )?;
        store.resolve_finding(
            finding.id,
            Resolution::ReviewerKept,
            None,
            false,
            FindingBy::Tick,
            env.actor,
        )?;
    }
    let ask = match &session {
        Some(session) => store.open_ask_of(&session.id)?,
        None => None,
    };
    answer_open_ask(store, env, &part, ask)?;
    if let Some(session) = &session {
        super::sidebar::send(store, env.config, env.host, &session.id);
    }
    move_past_asking(store, env, &part, &review)?;
    let kept = store
        .review_findings(review.id)?
        .into_iter()
        .filter(|row| row.resolution.is_some_and(Resolution::awaits_lead))
        .collect();
    Ok(Some(Settled {
        review,
        lead,
        part,
        findings: asked,
        kept,
    }))
}

/// The answer the settled ask records.
const ASK_SETTLED: &str = "headwork: settled as kept, disputes no longer ask the user";

/// Takes the part out of `needs_user` and marks its open ask answered, in that order, so a failure between the two
/// leaves the ask open for the next tick to finish.
fn answer_open_ask(
    store: &mut Store,
    env: &Env<'_>,
    part: &Task,
    ask: Option<AskId>,
) -> Result<(), StoreError> {
    let Some(ask) = ask else {
        return Ok(());
    };
    match store.transition(part.id, &Trigger::AskAnswered, env.actor) {
        Ok(_) | Err(StoreError::Refused { .. }) => {}
        Err(error) => return Err(error),
    }
    match store.answer_ask(ask, ASK_SETTLED, env.actor) {
        Err(StoreError::AskNotWaiting { .. }) => Ok(()),
        other => other,
    }
}

fn inspect(
    store: &mut Store,
    env: &Env<'_>,
    review: ReviewRow,
    enforce: bool,
) -> Result<Option<Action>> {
    let Some(part_id) = review.part_id else {
        return Ok(None);
    };
    let part = store.task(part_id)?;
    let lead = store.task(review.task_id)?;
    if matches!(
        lead.state,
        TaskState::Closing | TaskState::Closed | TaskState::Dropped
    ) {
        return Ok(None);
    }
    let Some(cause) = cause_of(store, env, &review, &part)? else {
        return Ok(None);
    };
    let outcome = if matches!(cause, Cause::WentSilent | Cause::NeverConnected) && !enforce {
        Outcome::Stalled
    } else {
        settle(store, env, &review, &lead, &part)?
    };
    Ok(Some(Action {
        review,
        lead,
        part,
        cause,
        outcome,
    }))
}

fn cause_of(
    store: &Store,
    env: &Env<'_>,
    review: &ReviewRow,
    part: &Task,
) -> Result<Option<Cause>> {
    if part.state == TaskState::Failed {
        return Ok(Some(Cause::LaunchFailed));
    }
    let open = matches!(review.state, ReviewState::Running | ReviewState::Rechecking);
    let session = store.session_of(part.id)?;
    if open
        && matches!(
            part.state,
            TaskState::Working | TaskState::NeedsUser | TaskState::Interrupted
        )
        && let Some(session) = &session
        && probe_failed_unanswered(store, &session.id)?
    {
        return Ok(Some(Cause::NoMcp));
    }
    let minutes = u64::from(env.config.reviews.stall_after_min);
    let alive = session
        .as_ref()
        .is_some_and(|session| park::session_alive(env.home, session));
    let silent = match part.state {
        TaskState::Interrupted => store.task_age_s(part.id)? >= minutes * 60,
        TaskState::Working | TaskState::NeedsUser => !alive,
        TaskState::Failed
        | TaskState::Queued
        | TaskState::Spawning
        | TaskState::Parking
        | TaskState::Parked
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Dropped
        | TaskState::Closing
        | TaskState::Closed => false,
    };
    if silent && minutes != 0 && open && store.review_idle_s(review.id)? >= minutes * 60 {
        return Ok(Some(Cause::WentSilent));
    }
    let connect = u64::from(env.config.reviews.connect_within_min);
    if connect != 0
        && review.state == ReviewState::Running
        && part.state == TaskState::Working
        && alive
        && let Some(session) = &session
        && store.session_age_s(&session.id)? >= connect * 60
        && !connected(store, review, &session.id)?
    {
        return Ok(Some(Cause::NeverConnected));
    }
    Ok(None)
}

fn probe_failed_unanswered(store: &Store, session: &str) -> Result<bool> {
    let failed = store
        .session_event(session, mcp_missing::EVENT)?
        .is_some_and(|data| data.get("ok").and_then(Value::as_bool) == Some(false));
    if !failed {
        return Ok(false);
    }
    let probe = store.session_event_id(session, mcp_missing::EVENT)?;
    let connected = store.session_event_id(session, EVENT_CONNECTED)?;
    Ok(connected.is_none_or(|connected| Some(connected) < probe))
}

/// Whether this session reached the headwork tools: it logged `reviewer-connected`, or, for a session that started before
/// that event existed, a node of the review started or finished since it started.
fn connected(store: &Store, review: &ReviewRow, session: &str) -> Result<bool> {
    Ok(store.session_event_id(session, EVENT_CONNECTED)?.is_some()
        || store.review_node_since_session(review.id, session)?)
}

fn settle(
    store: &mut Store,
    env: &Env<'_>,
    review: &ReviewRow,
    lead: &Task,
    part: &Task,
) -> Result<Outcome> {
    let mut error = None;
    if review.respawns == 0 {
        match respawn(store, env, review, lead, part) {
            Ok(name) => return Ok(Outcome::Respawned { part: name }),
            Err(failure) => error = Some(format!("{failure:#}")),
        }
    }
    store.move_review(review.id, ReviewTrigger::Fail, false, false, env.actor)?;
    end_part(store, env, lead, part);
    Ok(Outcome::Failed { error })
}

/// Drops and closes a reviewer part that still holds a session or counts as a live part of the lead (`failed` included:
/// its launch can fail while the session it started stays live), best effort: a part already ended needs nothing, and a
/// close that does not finish is left to the tick's closing stage.
fn end_part(store: &mut Store, env: &Env<'_>, lead: &Task, part: &Task) {
    let Ok(now) = store.task(part.id) else {
        return;
    };
    if matches!(
        now.state,
        TaskState::Working
            | TaskState::NeedsUser
            | TaskState::Interrupted
            | TaskState::InReview
            | TaskState::Failed
    ) && store.drop_task(part.id, env.actor).is_ok()
        && let Ok(parent) = super::review::reviewer_parent(lead)
    {
        close::close_dropped_part(store, env, parent, part.id).ok();
    }
}

fn respawn(
    store: &mut Store,
    env: &Env<'_>,
    review: &ReviewRow,
    lead: &Task,
    old: &Task,
) -> Result<String> {
    let allowed = env.config.allowed_models(env.project(lead)?);
    let loaded = load_flow(env.home.root(), &review.flow, &allowed).map_err(anyhow::Error::msg)?;
    let (Some(_), Some(head)) = (&review.base_sha, review.head_sha.clone()) else {
        bail!("review {} has no pinned commits", review.id);
    };
    let worktrees = env.worktrees(lead)?;
    let old_dir = env.task_dir(old)?;
    store.release_review_part(review.id)?;
    end_part(store, env, lead, old);
    remove_checkout(&worktrees, &old_dir);
    let slug = part_slug(store, lead)?;
    let path = env.worktree_dir(lead, slug.as_str())?;
    let path_text = slashed(&path);
    if path.exists() {
        bail!("{path_text} exists already; remove it before the review can use it");
    }
    worktrees.add_detached(&path_text, &head)?;
    let spawned = respawn_target(store, env, lead, &path, review, &loaded)
        .and_then(|target| spawn_reviewer(store, env, lead, review, &loaded, &target, slug));
    let part = match spawned {
        Ok((part, _queue)) => part,
        Err(error) => {
            worktrees.remove_detached(&path_text).ok();
            return Err(error);
        }
    };
    if let Err(error) = store.record_review_respawn(review.id, part.id, env.actor) {
        end_part(store, env, lead, &part);
        worktrees.remove_detached(&path_text).ok();
        return Err(error.into());
    }
    Ok(part.name.to_string())
}

fn remove_checkout(worktrees: &Worktrees, dir: &Path) {
    if dir.exists() {
        worktrees.remove_detached(&slashed(dir)).ok();
    }
}
