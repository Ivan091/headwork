//! The failure retry ladder of a stalled session (grill decision 12 of #223).
//!
//! A restart from its recap, one Opus retry for a task that is not on Opus, then the task is blocked `failed` and the
//! user gets one push. The nudge before them is no rung any more: [`quiet_step`] decides it from the session's own
//! quiet time. The ladder is pure: the tick reads what was done from the event log and asks [`next_rung`] what is due.

use serde::{Deserialize, Serialize};

use crate::stuck::StuckCause;
use crate::vocabulary::Model;

/// Seconds a session must sit quiet at its prompt before the tick types the one line.
pub const QUIET_NUDGE_S: u64 = 1200;

/// Seconds a session must stay quiet after the line before the user gets the one push.
pub const QUIET_PUSH_S: u64 = 1200;

/// Seconds by which the session's own clock may differ from the line's age and still belong to the same stall: the line
/// is itself a prompt, so it moves the clock to the second it was typed.
pub const SAME_STALL_SLACK_S: u64 = 120;

/// Seconds a stall must have stood, nudge or not, before the session is restarted from its recap, and again before each
/// later rung of a restarted session's fresh stall.
pub const RUNG_AFTER_S: u64 = 1200;

/// One step of the ladder. The nudge is kept for the words old events carry; the ladder no longer takes it.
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

    fn opus_tried(&self) -> bool {
        self.taken.contains(&Rung::OpusRetry)
    }
}

/// Whether a stall of the cause with this [`StuckCause::word`] is one the tick nudges.
///
/// The session stopped with nothing pending, left its pull request failing or conflicting, or left it open with checks
/// that pass or run, no ask and nothing running: the merge or the `Merge` ask is the worker's to make. A session that
/// waits on something is no stall.
#[must_use]
pub fn climbs(word: &str) -> bool {
    restarts_on(word) || word == StuckCause::PrOpen(0).word()
}

/// Whether a stall of the cause with this [`StuckCause::word`] may end in a restart: a session that left an open pull
/// request waiting is nudged, never restarted.
#[must_use]
pub fn restarts_on(word: &str) -> bool {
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
    None
}

/// What the tick knows about a session that sits quiet at its prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietFacts {
    /// Seconds since the session's last hook event.
    pub idle_s: u64,
    /// Seconds since the tick typed the line to this task, when it ever did.
    pub nudge_age_s: Option<u64>,
    /// Seconds since the tick pushed about a quiet session of this task, when it ever did.
    pub push_age_s: Option<u64>,
}

/// What is due for a quiet session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietStep {
    /// Type the one line.
    Nudge,
    /// Tell the user once.
    Push,
}

/// The step due for a session that sits quiet, if any.
///
/// The line comes after [`QUIET_NUDGE_S`] of quiet, then one push when the session is still quiet [`QUIET_PUSH_S`] after
/// the line. A line counts for the stall only while the session has done
/// nothing since it, so a session that worked on and went quiet again gets a new line and a new push.
#[must_use]
pub const fn quiet_step(facts: &QuietFacts) -> Option<QuietStep> {
    let line = match facts.nudge_age_s {
        Some(age) if facts.idle_s.saturating_add(SAME_STALL_SLACK_S) >= age => Some(age),
        Some(_) | None => None,
    };
    match line {
        None => {
            if facts.idle_s >= QUIET_NUDGE_S {
                Some(QuietStep::Nudge)
            } else {
                None
            }
        }
        Some(age) => {
            let pushed = match facts.push_age_s {
                Some(push) => push <= age,
                None => false,
            };
            if !pushed && age >= QUIET_PUSH_S {
                Some(QuietStep::Push)
            } else {
                None
            }
        }
    }
}

/// The start of the lines [`quiet_line`] types for a stall with nothing pending or an open pull request.
pub const QUIET_LINE_PREFIX: &str = "headwork: you stopped with nothing running and no ask open:";

