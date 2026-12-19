//! What a review leaves that holds its implementing lead open, decided from the facts the tick has
//! (`docs/review-flows.md`, section 17).

use crate::vocabulary::TaskState;

/// Whether the tick closes a reviewer part whose review is `done`.
///
/// A part that is over (`closing`, `closed`) needs nothing; one that waits in the queue, starts, or is parked or parking
/// belongs to the queue and to `park` and `resume`. Every other state, `failed` and `dropped` included, still counts
/// as a live part of the lead (`lead-parts-live`) and nothing else would close it.
#[must_use]
pub const fn closes_finished_part(part: TaskState) -> bool {
    match part {
        TaskState::Working
        | TaskState::NeedsUser
        | TaskState::Interrupted
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Dropped
        | TaskState::Failed => true,
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Parking
        | TaskState::Parked
        | TaskState::Closing
        | TaskState::Closed => false,
    }
}

/// What the tick does about a review left `requested` with no reviewer part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnstartedStep {
    /// Leave it: the lead still works, is parked or interrupted, or is over and its close cancels the review.
    Wait,
    /// Start it on the lead's committed `HEAD`: the lead is in review and done with the work.
    Start,
    /// Cancel it: the lead's work merged and nothing is left to review.
    Cancel,
}

/// The lead's facts for [`unstarted_step`]: its state and how many of its recorded pull requests are open and merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnstartedFacts {
    /// The implementing lead's state.
    pub lead: TaskState,
    /// Its recorded pull requests last seen open.
    pub open_prs: usize,
    /// Its recorded pull requests last seen merged.
    pub merged_prs: usize,
    /// Every pull request recorded for it, whatever its state.
    pub recorded_prs: usize,
    /// The review has waited past the give-up time.
    pub given_up: bool,
}

/// Decides what happens to a review left `requested` with no reviewer part past the wait.
///
/// A lead that is over is left to its close, which cancels the review. Merged work (the lead is `merged`, or a pull
/// request merged and none is open) cancels the review. A `working` lead with no pull request recorded, once the review
/// has waited past the give-up time, has nothing to review: that cancels it too. Only a lead `in_review` starts it: a
/// `working` lead may still be fixing CI or feedback, and a review then would look at half-done work.
#[must_use]
pub const fn unstarted_step(facts: UnstartedFacts) -> UnstartedStep {
    let pr_merged = facts.merged_prs > 0 && facts.open_prs == 0;
    match facts.lead {
        TaskState::Closing | TaskState::Closed | TaskState::Dropped | TaskState::Failed => {
            UnstartedStep::Wait
        }
        TaskState::Merged => UnstartedStep::Cancel,
        _ if pr_merged => UnstartedStep::Cancel,
        TaskState::Working if facts.recorded_prs == 0 && facts.given_up => UnstartedStep::Cancel,
        TaskState::InReview => UnstartedStep::Start,
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::Interrupted
        | TaskState::Parking
        | TaskState::Parked => UnstartedStep::Wait,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [TaskState; 13] = [
        TaskState::Queued,
        TaskState::Spawning,
        TaskState::Working,
        TaskState::NeedsUser,
        TaskState::Interrupted,
        TaskState::InReview,
        TaskState::Merged,
        TaskState::Parking,
        TaskState::Parked,
        TaskState::Dropped,
        TaskState::Failed,
        TaskState::Closing,
        TaskState::Closed,
    ];

    #[test]
    fn finished_parts_close_unless_queued_parked_or_over() {
        let kept = [
            TaskState::Queued,
            TaskState::Spawning,
            TaskState::Parking,
            TaskState::Parked,
            TaskState::Closing,
            TaskState::Closed,
        ];
        for state in ALL {
            assert_eq!(
                closes_finished_part(state),
                !kept.contains(&state),
                "{state}"
            );
        }
    }

    fn facts(lead: TaskState, open_prs: usize, merged_prs: usize) -> UnstartedFacts {
        UnstartedFacts {
            lead,
            open_prs,
            merged_prs,
            recorded_prs: open_prs + merged_prs,
            given_up: false,
        }
    }

    fn given_up(lead: TaskState, recorded_prs: usize) -> UnstartedFacts {
        UnstartedFacts {
            given_up: true,
            recorded_prs,
            ..facts(lead, 0, 0)
        }
    }

    #[test]
    fn unstarted_steps() {
        let cases = [
            (
                facts(TaskState::Merged, 0, 0),
                UnstartedStep::Cancel,
                "merged lead, no PR recorded",
            ),
            (
                facts(TaskState::Merged, 1, 0),
                UnstartedStep::Cancel,
                "merged lead, stale open PR",
            ),
            (
                facts(TaskState::Working, 0, 1),
                UnstartedStep::Cancel,
                "working lead, its PR merged",
            ),
            (
                facts(TaskState::InReview, 0, 2),
                UnstartedStep::Cancel,
                "every PR merged",
            ),
            (
                facts(TaskState::InReview, 1, 1),
                UnstartedStep::Start,
                "one merged, one still open",
            ),
            (
                facts(TaskState::InReview, 1, 0),
                UnstartedStep::Start,
                "PR open",
            ),
            (
                facts(TaskState::InReview, 0, 0),
                UnstartedStep::Start,
                "in review, PR not recorded yet",
            ),
            (
                facts(TaskState::Working, 1, 0),
                UnstartedStep::Wait,
                "working with a PR open",
            ),
            (
                facts(TaskState::Working, 0, 0),
                UnstartedStep::Wait,
                "working, no PR",
            ),
            (
                given_up(TaskState::Working, 0),
                UnstartedStep::Cancel,
                "working, no PR, past the give-up time",
            ),
            (
                given_up(TaskState::Working, 1),
                UnstartedStep::Wait,
                "working, a closed PR recorded, past the give-up time",
            ),
            (
                given_up(TaskState::Interrupted, 0),
                UnstartedStep::Wait,
                "interrupted, no PR, past the give-up time",
            ),
            (
                facts(TaskState::Interrupted, 1, 0),
                UnstartedStep::Wait,
                "interrupted",
            ),
            (
                facts(TaskState::Parked, 1, 0),
                UnstartedStep::Wait,
                "parked",
            ),
            (
                facts(TaskState::NeedsUser, 1, 0),
                UnstartedStep::Wait,
                "asking the user",
            ),
            (
                facts(TaskState::Closing, 0, 1),
                UnstartedStep::Wait,
                "closing",
            ),
            (
                facts(TaskState::Dropped, 0, 1),
                UnstartedStep::Wait,
                "dropped",
            ),
            (
                facts(TaskState::Failed, 0, 0),
                UnstartedStep::Wait,
                "failed",
            ),
            (
                facts(TaskState::Closed, 0, 1),
                UnstartedStep::Wait,
                "closed",
            ),
        ];
        for (facts, want, why) in cases {
            assert_eq!(unstarted_step(facts), want, "{why}");
        }
    }
}
