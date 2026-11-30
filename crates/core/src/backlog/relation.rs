//! Relations between two backlog items (`docs/backlog.md`, section 18): "see also" and "duplicate of".
//!
//! A relation is stored as one note line on each item, so it needs no table and travels through the export and import.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnknownWord;
use crate::vocabulary::text_enum;

text_enum!(
    /// How two items relate.
    Relation, "item relation" {
        /// Each item is worth reading with the other.
        SeeAlso => "see-also",
        /// The first item repeats the second.
        DuplicateOf => "duplicate",
    }
);

impl Relation {
    /// The note lines the relation adds: first for `item`, naming `other`, then for `other`, naming `item`.
    #[must_use]
    pub fn notes(self, item: i64, other: i64) -> (String, String) {
        match self {
            Self::SeeAlso => (format!("See also #{other}"), format!("See also #{item}")),
            Self::DuplicateOf => (
                format!("Duplicate of #{other}"),
                format!("Duplicated by #{item}"),
            ),
        }
    }
}

/// Returns `notes` with `line` added, or `None` when it already holds it.
#[must_use]
pub fn with_relation_note(notes: &[String], line: &str) -> Option<Vec<String>> {
    if notes.iter().any(|note| note.trim() == line) {
        return None;
    }
    let mut next = notes.to_vec();
    next.push(line.to_owned());
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn see_also_names_each_item_on_the_other() {
        assert_eq!(
            Relation::SeeAlso.notes(3, 9),
            ("See also #9".to_owned(), "See also #3".to_owned())
        );
    }

    #[test]
    fn duplicate_names_the_original_and_the_copy() {
        assert_eq!(
            Relation::DuplicateOf.notes(3, 9),
            ("Duplicate of #9".to_owned(), "Duplicated by #3".to_owned())
        );
    }

    #[test]
    fn a_note_already_there_is_not_added_twice() {
        let notes = vec!["See also #9".to_owned()];
        assert_eq!(with_relation_note(&notes, "See also #9"), None);
        assert_eq!(
            with_relation_note(&notes, "See also #4"),
            Some(vec!["See also #9".to_owned(), "See also #4".to_owned()])
        );
    }

    #[test]
    fn the_words_parse() {
        assert_eq!("see-also".parse::<Relation>().ok(), Some(Relation::SeeAlso));
        assert_eq!(
            "duplicate".parse::<Relation>().ok(),
            Some(Relation::DuplicateOf)
        );
    }
}