/// Whether the quiet nudge handles a stall of the cause with this [`StuckCause::word`].
///
/// A session is typed a quiet line when it stopped with nothing pending, left its pull request open, has parts none of
/// which will wake it, or has a review result it must act on; the failing and conflicting causes have their own line in
/// the stuck stage.
#[must_use]
pub fn quiet_nudges(word: &str) -> bool {
    [
        StuckCause::NothingPending.word(),
        StuckCause::PrOpen(0).word(),
        StuckCause::PART_QUIET,
        StuckCause::ReviewFindingsWait(0).word(),
        StuckCause::ReviewFinished(0).word(),
        StuckCause::ReviewFailed(0).word(),
    ]
    .contains(&word)
}

/// Whether a prompt is a line [`quiet_line`] typed with [`QUIET_LINE_PREFIX`].
#[must_use]
pub fn is_quiet_line(prompt: &str) -> bool {
    prompt.trim_start().starts_with(QUIET_LINE_PREFIX)
}

/// Whether a prompt is a line headwork typed into the session, whichever stage typed it.
#[must_use]
pub fn is_headwork_line(prompt: &str) -> bool {
    prompt.trim_start().starts_with("headwork: ")
}

/// Whether a prompt is only a terminal's reply to a query, not typed by the user.
///
/// Such as the Primary Device Attributes answer `[?61;6;7;21;22;23;24;28;32;42c` (its `ESC` often lost on the way), a
/// cursor position report or a focus event.
#[must_use]
pub fn is_terminal_reply(prompt: &str) -> bool {
    let text = prompt.trim().trim_start_matches('\u{1b}');
    let Some(body) = text.strip_prefix('[') else {
        return false;
    };
    let Some(final_byte) = body.chars().last() else {
        return false;
    };
    let params = body
        .strip_suffix(final_byte)
        .unwrap_or_default()
        .trim_start_matches(['?', '>', '=']);
    let numeric = params.chars().all(|c| c.is_ascii_digit() || c == ';');
    match final_byte {
        'c' => numeric,
        'R' | 'n' => numeric && !params.is_empty(),
        'I' | 'O' => params.is_empty(),
        _ => false,
    }
}

