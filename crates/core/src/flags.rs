//! The per-task flags the orchestrator and leads choose: whether the task closes silently and whether a review is planned
//! (`docs/decisions.md`, 2026-11-23, silent and review chosen per task).

use std::fmt;

use crate::lifecycle::MergePolicy;
use crate::review::Level;
use crate::vocabulary::{CloseMode, MergeMode};

/// Who set a task's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DecidedBy {
    /// The user's own words named the values.
    User,
    /// The caller picked them with the rules' decision table.
    Judged,
}

impl DecidedBy {
    /// The stored spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Judged => "judged",
        }
    }

    /// The value a word names.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "user" => Some(Self::User),
            "judged" => Some(Self::Judged),
            _ => None,
        }
    }
}

impl fmt::Display for DecidedBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// How the flags of a new task were chosen, kept in its spawn event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagDecision {
    /// Who chose.
    pub decided_by: DecidedBy,
    /// The caller's one-line reason; empty when the user's words set the values.
    pub reason: String,
}

/// Why a spawn's flags were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DecisionError {
    /// The flags were judged but no reason was given.
    #[error(
        "`close` or `review` was chosen without `reason`: give a one-line reason, or `decided_by: user` when the user's \
         own words set it"
    )]
    ReasonMissing,
}

/// Checks the flags of a spawn: when `close` or `review` was given, `decided_by` is `user` or `judged` (absent means
/// `judged`) and a judged choice needs a non-empty `reason`. Nothing given means no decision.
///
/// # Errors
///
/// Returns [`DecisionError::ReasonMissing`] for a judged choice without a reason.
pub fn check_decision(
    flags_given: bool,
    decided_by: Option<DecidedBy>,
    reason: Option<&str>,
) -> Result<Option<FlagDecision>, DecisionError> {
    if !flags_given {
        return Ok(None);
    }
    let decided_by = decided_by.unwrap_or(DecidedBy::Judged);
    let reason = reason.map(str::trim).unwrap_or_default();
    if decided_by == DecidedBy::Judged && reason.is_empty() {
        return Err(DecisionError::ReasonMissing);
    }
    Ok(Some(FlagDecision {
        decided_by,
        reason: reason.to_owned(),
    }))
}

/// Why `merge: auto` was refused for a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MergeRefusal {
    /// No review is planned, so nothing vets the merge.
    #[error("`merge: auto` needs a planned review")]
    NoReview,
    /// Level-3 work merges unasked only where the deletion guard sees and blocks its merge.
    #[error(
        "level-3 work keeps the `Review` ask unless the guard rule `merge-auto-deletes` is enforced and the project \
         merges with `gh pr merge` (`deliver = \"pr\"`)"
    )]
    LevelThree,
    /// A task with allowed asks keeps the `Review` ask.
    #[error(
        "a task with `allow_ask` commands (publishing, uploads, releases) keeps the `Review` ask"
    )]
    AllowAsks,
    /// The project's pull requests are merged by a person.
    #[error("the project's merges are the human's (`merge = \"human\"`)")]
    HumanPolicy,
}

/// Checks that a task may merge its own pull request.
///
/// `auto` needs a project that lets the delivery command merge, a review (planned, or the newest not cancelled), no
/// allowed asks and, at level 3, `strict_guarded`.
///
/// Publishing, uploads and releases are user-only commands, so a task that runs them has allowed asks. Deletion work is
/// caught when the pull request merges, by the guard rule `merge-auto-deletes`; level 3 relies on that rule, so it needs
/// `strict_guarded`: the rule is enforced and the project merges with a `gh pr merge` the guard sees.
///
/// # Errors
///
/// Returns the [`MergeRefusal`] for the first rule `auto` breaks; `ask` always passes.
pub const fn check_merge(
    merge: MergeMode,
    policy: MergePolicy,
    review: Option<Level>,
    allow_asks: bool,
    strict_guarded: bool,
) -> Result<(), MergeRefusal> {
    if matches!(merge, MergeMode::Ask) {
        return Ok(());
    }
    if matches!(policy, MergePolicy::Human) {
        return Err(MergeRefusal::HumanPolicy);
    }
    match review {
        None => Err(MergeRefusal::NoReview),
        Some(_) if allow_asks => Err(MergeRefusal::AllowAsks),
        Some(Level::Strict) if !strict_guarded => Err(MergeRefusal::LevelThree),
        Some(_) => Ok(()),
    }
}

