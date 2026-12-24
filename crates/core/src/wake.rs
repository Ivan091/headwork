//! Whether a part will wake its lead: the one rule the `Stop` gate and the tick share
//! (`docs/decisions/2026-12-24-a-part-that-wakes-its-lead.md`).

use std::fmt;

use crate::vocabulary::{ReviewState, TaskState};

/// What the rule reads about one part that is not closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartFacts {
    /// Where the part's task is.
    pub state: TaskState,
    /// The lead's open review, when the part is its current reviewer: the review's id and state.
    pub review: Option<(i64, ReviewState)>,
    /// The part's live session had no hook event for [`crate::ladder::QUIET_NUDGE_S`], no ask of it is open, it does not
    /// wait on a dialog, and it runs no job, background work or shell.
    pub quiet: bool,
}

/// Why a part will not wake its lead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoWake {
    /// The review it runs delivered its findings: the lead owes the answers.
    Delivered(i64),
    /// The part failed.
    Failed,
    /// The part was dropped and is not closed yet.
    Dropped,
    /// The part was interrupted.
    Interrupted,
    /// The part is closing or closed.
    Closing,
    /// The part sits quiet.
    Quiet,
}

impl fmt::Display for NoWake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Delivered(id) => write!(
                f,
                "review {id} delivered its findings and waits for your answers"
            ),
            Self::Failed => f.write_str("it failed"),
            Self::Dropped => f.write_str("it was dropped and is not closed yet"),
            Self::Interrupted => f.write_str("it was interrupted"),
            Self::Closing => f.write_str("it is closing"),
            Self::Quiet => f.write_str("it has been quiet with nothing running"),
        }
    }
}

/// Whether the part will wake its lead; `lead_merged` says the lead's pull request merged with none left open, or its task
/// is `merged`: the close follows the last closing part.
///
/// The reviewer of an open review wakes its lead until the findings are delivered, even when it failed or was
/// interrupted: the review watch replaces it or tells the lead.
///
/// # Errors
///
/// Returns why the part will not wake the lead.
pub const fn part_wakes(part: &PartFacts, lead_merged: bool) -> Result<(), NoWake> {
    match part.review {
        Some((id, ReviewState::Delivered)) => return Err(NoWake::Delivered(id)),
        Some((_, review))
            if review.is_open()
                && matches!(part.state, TaskState::Failed | TaskState::Interrupted) =>
        {
            return Ok(());
        }
        Some(_) | None => {}
    }
    match part.state {
        TaskState::Failed => Err(NoWake::Failed),
        TaskState::Dropped => Err(NoWake::Dropped),
        TaskState::Interrupted => Err(NoWake::Interrupted),
        TaskState::Closed => Err(NoWake::Closing),
        TaskState::Closing if !lead_merged => Err(NoWake::Closing),
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Closing
        | TaskState::Parking
        | TaskState::Parked => {
            if part.quiet {
                Err(NoWake::Quiet)
            } else {
                Ok(())
            }
        }
    }
}

/// A part that will not wake its lead, to name to the lead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalledPart {
    /// The part's task name.
    pub name: String,
    /// Why.
    pub why: NoWake,
}

impl StalledPart {
    /// What the lead can do about the part, when there is anything.
    #[must_use]
    pub const fn way_out(&self) -> Option<&'static str> {
        match self.why {
            NoWake::Delivered(_) => Some("answer the findings with `review_resolve`"),
            NoWake::Failed | NoWake::Interrupted | NoWake::Quiet => {
                Some("message it or drop it with `part_drop`")
            }
            NoWake::Dropped | NoWake::Closing => None,
        }
    }
}

impl fmt::Display for StalledPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} will not wake you: {}", self.name, self.why)?;
        self.way_out().map_or(Ok(()), |way| write!(f, "; {way}"))
    }
}

/// What the parts of a lead come to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeadParts {
    /// At least one part will wake the lead.
    pub wakes: bool,
    /// The part to name when none will: a delivered review first, else the first that is not closing. None when the lead
    /// has no open part or only closing ones.
    pub stalled: Option<StalledPart>,
}

