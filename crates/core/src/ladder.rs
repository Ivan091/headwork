//! The failure retry ladder of a stalled session (grill decision 12 of #223).
//!
//! One nudge, a restart from its recap, one Opus retry for a task that is not on Opus, then the task is blocked `failed`
//! and the user gets one push. The ladder is pure: the tick reads what was done from the event log and asks [`next_rung`] what is due.

use serde::{Deserialize, Serialize};

use crate::stuck::StuckCause;
use crate::vocabulary::Model;

/// Seconds a stall must have stood before the nudge. The `stuck` finding is raised only after the session was already
/// quiet for the watch limit, so this is on top of that.
pub const NUDGE_AFTER_S: u64 = 300;

/// Seconds a stall must have stood, nudge or not, before the session is restarted from its recap, and again before each
/// later rung of a restarted session's fresh stall.
pub const RUNG_AFTER_S: u64 = 1200;

/// One step of the ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rung {
    /// A line typed into the quiet pane.
    Nudge,
    /// The session is ended and a new one starts from the brief and the recap.
    Restart,
    /// The same restart, on Opus.
    OpusRetry,
    /// The task is blocked `failed` and the user is told once.
    Failed,
}

impl Rung {
    /// The word logged in the `ladder` event.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Nudge => "nudge",
            Self::Restart => "restart",
            Self::OpusRetry => "opus-retry",
            Self::Failed => "failed",
        }
    }

    /// The rung a logged word names.
    #[must_use]
    pub fn of_word(word: &str) -> Option<Self> {
        [Self::Nudge, Self::Restart, Self::OpusRetry, Self::Failed]
            .into_iter()
            .find(|rung| rung.word() == word)
    }

    /// Whether the rung ends the session and starts a new one.
    #[must_use]
    pub const fn restarts(self) -> bool {
        matches!(self, Self::Restart | Self::OpusRetry)
    }
}

/// What the tick knows about one stalled session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LadderFacts<'a> {
    /// Seconds the stall finding has stood.
    pub stalled_s: u64,
    /// The rungs taken for the task so far, oldest first.
    pub taken: &'a [Rung],
    /// The task's model.
    pub model: Model,
}

impl LadderFacts<'_> {
    fn restarts(&self) -> usize {
        self.taken.iter().filter(|rung| rung.restarts()).count()
    }

    fn nudged_since_restart(&self) -> bool {
        self.taken
            .iter()
            .rev()
            .take_while(|rung| !rung.restarts())
            .any(|rung| *rung == Rung::Nudge)
    }

    fn opus_tried(&self) -> bool {
        self.taken.contains(&Rung::OpusRetry)
    }
}

/// Whether a stall of the cause with this [`StuckCause::word`] climbs the ladder.
///
/// The session stopped with nothing pending, or left its pull request failing or conflicting after the cause's own
/// nudge. A session that waits on something is no stall.
#[must_use]
pub fn climbs(word: &str) -> bool {
    [
        StuckCause::NothingPending.word(),
        StuckCause::PrChecksFailing(0).word(),
        StuckCause::PrConflicting(0).word(),
    ]
    .contains(&word)
}

/// The rung due now, if any. A task already `Failed` has none.
#[must_use]
pub fn next_rung(facts: &LadderFacts<'_>) -> Option<Rung> {
    if facts.taken.contains(&Rung::Failed) {
        return None;
    }
    if facts.stalled_s >= RUNG_AFTER_S {
        let rung = if facts.restarts() == 0 {
            Rung::Restart
        } else if facts.model != Model::Opus && facts.model != Model::Fable && !facts.opus_tried() {
            Rung::OpusRetry
        } else {
            Rung::Failed
        };
        return Some(rung);
    }
    (facts.stalled_s >= NUDGE_AFTER_S && !facts.nudged_since_restart()).then_some(Rung::Nudge)
}

/// The line typed for the nudge.
#[must_use]
pub fn nudge_line(task: &str) -> String {
    format!(
        "headwork: {task} has stood still with nothing pending. Carry on: finish the work, report it on the ticket with \
         item_output_add kind report, and call done; or ask the user with AskUserQuestion if you are blocked."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn due(stalled_s: u64, taken: &[Rung], model: Model) -> Option<Rung> {
        next_rung(&LadderFacts {
            stalled_s,
            taken,
            model,
        })
    }

    #[test]
    fn a_young_stall_waits() {
        assert_eq!(due(NUDGE_AFTER_S - 1, &[], Model::Sonnet), None);
    }

    #[test]
    fn the_first_rung_is_one_nudge() {
        assert_eq!(due(NUDGE_AFTER_S, &[], Model::Sonnet), Some(Rung::Nudge));
        assert_eq!(due(NUDGE_AFTER_S + 1, &[Rung::Nudge], Model::Sonnet), None);
    }

    #[test]
    fn a_nudged_stall_restarts_from_the_recap() {
        assert_eq!(
            due(RUNG_AFTER_S, &[Rung::Nudge], Model::Sonnet),
            Some(Rung::Restart)
        );
        assert_eq!(due(RUNG_AFTER_S, &[], Model::Sonnet), Some(Rung::Restart));
    }

    #[test]
    fn a_sonnet_task_gets_one_opus_retry_after_its_restart() {
        let taken = [Rung::Nudge, Rung::Restart];
        assert_eq!(due(NUDGE_AFTER_S, &taken, Model::Sonnet), Some(Rung::Nudge));
        assert_eq!(
            due(RUNG_AFTER_S, &taken, Model::Sonnet),
            Some(Rung::OpusRetry)
        );
        let taken = [Rung::Nudge, Rung::Restart, Rung::OpusRetry];
        assert_eq!(due(RUNG_AFTER_S, &taken, Model::Opus), Some(Rung::Failed));
    }

    #[test]
    fn an_opus_task_fails_after_its_restart() {
        assert_eq!(
            due(RUNG_AFTER_S, &[Rung::Nudge, Rung::Restart], Model::Opus),
            Some(Rung::Failed)
        );
    }

    #[test]
    fn a_failed_task_climbs_no_more() {
        assert_eq!(due(RUNG_AFTER_S * 9, &[Rung::Failed], Model::Sonnet), None);
    }

    #[test]
    fn only_a_stall_without_a_wait_climbs() {
        assert!(climbs(StuckCause::NothingPending.word()));
        assert!(climbs(StuckCause::PrChecksFailing(3).word()));
        assert!(!climbs(StuckCause::PrOpen(3).word()));
        assert!(!climbs(StuckCause::OwnJob.word()));
        assert!(!climbs(
            StuckCause::OpenAsk {
                ask: 1,
                waiting_s: 5
            }
            .word()
        ));
    }

    #[test]
    fn rungs_round_trip_through_their_words() {
        for rung in [Rung::Nudge, Rung::Restart, Rung::OpusRetry, Rung::Failed] {
            assert_eq!(Rung::of_word(rung.word()), Some(rung));
        }
        assert_eq!(Rung::of_word("other"), None);
    }
}
