//! What a review leaves that holds its implementing lead open (`docs/review-flows.md`, "What holds a lead after its
//! review").
//!
//! A reviewer part whose review finished is told to close itself; when it is still open
//! [`FINISHED_PART_GRACE_MIN`] minutes after the finish, the tick drops and closes it, so the lead's `done` stops
//! refusing `lead-parts-live`. A review left `requested` with no reviewer part for [`UNSTARTED_AFTER_MIN`] minutes is
//! cancelled once nothing is left to review (`headwork_core::review::cancels_unstarted`), so the lead's `done` stops refusing
//! `review-open`. The tick never starts one: the lead was told why its start failed, and starts it with `review_start`.

use anyhow::Result;
use headwork_core::TaskState;
use headwork_core::review::{UnstartedFacts, cancels_unstarted, closes_finished_part};
use headwork_store::{ReviewRow, Store, Task};

use super::review_loop::cancel_open;
use super::{Env, close};

/// Minutes after its review finished that a reviewer part still open is closed by the tick.
pub const FINISHED_PART_GRACE_MIN: u32 = 10;

/// Minutes a review may stay `requested` with no reviewer part before the tick may cancel it.
pub const UNSTARTED_AFTER_MIN: u32 = 30;

/// Minutes after its request that the review of a working lead with no pull request is cancelled.
pub const UNSTARTED_GIVE_UP_MIN: u32 = 60;

/// A reviewer part of a finished review that the tick closed.
#[derive(Debug, Clone)]
pub struct ClosedPart {
    /// The finished review.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// The reviewer part, as it stood before the close.
    pub part: Task,
}

impl ClosedPart {
    /// The notice the implementing lead gets.
    #[must_use]
    pub fn notice(&self) -> String {
        format!(
            "headwork: review {} is done and its reviewer part {} did not close itself, so headwork closed it; your \
             `done` no longer waits on it.",
            self.review.id, self.part.name
        )
    }
}

/// A review left `requested` that the tick cancelled.
#[derive(Debug, Clone)]
pub struct CancelledReview {
    /// The review, as it stood before.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// Why.
    pub why: String,
}

impl CancelledReview {
    /// The notice the implementing lead gets.
    #[must_use]
    pub fn notice(&self) -> String {
        format!(
            "headwork: review {} never started and was cancelled ({}); your `done` no longer waits on it. No answer is \
             needed; say in your final line that the review did not run.",
            self.review.id, self.why
        )
    }
}

/// What one look at the review leftovers found and did.
#[derive(Debug, Default)]
pub struct Leftovers {
    /// Reviewer parts of finished reviews that were closed.
    pub closed: Vec<ClosedPart>,
    /// Reviews left `requested` that were cancelled.
    pub cancelled: Vec<CancelledReview>,
    /// A review the look could not handle, with why; the others were handled all the same.
    pub errors: Vec<(i64, anyhow::Error)>,
}

/// Closes the reviewer parts finished reviews left open, and cancels the reviews left `requested` with nothing to review.
///
/// A part closes [`FINISHED_PART_GRACE_MIN`] minutes after its review finished; a review counts as left `requested` after
/// [`UNSTARTED_AFTER_MIN`] minutes. One review's failure does not stop the others.
///
/// # Errors
///
/// Fails when a list of reviews cannot be read.
pub fn tidy(store: &mut Store, env: &Env<'_>) -> Result<Leftovers> {
    let mut leftovers = Leftovers::default();
    for review in store.finished_reviews_with_open_part(FINISHED_PART_GRACE_MIN)? {
        let id = review.id;
        match close_part(store, env, review) {
            Ok(Some(closed)) => leftovers.closed.push(closed),
            Ok(None) => {}
            Err(error) => leftovers.errors.push((id, error)),
        }
    }
    let given_up: Vec<i64> = store
        .unstarted_reviews(UNSTARTED_GIVE_UP_MIN)?
        .into_iter()
        .map(|review| review.id)
        .collect();
    for review in store.unstarted_reviews(UNSTARTED_AFTER_MIN)? {
        let id = review.id;
        match cancel_unstarted(store, env, review, given_up.contains(&id)) {
            Ok(Some(cancelled)) => leftovers.cancelled.push(cancelled),
            Ok(None) => {}
            Err(error) => leftovers.errors.push((id, error)),
        }
    }
    Ok(leftovers)
}

fn close_part(store: &mut Store, env: &Env<'_>, review: ReviewRow) -> Result<Option<ClosedPart>> {
    let Some(part_id) = review.part_id else {
        return Ok(None);
    };
    let part = store.task(part_id)?;
    let lead = store.task(review.task_id)?;
    let Some(parent) = lead.shape.review_host(lead.id) else {
        return Ok(None);
    };
    if part.shape.parent() != Some(parent) || !closes_finished_part(part.state) {
        return Ok(None);
    }
    if part.state != TaskState::Dropped {
        store.drop_task(part.id, env.actor)?;
    }
    close::close_dropped_part(store, env, parent, part.id)?;
    Ok(Some(ClosedPart { review, lead, part }))
}

fn cancel_unstarted(
    store: &mut Store,
    env: &Env<'_>,
    review: ReviewRow,
    given_up: bool,
) -> Result<Option<CancelledReview>> {
    let lead = store.task(review.task_id)?;
    let prs = store.recorded_prs(lead.id)?;
    let count = |state: &str| prs.iter().filter(|pr| pr.state == state).count();
    if !cancels_unstarted(UnstartedFacts {
        lead: lead.state,
        open_prs: count("open"),
        merged_prs: count("merged"),
        recorded_prs: prs.len(),
        given_up,
    }) {
        return Ok(None);
    }
    cancel_open(store, &lead, env.actor)?;
    let why = if prs.is_empty() && lead.state == TaskState::Working {
        format!(
            "the task has no pull request and nothing to review after {UNSTARTED_GIVE_UP_MIN} min"
        )
    } else {
        "the work merged before the review started".to_owned()
    };
    Ok(Some(CancelledReview { review, lead, why }))
}