/// The line typed to a quiet session whose stall has the cause with this [`StuckCause::word`].
#[must_use]
pub fn quiet_line(cause: &StuckCause) -> String {
    if matches!(cause, StuckCause::PrOpen(_)) {
        return format!("{QUIET_LINE_PREFIX} merge it (merge auto) or ask Review.");
    }
    if let StuckCause::PartQuiet(part) = cause {
        return format!("headwork: {part}.");
    }
    cause.nudge().unwrap_or_else(|| {
        format!("{QUIET_LINE_PREFIX} carry on, ask with AskUserQuestion, or call done.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NUDGE_AFTER_TEST_S: u64 = 300;

    fn due(stalled_s: u64, taken: &[Rung], model: Model) -> Option<Rung> {
        next_rung(&LadderFacts {
            stalled_s,
            taken,
            model,
        })
    }

    #[test]
    fn a_young_stall_waits() {
        assert_eq!(due(RUNG_AFTER_S - 1, &[], Model::Sonnet), None);
    }

    #[test]
    fn the_nudge_is_no_rung() {
        assert_eq!(due(NUDGE_AFTER_TEST_S, &[], Model::Sonnet), None);
        assert_eq!(due(RUNG_AFTER_S, &[], Model::Sonnet), Some(Rung::Restart));
        assert_eq!(
            due(RUNG_AFTER_S, &[Rung::Nudge], Model::Sonnet),
            Some(Rung::Restart)
        );
    }

    #[test]
    fn a_sonnet_task_gets_one_opus_retry_after_its_restart() {
        let taken = [Rung::Restart];
        assert_eq!(due(RUNG_AFTER_S - 1, &taken, Model::Sonnet), None);
        assert_eq!(
            due(RUNG_AFTER_S, &taken, Model::Sonnet),
            Some(Rung::OpusRetry)
        );
        let taken = [Rung::Restart, Rung::OpusRetry];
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
        assert!(climbs(StuckCause::PrOpen(3).word()));
        assert!(!restarts_on(StuckCause::PrOpen(3).word()));
        assert!(restarts_on(StuckCause::NothingPending.word()));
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

    fn quiet(idle_s: u64, nudge_age_s: Option<u64>, push_age_s: Option<u64>) -> Option<QuietStep> {
        quiet_step(&QuietFacts {
            idle_s,
            nudge_age_s,
            push_age_s,
        })
    }

    #[test]
    fn a_session_quiet_for_twenty_minutes_gets_one_line() {
        assert_eq!(quiet(QUIET_NUDGE_S - 1, None, None), None);
        assert_eq!(quiet(QUIET_NUDGE_S, None, None), Some(QuietStep::Nudge));
    }

    #[test]
    fn a_line_waits_twenty_minutes_before_the_push() {
        assert_eq!(quiet(QUIET_PUSH_S - 1, Some(QUIET_PUSH_S - 1), None), None);
        assert_eq!(
            quiet(QUIET_PUSH_S, Some(QUIET_PUSH_S), None),
            Some(QuietStep::Push)
        );
        assert_eq!(
            quiet(QUIET_PUSH_S + 600, Some(QUIET_PUSH_S + 600), None),
            Some(QuietStep::Push),
            "the clock the line did not move"
        );
    }

    #[test]
    fn one_push_per_stall() {
        assert_eq!(
            quiet(QUIET_PUSH_S + 60, Some(QUIET_PUSH_S + 60), Some(30)),
            None
        );
    }

    #[test]
    fn a_session_that_worked_after_the_line_starts_a_new_stall() {
        let worked = QUIET_PUSH_S + 3600;
        assert_eq!(quiet(QUIET_NUDGE_S - 1, Some(worked), Some(worked)), None);
        assert_eq!(
            quiet(QUIET_NUDGE_S, Some(worked), Some(worked)),
            Some(QuietStep::Nudge)
        );
    }

    #[test]
    fn the_lines_name_the_way_out() {
        assert!(
            quiet_line(&StuckCause::NothingPending)
                .contains("carry on, ask with AskUserQuestion, or call done")
        );
        assert!(quiet_line(&StuckCause::PrOpen(4)).contains("merge it (merge auto) or ask Review"));
        assert!(is_quiet_line(&quiet_line(&StuckCause::NothingPending)));
        assert!(is_quiet_line(&quiet_line(&StuckCause::PrOpen(4))));
        assert!(!is_quiet_line("fix the failing checks"));
        assert!(is_headwork_line(
            "headwork: review 4 finished: read its result."
        ));
        assert!(!is_headwork_line("fix the headwork: config"));
    }

    #[test]
    fn terminal_replies_are_told_from_typed_text() {
        let table: &[(&str, bool)] = &[
            ("[?61;6;7;21;22;23;24;28;32;42c", true),
            ("\u{1b}[?61;6;7;21;22;23;24;28;32;42c\n", true),
            ("[>0;10;1c", true),
            ("[12;40R", true),
            ("[I", true),
            ("[c", true),
            ("fix the c", false),
            ("[ ] todo c", false),
            ("[?abc", false),
            ("[", false),
            ("", false),
            ("[1;2x", false),
            ("[O", true),
            ("[R", false),
            ("[n", false),
            ("[?61;6c tail", false),
        ];
        for (text, expected) in table {
            assert_eq!(is_terminal_reply(text), *expected, "{text:?}");
        }
    }

    #[test]
    fn the_quiet_nudge_leaves_the_failing_causes_to_the_stuck_stage() {
        assert!(quiet_nudges(StuckCause::NothingPending.word()));
        assert!(quiet_nudges(StuckCause::PrOpen(0).word()));
        assert!(!quiet_nudges(StuckCause::PrChecksFailing(0).word()));
        assert!(!quiet_nudges(StuckCause::PrConflicting(0).word()));
        for word in [
            "part-quiet",
            "review-findings",
            "review-finished",
            "review-failed",
        ] {
            assert!(quiet_nudges(word), "{word}");
        }
        for word in ["live-part", "review-running", "pr-merged"] {
            assert!(!quiet_nudges(word), "{word}");
        }
        let part = StuckCause::PartQuiet(crate::wake::StalledPart {
            name: "demo-sand-review".to_owned(),
            why: crate::wake::NoWake::Quiet,
        });
        assert_eq!(
            quiet_line(&part),
            "headwork: demo-sand-review will not wake you: it has been quiet with nothing running; message it or drop it \
             with `part_drop`."
        );
        assert_eq!(
            Some(quiet_line(&StuckCause::ReviewFinished(4))),
            StuckCause::ReviewFinished(4).nudge()
        );
    }
}
