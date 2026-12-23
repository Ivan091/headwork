//! The per-task flags the analyzer and leads choose: whether the task closes silently and whether a review is planned
//! (`docs/history/decisions.md`, 2026-11-23, silent and review chosen per task).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnknownWord;
use crate::lifecycle::MergePolicy;
use crate::review::Level;
use crate::vocabulary::{CloseMode, MergeMode, text_enum};

mod table;

pub use table::{
    Flags, MergeFacts, TABLE_REASON, TableFacts, default_close, default_effort, default_merge,
    default_model, default_review, defaults,
};

text_enum!(
    /// Who set a task's flags.
    DecidedBy, "decider" {
        /// The user's own words named the values.
        User => "user",
        /// The caller picked them with the rules' decision table.
        Judged => "judged",
    }
);

/// How the flags of a new task were chosen, kept in its spawn event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagDecision {
    /// Who chose.
    pub decided_by: DecidedBy,
    /// The caller's one-line reason; empty when the user's words set the values.
    pub reason: String,
}

/// Why `merge: auto` was refused for a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MergeRefusal {
    /// The project's pull requests are merged by a person.
    #[error("the project's merges are the human's (`merge = \"human\"`)")]
    HumanPolicy,
}

/// Checks that a task may merge its own pull request.
///
/// Every task merges its own pull request unless the user says `merge ask`; `auto` is refused only for a project whose
/// merges are the human's (`merge = "human"`). One merge flow serves every review level and kind
/// (`docs/decisions/2026-12-09-one-merge-flow.md`).
///
/// # Errors
///
/// Returns the [`MergeRefusal`] for the first rule `auto` breaks; `ask` always passes.
pub const fn check_merge(merge: MergeMode, policy: MergePolicy) -> Result<(), MergeRefusal> {
    if matches!(merge, MergeMode::Ask) {
        return Ok(());
    }
    if matches!(policy, MergePolicy::Human) {
        return Err(MergeRefusal::HumanPolicy);
    }
    Ok(())
}

/// A review level as a spawn argument: `0` is none.
///
/// # Errors
///
/// Returns the number when it is above 3.
pub const fn review_from_number(number: u8) -> Result<Option<Level>, u8> {
    match number {
        0 => Ok(None),
        1..=3 => Ok(Level::from_number(number)),
        other => Err(other),
    }
}

/// When a planned review is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanMoment {
    /// The task reports its first pull request.
    FirstPullRequest,
    /// The task calls `done`.
    Done,
}

/// What to do with a task's planned review at a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedReview {
    /// Nothing is planned, or it is not due.
    None,
    /// Request a review of this level now.
    Request(Level),
}

/// Whether a planned review starts now.
///
/// It does when the task can be reviewed (a lead or a part, see [`crate::TaskShape::review_host`]) and a level is
/// planned. Both moments start it, in whichever order they come; the caller clears the plan as it requests the
/// review, so the second moment finds none.
#[must_use]
pub const fn planned_review(
    reviewable: bool,
    plan: Option<Level>,
    moment: PlanMoment,
) -> PlannedReview {
    match (reviewable, plan, moment) {
        (true, Some(level), PlanMoment::FirstPullRequest | PlanMoment::Done) => {
            PlannedReview::Request(level)
        }
        _ => PlannedReview::None,
    }
}

/// A prompt of the user that changes a task's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagPrompt {
    /// `silent`.
    Silent,
    /// `confirm`.
    Confirm,
    /// `auto`.
    Auto,
    /// `no review`.
    NoReview,
    /// `merge auto`.
    MergeAuto,
    /// `merge ask`.
    MergeAsk,
    /// `release`: the user releases a standing session, clearing its `keep`.
    Release,
    /// `keep`: the user makes the task a standing session, setting its `keep`.
    Keep,
}

impl FlagPrompt {
    /// The words the context line quotes.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::Confirm => "confirm",
            Self::Auto => "auto",
            Self::NoReview => "no review",
            Self::MergeAuto => "merge auto",
            Self::MergeAsk => "merge ask",
            Self::Release => "release",
            Self::Keep => "keep",
        }
    }

    /// The merge mode the prompt sets, if it sets one.
    #[must_use]
    pub const fn merge(self) -> Option<MergeMode> {
        match self {
            Self::MergeAuto => Some(MergeMode::Auto),
            Self::MergeAsk => Some(MergeMode::Ask),
            Self::Silent
            | Self::Confirm
            | Self::Auto
            | Self::NoReview
            | Self::Release
            | Self::Keep => None,
        }
    }

    /// The close mode the prompt sets, if it sets one.
    #[must_use]
    pub const fn close(self) -> Option<CloseMode> {
        match self {
            Self::Silent => Some(CloseMode::Silent),
            Self::Confirm => Some(CloseMode::Confirm),
            Self::Auto => Some(CloseMode::AutoWhenClean),
            Self::NoReview | Self::MergeAuto | Self::MergeAsk | Self::Release | Self::Keep => None,
        }
    }
}

