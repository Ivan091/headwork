//! The number every feature of project headwork names before it starts, and the check opened 30 days after it merged
//! (`docs/feature-test.md`, #841 decision 11, epic #842).
//!
//! Pure: the text of an item goes in, the line or its refusal comes out.

use std::fmt::Write as _;

/// The only project whose items carry a number.
pub const NUMBERED_PROJECT: &str = "headwork";

/// Days after the last pull request of a numbered item merged when its check opens.
pub const CHECK_AFTER_DAYS: i64 = 30;

/// The seconds in [`CHECK_AFTER_DAYS`].
pub const CHECK_AFTER_SECONDS: i64 = CHECK_AFTER_DAYS * 86_400;

const PREFIX: &str = "Number:";

/// Why an item has no number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exemption {
    /// A fix of something that was meant to work.
    Fix,
    /// A removal.
    Deletion,
    /// Words only.
    Docs,
}

impl Exemption {
    /// The word in the line: `fix`, `deletion` or `docs`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fix => "fix",
            Self::Deletion => "deletion",
            Self::Docs => "docs",
        }
    }
}

/// A `Number:` line, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NumberLine {
    /// `Number: <figure> from <baseline> to <target>`.
    Figure {
        /// The figure of `headwork numbers`, by its JSON key.
        figure: String,
        /// Where it stands now.
        baseline: String,
        /// Where the item takes it.
        target: String,
    },
    /// `Number: none (fix)`, `none (deletion)` or `none (docs)`.
    Exempt(Exemption),
}

/// Why a `Number:` line cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NumberRefusal {
    /// No line starts with `Number:`.
    #[error(
        "no `Number:` line: write `Number: <figure of headwork numbers> from <baseline> to <target>`, or \
         `Number: none (fix)`, `none (deletion)` or `none (docs)`"
    )]
    Missing,
    /// The line is there but is neither form.
    #[error(
        "the `Number:` line `{line}` is not `Number: <figure> from <baseline> to <target>` nor `Number: none (fix)`, \
         `none (deletion)` or `none (docs)`"
    )]
    Malformed {
        /// The line.
        line: String,
    },
}

impl NumberLine {
    /// Reads the first line of `text` that starts with `Number:`, after any bullet or indent.
    ///
    /// # Errors
    ///
    /// [`NumberRefusal::Missing`] when there is none, [`NumberRefusal::Malformed`] when it is neither form.
    pub fn find(text: &str) -> Result<Self, NumberRefusal> {
        let line = text
            .lines()
            .map(|line| line.trim().trim_start_matches(['-', '*']).trim())
            .find(|line| line.starts_with(PREFIX))
            .ok_or(NumberRefusal::Missing)?;
        Self::read(line).ok_or_else(|| NumberRefusal::Malformed {
            line: line.to_owned(),
        })
    }

    fn read(line: &str) -> Option<Self> {
        let rest = line.strip_prefix(PREFIX)?.trim();
        if let Some(why) = rest.strip_prefix("none") {
            let why = why.trim().strip_prefix('(')?.strip_suffix(')')?.trim();
            return match why {
                "fix" => Some(Self::Exempt(Exemption::Fix)),
                "deletion" => Some(Self::Exempt(Exemption::Deletion)),
                "docs" => Some(Self::Exempt(Exemption::Docs)),
                _ => None,
            };
        }
        let (figure, rest) = rest.split_once(" from ")?;
        let (baseline, target) = rest.split_once(" to ")?;
        let (figure, baseline, target) = (figure.trim(), baseline.trim(), target.trim());
        if figure.is_empty() || baseline.is_empty() || target.is_empty() || figure.contains(' ') {
            return None;
        }
        Some(Self::Figure {
            figure: figure.to_owned(),
            baseline: baseline.to_owned(),
            target: target.to_owned(),
        })
    }

    /// The line as the check item quotes it.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Figure {
                figure,
                baseline,
                target,
            } => format!("{PREFIX} {figure} from {baseline} to {target}"),
            Self::Exempt(why) => format!("{PREFIX} none ({})", why.as_str()),
        }
    }
}

