//! The `AskUserQuestion` checks: at least two concrete options, no "needs changes" option,
//! and the push or file the ask must follow.

use super::Decision;
use crate::RuleId;

/// The fewest options an ask may have. There is no upper bound of our own: `AskUserQuestion` caps its own options.
pub const MIN_OPTIONS: usize = 2;

/// The mark of the recommended option.
pub const RECOMMENDED: &str = "(recommended)";

/// The header of the ask for the user's merge verdict on a result.
pub const MERGE_HEADER: &str = "Merge";

/// The old header of the merge ask, still accepted so asks raised under it keep working.
pub const REVIEW_HEADER: &str = "Review";

/// Whether `header` is the header of the merge ask: [`MERGE_HEADER`] or the old [`REVIEW_HEADER`], trimmed, in any case.
#[must_use]
pub fn is_review_header(header: &str) -> bool {
    let header = header.trim();
    header.eq_ignore_ascii_case(MERGE_HEADER) || header.eq_ignore_ascii_case(REVIEW_HEADER)
}

/// Options that mean "needs changes"; the user types changes instead of picking one.
const CHANGES: &[&str] = &[
    "needs changes",
    "need changes",
    "needs change",
    "request changes",
    "requested changes",
    "make changes",
    "changes needed",
    "change something",
    "revise",
    "other",
    "something else",
    "none of the above",
    "none of these",
];

/// One question of an ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question<'a> {
    /// The header chip.
    pub header: &'a str,
    /// The option labels, in order.
    pub options: Vec<&'a str>,
}

/// Whether something must precede an ask, and whether it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Precondition {
    /// Nothing is required.
    #[default]
    NotRequired,
    /// Required and done recently enough.
    Met,
    /// Required and missing.
    Missing,
}

/// What the ask must follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AskFacts {
    /// A push notification before the ask.
    pub push: Precondition,
    /// The file under review, sent before a review ask.
    pub review_file: Precondition,
    /// The answers to the report's open questions, before an explorer's `Backlog` or `Close` ask.
    pub open_questions: Precondition,
}

/// Decides an ask.
#[must_use]
pub fn check_ask(questions: &[Question<'_>], facts: AskFacts) -> Decision {
    for question in questions {
        let count = question.options.len();
        if count < MIN_OPTIONS {
            return Decision::deny(
                RuleId::AskOptionCount,
                format!(
                    "give at least {MIN_OPTIONS} concrete options, not {count}; the user can always type their own answer"
                ),
            );
        }
        if let Some(label) = question.options.iter().find(|label| means_changes(label)) {
            return Decision::deny(
                RuleId::AskChangesOption,
                format!(
                    "drop the option `{label}`: the user types changes in their own words, so every option must be a \
                     concrete choice"
                ),
            );
        }
    }
    if facts.push == Precondition::Missing {
        return Decision::deny(
            RuleId::AskPush,
            "send a PushNotification with the question first, so the user's phone hears it, then ask again; PushNotification may be \
             deferred: load it with ToolSearch `select:PushNotification`",
        );
    }
    let review = questions
        .first()
        .is_some_and(|question| is_review_header(question.header));
    if review && facts.review_file == Precondition::Missing {
        return Decision::deny(
            RuleId::AskReviewFile,
            "send the thing under review with SendUserFile first (without that tool, store it with item_output_add and a \
             path), then ask again",
        );
    }
    let wrapping_up = questions.iter().any(|question| {
        let header = question.header.trim();
        header.eq_ignore_ascii_case("backlog") || header.eq_ignore_ascii_case("close")
    });
    if wrapping_up && facts.open_questions == Precondition::Missing {
        return Decision::deny(
            RuleId::ExploreQuestionsUnasked,
            "your report has an `Open questions` section nobody answered: ask those first with AskUserQuestion (at most 4 \
             per ask, the recommended option first, concrete options), add a `User's answers` section to the report, then \
             ask the `Backlog` question",
        );
    }
    Decision::Allow
}

/// The deny of an ask headed `Proposals` while no proposals round waits for it.
#[must_use]
pub fn proposals_unstored() -> Decision {
    Decision::deny(
        RuleId::ProposalsUnstored,
        "no proposals round waits for this ask: call the `proposals` tool first, print its `report`, send its file with \
         SendUserFile, then ask the `Proposals` question with the question and options it returned",
    )
}

/// The deny of an ask headed `Proposals` whose options are not the three the `proposals` tool returned.
#[must_use]
pub fn proposals_options() -> Decision {
    Decision::deny(
        RuleId::ProposalsOptions,
        "the `Proposals` ask takes exactly the three options the `proposals` tool returned, in order: `Accept all and \
         implement (Recommended)`, `Park`, `Drop`; ask again with those and nothing else (the user types anything \
         different)",
    )
}

/// The deny of a `Proposals` ask that is not the waiting round's one question, which it quotes.
#[must_use]
pub fn proposals_question(question: &str) -> Decision {
    Decision::deny(
        RuleId::ProposalsUnstored,
        format!(
            "a `Proposals` ask holds exactly one question, the waiting round's: print the round's `report` in the session (without it, \
             call `proposals` again: the refusal returns it), send its file with SendUserFile, then ask this unchanged:\n{question}"
        ),
    )
}

/// A label as the user reads it: without the recommended mark (in any case) and the list number in front.
#[must_use]
pub fn plain_label(label: &str) -> String {
    let marked = label.to_ascii_lowercase().find(RECOMMENDED);
    let without = marked.map_or_else(
        || label.to_owned(),
        |at| {
            format!(
                "{}{}",
                label.get(..at).unwrap_or_default(),
                label.get(at + RECOMMENDED.len()..).unwrap_or_default()
            )
        },
    );
    without
        .trim()
        .trim_start_matches(|c: char| {
            c.is_ascii_digit() || c == '.' || c == ')' || c.is_whitespace()
        })
        .trim()
        .to_owned()
}

fn means_changes(label: &str) -> bool {
    let plain = plain_label(label).to_lowercase();
    let text = plain.as_str();
    CHANGES.iter().any(|phrase| {
        text.strip_prefix(phrase)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_phrases_are_whole_words() {
        assert!(means_changes("Needs changes"), "plain");
        assert!(means_changes("3. Other"), "numbered");
        assert!(means_changes("Revise: try again"), "with a tail");
        assert!(!means_changes("Otherwise fine, ship it"), "a longer word");
        assert!(!means_changes("Ship it (Recommended)"), "a choice");
    }
}
