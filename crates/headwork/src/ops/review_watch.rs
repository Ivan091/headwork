//! A review whose reviewer part died or went silent (`docs/review-flows.md`, "When the reviewer part dies").
//!
//! The tick finds an open review whose part failed, was ended, or sits interrupted without node progress for
//! `[reviews] stall_after_min`. The first time, the reviewer part is replaced by a new one for the same review: the
//! review keeps its state, round, nodes and findings, and the replacement is not a new start by the user. The second
//! time, or when the replacement cannot start, the review fails.

use std::path::Path;

use anyhow::{Result, bail};
use headwork_adapters::worktree::Worktrees;
use headwork_core::review::{ReviewTarget, ReviewTrigger};
use headwork_core::{ReviewState, TaskState};
use headwork_store::{ReviewRow, Store, Task};

use super::flows::load_flow;
use super::review::{part_slug, spawn_reviewer};
use super::{Env, close, park, slashed};

/// Why a reviewer part is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The part's session never launched: the task is `failed`.
    LaunchFailed,
    /// The part was dropped or closed while its review stayed open.
    Ended,
    /// The part is interrupted or has no live session, and the review made no progress for the stall window.
    WentSilent,
}

impl Cause {
    /// The cause as the notice to the lead words it.
    #[must_use]
    pub const fn phrase(self) -> &'static str {
        match self {
            Self::LaunchFailed => "failed at launch",
            Self::Ended => "was ended",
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
        "headwork: review {} of {} failed: its reviewer part {} {} {why}. The review is over; your `done` no longer          waits on it. Ask the user whether to request a new review (`review <level>` in your tab) or go on without one.",
        action.review.id,
        action.lead.name,
        action.part.name,
        action.cause.phrase()
    )
}

/// Looks at every open review with a reviewer part and replaces or fails the ones whose part is gone.
///
/// A dead part (`failed`, `dropped`, `closing`, `closed`) is handled whatever `enforce` says, as a spawn timeout is. A
/// stalled one is handled only when `enforce` is on; otherwise it is reported as [`Outcome::Stalled`].
///
/// # Errors
///
/// Fails when the store fails.
pub fn watch(store: &mut Store, env: &Env<'_>, enforce: bool) -> Result<Vec<Action>> {
    let mut actions = Vec::new();
    for review in store.reviews_with_part()? {
        let Some(part_id) = review.part_id else {
            continue;
        };
        let part = store.task(part_id)?;
        let lead = store.task(review.task_id)?;
        if matches!(
            lead.state,
            TaskState::Closing | TaskState::Closed | TaskState::Dropped
        ) {
            continue;
        }
        let Some(cause) = cause_of(store, env, &review, &part)? else {
            continue;
        };
        let outcome = if cause == Cause::WentSilent && !enforce {
            Outcome::Stalled
        } else {
            settle(store, env, &review, &lead, &part)?
        };
        actions.push(Action {
            review,
            lead,
            part,
            cause,
            outcome,
        });
    }
    Ok(actions)
}

fn cause_of(
    store: &Store,
    env: &Env<'_>,
    review: &ReviewRow,
    part: &Task,
) -> Result<Option<Cause>> {
    let silent = match part.state {
        TaskState::Failed => return Ok(Some(Cause::LaunchFailed)),
        TaskState::Dropped | TaskState::Closing | TaskState::Closed => {
            return Ok(Some(Cause::Ended));
        }
        TaskState::Interrupted => true,
        TaskState::Working | TaskState::NeedsUser => !store
            .session_of(part.id)?
            .as_ref()
            .is_some_and(park::session_alive),
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Parking
        | TaskState::Parked
        | TaskState::InReview
        | TaskState::Merged => false,
    };
    let minutes = env.config.reviews.stall_after_min;
    if !silent
        || minutes == 0
        || !matches!(review.state, ReviewState::Running | ReviewState::Rechecking)
    {
        return Ok(None);
    }
    if store.review_idle_s(review.id)? >= u64::from(minutes) * 60 {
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
    Ok(Outcome::Failed { error })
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
    let (Some(base), Some(head)) = (review.base_sha.clone(), review.head_sha.clone()) else {
        bail!("review {} has no pinned commits", review.id);
    };
    let (base, fixes_only) = match &review.round_base_sha {
        Some(round_base) if review.round > 1 => (round_base.clone(), true),
        Some(_) | None => (base, false),
    };
    let lead_dir = env.task_dir(lead)?;
    let worktrees = env.worktrees(lead)?;
    let old_dir = env.task_dir(old)?;
    store.release_review_part(review.id)?;
    if matches!(
        old.state,
        TaskState::Working | TaskState::NeedsUser | TaskState::Interrupted | TaskState::InReview
    ) && store.drop_task(old.id, env.actor).is_ok()
    {
        close::close_dropped_part(store, env, lead.id, old.id).ok();
    }
    remove_checkout(&worktrees, &old_dir);
    let slug = part_slug(store, lead)?;
    let path = env.worktree_dir(lead, slug.as_str())?;
    let path_text = slashed(&path);
    if path.exists() {
        bail!("{path_text} exists already; remove it before the review can use it");
    }
    worktrees.add_detached(&path_text, &head)?;
    let changed = worktrees
        .changed_files(&lead_dir, &base, &head)
        .unwrap_or_default();
    let target = ReviewTarget {
        kind: loaded.flow.target(),
        base,
        head,
        worktree: path_text.clone(),
        changed,
        fixes_only,
    };
    match spawn_reviewer(store, env, lead, review, &loaded, &target, slug) {
        Ok((part, _queue)) => {
            store.record_review_respawn(review.id, part.id, env.actor)?;
            Ok(part.name.to_string())
        }
        Err(error) => {
            worktrees.remove_detached(&path_text).ok();
            Err(error)
        }
    }
}

fn remove_checkout(worktrees: &Worktrees, dir: &Path) {
    if dir.exists() {
        worktrees.remove_detached(&slashed(dir)).ok();
    }
}