/// Whether level-3 work may merge unasked: the guard rule `merge-auto-deletes` blocks a deleting merge and the project's
/// merge is a `gh pr merge` the guard sees, not one inside a delivery script.
#[must_use]
pub const fn strict_guarded(deletions_enforced: bool, merges_with_gh: bool) -> bool {
    deletions_enforced && merges_with_gh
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

/// Whether a planned review starts now: the task is a lead, reviews are enabled and a level is planned. Both moments
/// start it; a disabled review config leaves the plan stored and ignored.
#[must_use]
pub const fn planned_review(
    is_lead: bool,
    reviews_enabled: bool,
    plan: Option<Level>,
    moment: PlanMoment,
) -> PlannedReview {
    match (is_lead, reviews_enabled, plan, moment) {
        (true, true, Some(level), PlanMoment::FirstPullRequest | PlanMoment::Done) => {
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
        }
    }

    /// The merge mode the prompt sets, if it sets one.
    #[must_use]
    pub const fn merge(self) -> Option<MergeMode> {
        match self {
            Self::MergeAuto => Some(MergeMode::Auto),
            Self::MergeAsk => Some(MergeMode::Ask),
            Self::Silent | Self::Confirm | Self::Auto | Self::NoReview => None,
        }
    }

    /// The close mode the prompt sets, if it sets one.
    #[must_use]
    pub const fn close(self) -> Option<CloseMode> {
        match self {
            Self::Silent => Some(CloseMode::Silent),
            Self::Confirm => Some(CloseMode::Confirm),
            Self::Auto => Some(CloseMode::AutoWhenClean),
            Self::NoReview | Self::MergeAuto | Self::MergeAsk => None,
        }
    }
}

/// Recognises a prompt that is exactly `silent`, `confirm` or `no review`: trimmed, any case, trailing `.` and `!` dropped.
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
    fn decisions_need_a_reason_when_judged() {
        let judged = |reason: &str| FlagDecision {
            decided_by: DecidedBy::Judged,
            reason: reason.to_owned(),
        };
        let table = [
            (false, None, None, Ok(None)),
            (false, Some(DecidedBy::Judged), None, Ok(None)),
            (true, None, None, Err(DecisionError::ReasonMissing)),
            (
                true,
                Some(DecidedBy::Judged),
                Some("  "),
                Err(DecisionError::ReasonMissing),
            ),
            (
                true,
                Some(DecidedBy::Judged),
                Some("docs typo"),
                Ok(Some(judged("docs typo"))),
            ),
            (
                true,
                Some(DecidedBy::User),
                None,
                Ok(Some(FlagDecision {
                    decided_by: DecidedBy::User,
                    reason: String::new(),
                })),
            ),
        ];
        for (given, by, reason, want) in table {
            assert_eq!(
                check_decision(given, by, reason),
                want,
                "{given} {by:?} {reason:?}"
            );
        }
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
                true,
                level,
                FirstPullRequest,
                PlannedReview::Request(Level::Standard),
            ),
            (
                true,
                true,
                level,
                Done,
                PlannedReview::Request(Level::Standard),
            ),
            (false, true, level, Done, PlannedReview::None),
            (true, false, level, Done, PlannedReview::None),
            (true, true, None, Done, PlannedReview::None),
        ];
        for (lead, enabled, plan, moment, want) in table {
            assert_eq!(
                planned_review(lead, enabled, plan, moment),
                want,
                "{lead} {enabled} {plan:?} {moment:?}"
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
    }

    #[test]
    fn merge_auto_needs_a_vetted_plain_task() {
        use MergeMode::{Ask, Auto};
        use MergePolicy::{Deliver, Human};
        use MergeRefusal::{AllowAsks, HumanPolicy, LevelThree, NoReview};
        let strict = Some(Level::Strict);
        let table = [
            (Ask, Deliver, None, true, false, Ok(())),
            (Ask, Human, strict, true, false, Ok(())),
            (Auto, Deliver, None, false, true, Err(NoReview)),
            (Auto, Deliver, strict, false, false, Err(LevelThree)),
            (Auto, Deliver, strict, false, true, Ok(())),
            (Auto, Deliver, strict, true, true, Err(AllowAsks)),
            (
                Auto,
                Deliver,
                Some(Level::Light),
                true,
                true,
                Err(AllowAsks),
            ),
            (
                Auto,
                Deliver,
                Some(Level::Standard),
                true,
                false,
                Err(AllowAsks),
            ),
            (Auto, Deliver, Some(Level::Light), false, false, Ok(())),
            (Auto, Deliver, Some(Level::Standard), false, false, Ok(())),
            (
                Auto,
                Human,
                Some(Level::Standard),
                false,
                true,
                Err(HumanPolicy),
            ),
            (Auto, Human, None, true, true, Err(HumanPolicy)),
        ];
        for (merge, policy, review, allow_asks, guarded, want) in table {
            assert_eq!(
                check_merge(merge, policy, review, allow_asks, guarded),
                want,
                "{merge} {policy:?} {review:?} {allow_asks} {guarded}"
            );
        }
        assert!(strict_guarded(true, true), "enforced and seen");
        assert!(
            !strict_guarded(true, false),
            "a delivery script hides the merge"
        );
        assert!(!strict_guarded(false, true), "a shadow rule blocks nothing");
        assert_eq!(MergeMode::default(), Ask);
        assert_eq!("auto".parse(), Ok(Auto));
        assert!("maybe".parse::<MergeMode>().is_err());
    }
}
