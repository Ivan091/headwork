//! The length rule of a backlog item's written fields: one cap per field, one refusal that names the field, the length,
//! the cap and the way out (`docs/decisions/2026-12-19-item-length-caps.md`).
//!
//! The caps apply only to a field being written; an item stored over a cap stays readable and its other fields stay
//! editable. Pure.

use super::MAX_TITLE;

/// The longest item text, in characters.
pub const TEXT_MAX: usize = 8000;

/// The longest plan brief, in characters.
pub const BRIEF_MAX: usize = 20000;

/// The longest note line, section, reason, answer or allowed command, in characters.
pub const LINE_MAX: usize = 2000;

/// A written field of a backlog item with a length cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitedField {
    /// The item's text.
    Text,
    /// The item's title.
    Title,
    /// The plan's brief.
    Brief,
    /// A note line, or the line an edit appends.
    Note,
    /// The `###` subheading.
    Section,
    /// A reason or a note of a block, a cancel or a reopen.
    Reason,
    /// An answer to a re-analysis question.
    Answer,
    /// An allowed command.
    Command,
    /// Another short text field, such as the project or the task kind.
    Other(&'static str),
}

impl LimitedField {
    /// The field's name as a tool or flag spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Title => "title",
            Self::Brief => "brief",
            Self::Note => "note",
            Self::Section => "section",
            Self::Reason => "reason",
            Self::Answer => "answer",
            Self::Command => "allow_ask",
            Self::Other(name) => name,
        }
    }

    /// The field's cap, in characters.
    #[must_use]
    pub const fn cap(self) -> usize {
        match self {
            Self::Text => TEXT_MAX,
            Self::Title => MAX_TITLE,
            Self::Brief => BRIEF_MAX,
            Self::Note
            | Self::Section
            | Self::Reason
            | Self::Answer
            | Self::Command
            | Self::Other(_) => LINE_MAX,
        }
    }

    const fn way_out(self) -> &'static str {
        match self {
            Self::Brief => {
                "keep the brief's core and add the rest with item_output_add (kind plan)"
            }
            Self::Title => "write a shorter title; the detail goes in `text`",
            Self::Text | Self::Note => {
                "put the detail in `brief` (up to 20000) or add it afterwards with item_output_add (kind plan)"
            }
            Self::Section | Self::Reason | Self::Answer | Self::Command | Self::Other(_) => {
                "shorten it"
            }
        }
    }
}

/// A field written longer than its cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("`{}` is {length} characters, at most {}: {}", .field.name(), .field.cap(), .field.way_out())]
pub struct TooLong {
    /// The field.
    pub field: LimitedField,
    /// Its length, in characters.
    pub length: usize,
}

/// Checks that `text` fits the cap of `field`.
///
/// # Errors
///
/// [`TooLong`] naming the field, its length, the cap and the way out.
pub fn check_length(field: LimitedField, text: &str) -> Result<(), TooLong> {
    let length = text.chars().count();
    if length > field.cap() {
        Err(TooLong { field, length })
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    #[test]
    fn each_field_passes_at_its_cap_and_is_refused_one_character_over() {
        let fields = [
            (LimitedField::Text, 8000),
            (LimitedField::Brief, 20000),
            (LimitedField::Title, 70),
            (LimitedField::Note, 2000),
            (LimitedField::Section, 2000),
            (LimitedField::Reason, 2000),
            (LimitedField::Answer, 2000),
            (LimitedField::Command, 2000),
            (LimitedField::Other("project"), 2000),
        ];
        for (field, cap) in fields {
            assert_eq!(field.cap(), cap, "{field:?}");
            assert_eq!(check_length(field, &"é".repeat(cap)), Ok(()), "{field:?}");
            let refused = check_length(field, &"é".repeat(cap + 1)).unwrap_err();
            assert_eq!(refused.length, cap + 1, "{field:?}");
            let message = refused.to_string();
            for part in [
                format!("`{}`", field.name()),
                format!("{} characters", cap + 1),
                format!("at most {cap}"),
            ] {
                assert!(message.contains(&part), "{message} lacks {part}");
            }
        }
    }

    #[test]
    fn a_long_text_and_a_long_brief_point_to_the_plan_output() {
        let text = check_length(LimitedField::Text, &"x".repeat(9214)).unwrap_err();
        assert_eq!(
            text.to_string(),
            "`text` is 9214 characters, at most 8000: put the detail in `brief` (up to 20000) or add it afterwards with \
             item_output_add (kind plan)"
        );
        let brief = check_length(LimitedField::Brief, &"x".repeat(20001)).unwrap_err();
        assert!(
            brief.to_string().contains("item_output_add (kind plan)"),
            "{brief}"
        );
    }
}