/// Whether items of `project` must carry a number.
#[must_use]
pub fn needs_number(project: &str) -> bool {
    project == NUMBERED_PROJECT
}

/// The number of an item whose words are `parts` (its text, its notes and its stored brief), when the project needs one.
///
/// # Errors
///
/// The [`NumberRefusal`] when no part holds a usable line.
pub fn number_of<'a>(
    parts: impl IntoIterator<Item = &'a str>,
) -> Result<NumberLine, NumberRefusal> {
    let mut first = NumberRefusal::Missing;
    for part in parts {
        match NumberLine::find(part) {
            Ok(line) => return Ok(line),
            Err(NumberRefusal::Missing) => {}
            Err(other) => first = other,
        }
    }
    Err(first)
}

/// The text of the `For you` item that checks item `item` after [`CHECK_AFTER_DAYS`] days; the id in it is what a later
/// pass finds to open it once.
#[must_use]
pub fn feature_check_title(item: i64) -> String {
    format!("Feature check #{item}")
}

/// What the check item says about a numbered item: the claim, the figure when it merged and now, and that the default is
/// deletion.
#[must_use]
pub fn check_notes(
    item: i64,
    item_text: &str,
    line: &NumberLine,
    (then, now): (Option<&str>, Option<&str>),
) -> Vec<String> {
    let mut notes = vec![format!("#{item}: {item_text}"), line.text()];
    if let NumberLine::Figure { figure, .. } = line {
        let mut figures = String::new();
        let _ = write!(
            figures,
            "{figure}: then {} (the week it merged), now {} (the last finished week)",
            then.unwrap_or("not counted"),
            now.unwrap_or("not counted")
        );
        notes.push(figures);
    }
    notes.push(
        "Did the figure move to the target? If not, the default is deletion: drop the feature unless you say why it stays."
            .to_owned(),
    );
    notes
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;

    #[test]
    fn a_figure_line_and_the_three_exemptions_are_read() {
        let line =
            NumberLine::find("brief\nNumber: untouched_pct from 40% to 60%\nmore").expect("a line");
        assert_eq!(
            line,
            NumberLine::Figure {
                figure: "untouched_pct".to_owned(),
                baseline: "40%".to_owned(),
                target: "60%".to_owned()
            }
        );
        for (word, why) in [
            ("fix", Exemption::Fix),
            ("deletion", Exemption::Deletion),
            ("docs", Exemption::Docs),
        ] {
            let found = NumberLine::find(&format!("- Number: none ({word})")).expect("a line");
            assert_eq!(found, NumberLine::Exempt(why), "{word}");
        }
    }

    #[test]
    fn a_missing_or_malformed_line_is_refused() {
        assert_eq!(
            NumberLine::find("no figure here"),
            Err(NumberRefusal::Missing)
        );
        for bad in [
            "Number: none",
            "Number: none (feature)",
            "Number: touches from 3",
            "Number: from 1 to 2",
        ] {
            assert!(
                matches!(NumberLine::find(bad), Err(NumberRefusal::Malformed { .. })),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_number_may_sit_in_any_part_and_only_headwork_needs_it() {
        let found = number_of(["text", "Number: none (docs)"]).expect("the second part");
        assert_eq!(found, NumberLine::Exempt(Exemption::Docs));
        assert_eq!(number_of(["text", "notes"]), Err(NumberRefusal::Missing));
        assert!(needs_number("headwork"));
        assert!(!needs_number("me-sim"));
    }

    #[test]
    fn the_check_says_the_default_is_deletion() {
        let line = NumberLine::find("Number: merged from 1 to 2").expect("a line");
        let notes = check_notes(7, "a feature", &line, (Some("1"), None));
        assert!(
            notes
                .iter()
                .any(|note| note.contains("default is deletion")),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|note| note.contains("then 1") && note.contains("now not counted")),
            "{notes:?}"
        );
    }
}
