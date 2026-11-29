//! A review whose reviewer part died or went silent (`docs/review-flows.md`, "When the reviewer part dies").
//!
//! The tick finds an open review whose part failed, or sits interrupted without node progress for
//! `[reviews] stall_after_min`. The first time, the reviewer part is replaced by a new one for the same review: the
//! review keeps its state, round, nodes and findings, and the replacement is not a new start by the user. The second
//! time, or when the replacement cannot start, the review fails.

use std::path::Path;

use anyhow::{Result, bail};
use headwork_adapters::worktree::Worktrees;
use headwork_core::digest::DecidedFact;
use headwork_core::lifecycle::Trigger;
use headwork_core::review::ReviewTrigger;
use headwork_core::{Resolution, ReviewState, TaskState, UnsettledFallback};
use headwork_store::{
    AskId, EVENT_REVIEW_UNSETTLED, FindingRow, ReviewRow, Store, StoreError, Task,
};

use super::flows::load_flow;
use super::review::{part_slug, spawn_reviewer};
use super::review_loop::{resolve_disputes, respawn_target, settle_unanswered};
use super::{Env, close, park, slashed};

/// Why a reviewer part is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The part's session never launched: the task is `failed`.
    LaunchFailed,
    /// The part is interrupted or has no live session, and the review made no progress for the stall window.
    WentSilent,
}