/// Recognises a prompt that is exactly one of the flag words (`silent`, `confirm`, `auto`, `no review`, `merge auto`,
/// `merge ask`, `release`, `keep`): trimmed, any case, trailing `.` and `!` dropped.
#[must_use]
pub fn parse_flag_prompt(prompt: &str) -> Option<FlagPrompt> {
    let word = prompt
        .trim()
        .trim_end_matches(['.', '!'])
        .trim_end()
        .to_lowercase();
    match word.as_str() {
        "silent" => Some(FlagPrompt::Silent),
        "confirm" => Some(FlagPrompt::Confirm),
        "auto" => Some(FlagPrompt::Auto),
        "no review" => Some(FlagPrompt::NoReview),
        "merge auto" => Some(FlagPrompt::MergeAuto),
        "merge ask" => Some(FlagPrompt::MergeAsk),
        "release" => Some(FlagPrompt::Release),
        "keep" => Some(FlagPrompt::Keep),
        _ => None,
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn close_mode_words_parse_and_default_by_kind() {
        assert_eq!("silent".parse(), Ok(CloseMode::Silent));
        assert_eq!("confirm".parse(), Ok(CloseMode::Confirm));
        assert!("loud".parse::<CloseMode>().is_err());
        assert_eq!(CloseMode::default_for("silent"), CloseMode::Silent);
        assert_eq!(CloseMode::default_for("explore"), CloseMode::Silent);
        assert_eq!(CloseMode::default_for("task"), CloseMode::AutoWhenClean);
        assert_eq!(
            "auto-when-clean".parse(),
            Ok(CloseMode::AutoWhenClean),
            "the default mode's word"
        );
        assert_eq!(CloseMode::AutoWhenClean.to_string(), "auto-when-clean");
        assert_eq!(CloseMode::Silent.to_string(), "silent");
        assert_eq!(
            serde_json::to_string(&CloseMode::Silent).unwrap(),
            "\"silent\""
        );
    }

    #[test]
    fn asks_before_close_follows_the_mode() {
        let mut leads = crate::LeadsConfig::default();
        assert!(leads.asks_before_close(CloseMode::Confirm));
        assert!(!leads.asks_before_close(CloseMode::Silent));
        assert!(!leads.asks_before_close(CloseMode::AutoWhenClean));
        assert!(leads.closes_when_clean(CloseMode::AutoWhenClean));
        assert!(!leads.closes_when_clean(CloseMode::Confirm));
        leads.ask_before_close = false;
        assert!(!leads.asks_before_close(CloseMode::Confirm));
        assert!(!leads.closes_when_clean(CloseMode::AutoWhenClean));
    }

    #[test]
    fn review_numbers() {
        assert_eq!(review_from_number(0), Ok(None));
        assert_eq!(review_from_number(2), Ok(Some(Level::Standard)));
        assert_eq!(review_from_number(4), Err(4));
    }

    #[test]
    fn planned_review_decisions() {
        use PlanMoment::{Done, FirstPullRequest};
        let level = Some(Level::Standard);
        let table = [
            (
                true,
                level,
                FirstPullRequest,
                PlannedReview::Request(Level::Standard),
            ),
            (true, level, Done, PlannedReview::Request(Level::Standard)),
            (false, level, Done, PlannedReview::None),
            (true, None, Done, PlannedReview::None),
        ];
        for (reviewable, plan, moment, want) in table {
            assert_eq!(
                planned_review(reviewable, plan, moment),
                want,
                "{reviewable} {plan:?} {moment:?}"
            );
        }
    }

    #[test]
    fn flag_prompts() {
        let table = [
            ("silent", Some(FlagPrompt::Silent)),
            ("  Silent. ", Some(FlagPrompt::Silent)),
            ("CONFIRM!", Some(FlagPrompt::Confirm)),
            ("no review", Some(FlagPrompt::NoReview)),
            ("No Review!.", Some(FlagPrompt::NoReview)),
            ("merge auto", Some(FlagPrompt::MergeAuto)),
            (" Merge Ask. ", Some(FlagPrompt::MergeAsk)),
            ("Release.", Some(FlagPrompt::Release)),
            ("keep", Some(FlagPrompt::Keep)),
            (" Keep! ", Some(FlagPrompt::Keep)),
            ("release it", None),
            ("merge  auto", None),
            ("make it silent", None),
            ("silent please", None),
            ("no  review", None),
            ("", None),
        ];
        for (prompt, want) in table {
            assert_eq!(parse_flag_prompt(prompt), want, "{prompt:?}");
        }
        assert_eq!(FlagPrompt::Silent.close(), Some(CloseMode::Silent));
        assert_eq!(FlagPrompt::NoReview.close(), None);
        assert_eq!(FlagPrompt::MergeAuto.close(), None);
        assert_eq!(FlagPrompt::MergeAuto.merge(), Some(MergeMode::Auto));
        assert_eq!(FlagPrompt::MergeAsk.merge(), Some(MergeMode::Ask));
        assert_eq!(FlagPrompt::Silent.merge(), None);
        assert_eq!(
            FlagPrompt::Release.merge(),
            None,
            "release sets no merge mode"
        );
        assert_eq!(
            FlagPrompt::Release.close(),
            None,
            "release sets no close mode"
        );
    }

    #[test]
    fn merge_auto_is_refused_only_for_a_human_policy() {
        use MergeMode::{Ask, Auto};
        use MergePolicy::{Deliver, Human};
        let table = [
            (Ask, Deliver, Ok(())),
            (Ask, Human, Ok(())),
            (Auto, Deliver, Ok(())),
            (Auto, Human, Err(MergeRefusal::HumanPolicy)),
        ];
        for (merge, policy, want) in table {
            assert_eq!(check_merge(merge, policy), want, "{merge} {policy:?}");
        }
        assert_eq!(MergeMode::default(), Ask);
        assert_eq!("auto".parse(), Ok(Auto));
        assert!("maybe".parse::<MergeMode>().is_err());
    }
}