impl LeadParts {
    /// Applies [`part_wakes`] to every part that is not closed, oldest first.
    #[must_use]
    pub fn of(parts: impl IntoIterator<Item = (String, PartFacts)>, lead_merged: bool) -> Self {
        let mut stalled: Option<StalledPart> = None;
        for (name, facts) in parts {
            let Err(why) = part_wakes(&facts, lead_merged) else {
                return Self {
                    wakes: true,
                    stalled: None,
                };
            };
            let better = stalled.as_ref().map(|held| held.why).map_or_else(
                || why != NoWake::Closing,
                |held| matches!(why, NoWake::Delivered(_)) && !matches!(held, NoWake::Delivered(_)),
            );
            if better {
                stalled = Some(StalledPart { name, why });
            }
        }
        Self {
            wakes: false,
            stalled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(state: TaskState, review: Option<ReviewState>, quiet: bool) -> PartFacts {
        PartFacts {
            state,
            review: review.map(|review| (4, review)),
            quiet,
        }
    }

    fn expected(
        state: TaskState,
        review: Option<ReviewState>,
        lead_merged: bool,
        quiet: bool,
    ) -> Result<(), NoWake> {
        use ReviewState as R;
        use TaskState as T;
        let open_review = matches!(
            review,
            Some(R::Requested | R::Running | R::Rechecking | R::Asking)
        );
        let base = match state {
            _ if review == Some(R::Delivered) => return Err(NoWake::Delivered(4)),
            T::Failed | T::Interrupted if open_review => return Ok(()),
            T::Failed => Err(NoWake::Failed),
            T::Dropped => Err(NoWake::Dropped),
            T::Interrupted => Err(NoWake::Interrupted),
            T::Closing if !lead_merged => Err(NoWake::Closing),
            T::Closed => Err(NoWake::Closing),
            T::Closing
            | T::Queued
            | T::Spawning
            | T::Working
            | T::NeedsUser
            | T::InReview
            | T::Merged
            | T::Parking
            | T::Parked => Ok(()),
        };
        base.and(if quiet { Err(NoWake::Quiet) } else { Ok(()) })
    }

    #[test]
    fn every_state_review_lead_and_quiet_combination() {
        let reviews: Vec<Option<ReviewState>> = std::iter::once(None)
            .chain(ReviewState::ALL.iter().copied().map(Some))
            .collect();
        for &state in TaskState::ALL {
            for &review in &reviews {
                for lead_merged in [false, true] {
                    for quiet in [false, true] {
                        assert_eq!(
                            part_wakes(&facts(state, review, quiet), lead_merged),
                            expected(state, review, lead_merged, quiet),
                            "{state} {review:?} merged={lead_merged} quiet={quiet}"
                        );
                    }
                }
            }
        }
    }

    fn named(name: &str, state: TaskState, review: Option<ReviewState>) -> (String, PartFacts) {
        (name.to_owned(), facts(state, review, false))
    }

    #[test]
    fn one_waking_part_excuses_the_lead() {
        let parts = [
            named("a", TaskState::Failed, None),
            named("b", TaskState::Working, None),
        ];
        assert_eq!(
            LeadParts::of(parts, false),
            LeadParts {
                wakes: true,
                stalled: None
            },
            "b wakes"
        );
    }

    #[test]
    fn a_delivered_review_is_named_before_other_parts() {
        let parts = [
            named("a", TaskState::Failed, None),
            named("b", TaskState::Working, Some(ReviewState::Delivered)),
        ];
        let got = LeadParts::of(parts, false);
        assert_eq!(
            got.stalled.map(|part| part.to_string()),
            Some(
                "b will not wake you: review 4 delivered its findings and waits for your answers; answer the findings \
                 with `review_resolve`"
                    .to_owned()
            ),
            "the review"
        );
    }

    #[test]
    fn closing_parts_alone_name_nobody() {
        let parts = [named("a", TaskState::Closing, None)];
        assert_eq!(LeadParts::of(parts, false), LeadParts::default(), "closing");
        assert_eq!(LeadParts::of([], false), LeadParts::default(), "none");
    }
}
