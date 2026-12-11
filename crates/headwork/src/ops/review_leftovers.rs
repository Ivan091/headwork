//! What a review leaves that holds its implementing lead open (`docs/review-flows.md`, "What holds a lead after its
//! review").
//!
//! A reviewer part whose review finished is told to close itself; when it is still open
//! [`FINISHED_PART_GRACE_MIN`] minutes after the finish, the tick drops and closes it, so the lead's `done` stops
//! refusing `lead-parts-live`. A review left `requested` with no reviewer part for [`UNSTARTED_AFTER_MIN`] minutes is
//! cancelled when the lead's work already merged, started when the lead is `in_review`, and left alone otherwise
//! (`headwork_core::review::unstarted_step`); so the lead's `done` stops refusing `review-open`. A start that fails is
//! tried again on every tick and cancels the review only once it was requested [`UNSTARTED_GIVE_UP_MIN`] minutes ago.
//! Both act whatever `[hooks] enforce` says, as the dead-part watch does: nothing else resolves either state.

use anyhow::Result;
use headwork_core::TaskState;
use headwork_core::review::{UnstartedFacts, UnstartedStep, closes_finished_part, unstarted_step};
use headwork_store::{ReviewRow, Store, Task};

use super::review::{StartMode, start_in};
use super::review_loop::cancel_open;
use super::{Env, close};

/// Minutes after its review finished that a reviewer part still open is closed by the tick.
pub const FINISHED_PART_GRACE_MIN: u32 = 10;

/// Minutes a review may stay `requested` with no reviewer part before the tick starts or cancels it.
pub const UNSTARTED_AFTER_MIN: u32 = 30;

/// Minutes after its request that a review whose automatic start keeps failing is cancelled instead of tried again.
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

/// What the tick did about a review left `requested`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unstarted {
    /// The review started as this reviewer part.
    Started {
        /// The new part's task name.
        part: String,
    },
    /// The review was cancelled.
    Cancelled {
        /// Why.
        why: String,
    },
}

/// A review left `requested` that the tick started or cancelled.
#[derive(Debug, Clone)]
pub struct UnstartedAction {
    /// The review, as it stood before.
    pub review: ReviewRow,
    /// The implementing lead.
    pub lead: Task,
    /// What was done.
    pub outcome: Unstarted,
}

impl UnstartedAction {
    /// The notice the implementing lead gets.
    #[must_use]
    pub fn notice(&self) -> String {
        match &self.outcome {
            Unstarted::Started { part } => format!(
                "headwork: review {} waited {UNSTARTED_AFTER_MIN} min without starting while you are in review, so \
                 headwork started it as the part `{part}` on your committed HEAD. Wait for its findings.",
                self.review.id
            ),
            Unstarted::Cancelled { why } => format!(
                "headwork: review {} never started and was cancelled ({why}); your `done` \
 no longer waits on it. No answer is needed; say in your final line that the review did not run.",
                self.review.id
            ),
        }
    }
}

/// What one look at the review leftovers found and did.
#[derive(Debug, Default)]
pub struct Leftovers {
    /// Reviewer parts of finished reviews that were closed.
    pub closed: Vec<ClosedPart>,
    /// Reviews left `requested` that were started or cancelled.
    pub unstarted: Vec<UnstartedAction>,
    /// A review the look could not handle, with why; the others were handled all the same.
    pub errors: Vec<(i64, String)>,
}

/// Closes the reviewer parts finished reviews left open, and starts or cancels the reviews left `requested`.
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
            Err(error) => leftovers.errors.push((id, format!("{error:#}"))),
        }
    }
    let given_up: Vec<i64> = store
        .unstarted_reviews(UNSTARTED_GIVE_UP_MIN)?
        .into_iter()
        .map(|review| review.id)
        .collect();
    for review in store.unstarted_reviews(UNSTARTED_AFTER_MIN)? {
        let id = review.id;
        match settle_unstarted(store, env, review, given_up.contains(&id)) {
            Ok(Some(action)) => leftovers.unstarted.push(action),
            Ok(None) => {}
            Err(error) => leftovers.errors.push((id, format!("{error:#}"))),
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

fn settle_unstarted(
    store: &mut Store,
    env: &Env<'_>,
    review: ReviewRow,
    give_up: bool,
) -> Result<Option<UnstartedAction>> {
    let lead = store.task(review.task_id)?;
    let prs = store.recorded_prs(lead.id)?;
    let count = |state: &str| prs.iter().filter(|pr| pr.state == state).count();
    let step = unstarted_step(UnstartedFacts {
        lead: lead.state,
        open_prs: count("open"),
        merged_prs: count("merged"),
        recorded_prs: prs.len(),
        given_up: give_up,
    });
    let outcome = match step {
        UnstartedStep::Wait => return Ok(None),
        UnstartedStep::Cancel => cancel(
            store,
            env,
            &lead,
            if lead.state == TaskState::Working {
                format!(
                    "the task has no pull request and nothing to review after {UNSTARTED_GIVE_UP_MIN} min"
                )
            } else {
                "the work merged before the review started".to_owned()
            },
        )?,
        UnstartedStep::Start => match start_in(store, env, &lead, StartMode::Auto) {
            Ok(started) => Unstarted::Started { part: started.part },
            Err(error) if format!("{error:#}").starts_with("review-empty") => cancel(
                store,
                env,
                &lead,
                format!("there is nothing to review: {error:#}"),
            )?,
            Err(error) if give_up => cancel(
                store,
                env,
                &lead,
                format!(
                    "its automatic start kept failing for {UNSTARTED_GIVE_UP_MIN} min: {error:#}"
                ),
            )?,
            Err(error) => {
                return Err(error.context("the automatic start failed; the next tick tries again"));
            }
        },
    };
    Ok(Some(UnstartedAction {
        review,
        lead,
        outcome,
    }))
}

fn cancel(store: &mut Store, env: &Env<'_>, lead: &Task, why: String) -> Result<Unstarted> {
    cancel_open(store, lead, env.actor)?;
    Ok(Unstarted::Cancelled { why })
}