impl Cause {
    /// The cause as the notice to the lead words it.
    #[must_use]
    pub const fn phrase(self) -> &'static str {
        match self {
            Self::LaunchFailed => "failed at launch",
            Self::WentSilent => "went silent",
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

/// The notice the implementing lead and the orchestrator get when a review failed.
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
/// dead part is handled whatever `enforce` says, as a spawn timeout is. A silent one is handled only when `enforce` is
/// on; otherwise it is reported as [`Outcome::Stalled`]. One review's failure does not stop the others.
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

/// A review whose `Dispute` ask nobody answered within `[reviews] unsettled_timeout_min`.
#[derive(Debug, Clone)]
pub struct Unsettled {
    /// The review.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// The reviewer part that asked.
    pub part: Task,
    /// The findings the ask held, as they stood before the fallback.
    pub findings: Vec<FindingRow>,
    /// What the fallback is.
    pub fallback: UnsettledFallback,
    /// Whole minutes the ask waited.
    pub waited_min: u64,
    /// Whether the fallback was applied: false while enforcement is off.
    pub applied: bool,
    /// Why the ask could not be marked answered, when it could not; the findings are settled all the same.
    pub ask_error: Option<String>,
}

/// What one look at the unanswered `Dispute` asks found and did.
#[derive(Debug, Default)]
pub struct UnsettledWatch {
    /// The reviews whose ask timed out.
    pub settled: Vec<Unsettled>,
    /// A review the watch could not handle, with why; the others were handled all the same.
    pub errors: Vec<(i64, String)>,
}

/// Settles every open review's unanswered `Dispute` ask older than `[reviews] unsettled_timeout_min`.
///
/// The fallback `[reviews] unsettled_fallback` goes through the path the user's answer takes, and the ask itself is
/// answered. Without `enforce` it only reports what it would do. One review's failure does not stop the others.
///
/// # Errors
///
/// Fails when the list of reviews cannot be read.
pub fn settle_unsettled(store: &mut Store, env: &Env<'_>, enforce: bool) -> Result<UnsettledWatch> {
    let minutes = u64::from(env.config.reviews.unsettled_timeout_min);
    let mut watch = UnsettledWatch::default();
    if minutes == 0 {
        return Ok(watch);
    }
    for review in store.reviews_with_part()? {
        if review.state != ReviewState::Asking {
            continue;
        }
        let id = review.id;
        match unsettle(store, env, review, minutes, enforce) {
            Ok(Some(done)) => watch.settled.push(done),
            Ok(None) => {}
            Err(error) => watch.errors.push((id, format!("{error:#}"))),
        }
    }
    Ok(watch)
}

fn unsettle(
    store: &mut Store,
    env: &Env<'_>,
    review: ReviewRow,
    minutes: u64,
    enforce: bool,
) -> Result<Option<Unsettled>> {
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
    let ask = match &session {
        Some(session) => store.open_ask_of(&session.id)?,
        None => None,
    };
    let waited_s = match ask {
        Some(ask) => store.ask_age_s(ask)?,
        None => store.review_idle_s(review.id)?,
    };
    if waited_s < minutes * 60 {
        return Ok(None);
    }
    let fallback = env.config.reviews.unsettled_fallback;
    let all = store.review_findings(review.id)?;
    let asked: Vec<FindingRow> = all
        .iter()
        .filter(|row| row.resolution == Some(Resolution::Asked))
        .cloned()
        .collect();
    if asked.is_empty() {
        let decided = all.iter().any(|row| {
            matches!(
                row.resolution,
                Some(Resolution::UserKept | Resolution::UserDropped)
            )
        });
        if enforce && decided {
            let fallback = env.config.reviews.unsettled_fallback;
            let failed = answer_open_ask(store, env, &part, ask, waited_s / 60, fallback);
            resolve_disputes(store, env, &part, &[])?;
            if let Some(error) = failed {
                bail!(
                    "the ask of review {} could not be marked answered: {error}",
                    review.id
                );
            }
        }
        return Ok(None);
    }
    let waited_min = waited_s / 60;
    let mut ask_error = None;
    if enforce {
        for finding in &asked {
            if store.unsettled_logged(review.id, finding.id)? {
                continue;
            }
            let fact = DecidedFact {
                review: review.id,
                lead: lead.name.to_string(),
                finding: finding.id,
                summary: finding.summary.clone(),
                fallback,
                waited_min,
            };
            store.append_event(
                env.actor,
                Some(lead.id),
                session.as_ref().map(|session| session.id.as_str()),
                EVENT_REVIEW_UNSETTLED,
                &serde_json::to_value(&fact)?,
            )?;
        }
        settle_unanswered(store, &part, fallback)?;
        ask_error = answer_open_ask(store, env, &part, ask, waited_min, fallback);
        resolve_disputes(store, env, &part, &[])?;
    }
    Ok(Some(Unsettled {
        review,
        lead,
        part,
        findings: asked,
        fallback,
        waited_min,
        applied: enforce,
        ask_error,
    }))
}

/// Takes the part out of `needs_user` and marks its open ask answered with the fallback, in that order, so a failure
/// between the two leaves the ask open for the next tick to finish; the reason it could not, when it could not.
fn answer_open_ask(
    store: &mut Store,
    env: &Env<'_>,
    part: &Task,
    ask: Option<AskId>,
    waited_min: u64,
    fallback: UnsettledFallback,
) -> Option<String> {
    let ask = ask?;
    let answer = format!(
        "headwork fallback after {waited_min} min: {}",
        fallback.as_str()
    );
    let moved = match store.transition(part.id, &Trigger::AskAnswered, env.actor) {
        Ok(_) | Err(StoreError::Refused { .. }) => Ok(()),
        Err(error) => Err(error),
    };
    moved
        .and_then(|()| store.answer_ask(ask, &answer, env.actor))
        .err()
        .map(|error| error.to_string())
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
    let outcome = if cause == Cause::WentSilent && !enforce {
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
    let minutes = u64::from(env.config.reviews.stall_after_min);
    let silent = match part.state {
        TaskState::Failed => return Ok(Some(Cause::LaunchFailed)),
        TaskState::Interrupted => store.task_age_s(part.id)? >= minutes * 60,
        TaskState::Working | TaskState::NeedsUser => !store
            .session_of(part.id)?
            .as_ref()
            .is_some_and(park::session_alive),
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Parking
        | TaskState::Parked
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Dropped
        | TaskState::Closing
        | TaskState::Closed => false,
    };
    if !silent
        || minutes == 0
        || !matches!(review.state, ReviewState::Running | ReviewState::Rechecking)
    {
        return Ok(None);
    }
    if store.review_idle_s(review.id)? >= minutes * 60 {
        Ok(Some(Cause::WentSilent))
    } else {
        Ok(None)
    }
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

/// Drops and closes a reviewer part that still holds a session, best effort: a part already ended or failed needs
/// nothing, and a close that does not finish is left to the tick's closing stage.
fn end_part(store: &mut Store, env: &Env<'_>, lead: &Task, part: &Task) {
    let Ok(now) = store.task(part.id) else {
        return;
    };
    if matches!(
        now.state,
        TaskState::Working | TaskState::NeedsUser | TaskState::Interrupted | TaskState::InReview
    ) && store.drop_task(part.id, env.actor).is_ok()
    {
        close::close_dropped_part(store, env, lead.id, part.id).ok();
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
