//! Validated names: project names, task slugs and the task names built from them, and session addresses.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Why a string is not a valid name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    /// The string is empty.
    #[error("a name must not be empty")]
    Empty,
    /// The string does not start with a lowercase letter or a digit.
    #[error("`{0}` must start with a lowercase letter or a digit")]
    BadStart(String),
    /// The string holds a character other than a lowercase letter, a digit or `-`.
    #[error("`{0}` may hold only lowercase letters, digits and `-`")]
    BadCharacter(String),
    /// The string ends with `-`.
    #[error("`{0}` must not end with `-`")]
    TrailingHyphen(String),
}

fn check_kebab(text: &str) -> Result<(), NameError> {
    let mut chars = text.chars();
    let first = chars.next().ok_or(NameError::Empty)?;
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(NameError::BadStart(text.to_owned()));
    }
    if !text
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(NameError::BadCharacter(text.to_owned()));
    }
    if text.ends_with('-') {
        return Err(NameError::TrailingHyphen(text.to_owned()));
    }
    Ok(())
}

macro_rules! kebab_name {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Validates `text` as a kebab-case name.
            ///
            /// # Errors
            ///
            /// Returns a [`NameError`] when `text` is empty, does not start with a lowercase letter or digit,
            /// holds other characters than lowercase letters, digits and `-`, or ends with `-`.
            pub fn new(text: impl Into<String>) -> Result<Self, NameError> {
                let text = text.into();
                check_kebab(&text)?;
                Ok(Self(text))
            }

            /// The name as a string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = NameError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Self::new(text)
            }
        }

        impl TryFrom<String> for $name {
            type Error = NameError;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                Self::new(text)
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> Self {
                name.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

kebab_name!(
    /// A project's name, the key of its `[project.<name>]` table, such as `me-sim`.
    ProjectName
);

impl ProjectName {
    /// `headwork`, the project `[update]` names when it names none.
    #[must_use]
    pub fn headwork() -> Self {
        Self("headwork".to_owned())
    }
}

kebab_name!(
    /// A task's slug within its project, such as `sand-cascade`.
    Slug
);

/// A task's full name, `<project>-<slug>`: the session and Remote Control name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskName {
    project: ProjectName,
    slug: Slug,
}

impl TaskName {
    /// Joins a project name and a slug.
    #[must_use]
    pub const fn new(project: ProjectName, slug: Slug) -> Self {
        Self { project, slug }
    }

    /// The project part.
    #[must_use]
    pub const fn project(&self) -> &ProjectName {
        &self.project
    }

    /// The slug part.
    #[must_use]
    pub const fn slug(&self) -> &Slug {
        &self.slug
    }

    /// Splits a full name against the known projects; the longest matching project name wins, so `me-sim-x` and
    /// `me-studio-x` resolve even though both projects start with `me-`. `project/slug` is accepted too.
    #[must_use]
    pub fn resolve<'a>(
        text: &str,
        projects: impl IntoIterator<Item = &'a ProjectName>,
    ) -> Option<Self> {
        if let Some((project, slug)) = text.split_once('/') {
            return Some(Self::new(
                ProjectName::new(project).ok()?,
                Slug::new(slug).ok()?,
            ));
        }
        projects
            .into_iter()
            .filter_map(|project| {
                let rest = text.strip_prefix(project.as_str())?.strip_prefix('-')?;
                Slug::new(rest)
                    .ok()
                    .map(|slug| Self::new(project.clone(), slug))
            })
            .max_by_key(|name| name.project.as_str().len())
    }
}

/// The name a task shows in the Claude app and, by default, in its tab.
///
/// It is the task's slug, or `<project>-<slug>` when a live task of another project (`live`, as `(project, slug)`
/// pairs) has the same slug. Only free slugs can clash, since item ids are global.
#[must_use]
pub fn shown_name<'a>(
    project: &str,
    slug: &str,
    live: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> String {
    let clash = live
        .into_iter()
        .any(|(other, other_slug)| other_slug == slug && other != project);
    if clash {
        format!("{project}-{slug}")
    } else {
        slug.to_owned()
    }
}

/// The most characters of a session name made from a backlog item ([`item_session_name`]).
pub const SHOWN_CHARS: usize = 40;

/// The fewest characters a title keeps when it is cut at a punctuation mark.
const CUT_FLOOR: usize = 10;

const CUT_MARKS: [&str; 4] = ["; ", ": ", ", ", " ("];

const TRAILING_FILLER: [&str; 22] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "its", "of", "on",
    "or", "that", "the", "to", "vs", "with", "&",
];

/// The kind of session that works on a backlog item, which its name marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemSession<'a> {
    /// A build, an epic's child included.
    Build,
    /// An analysis.
    Analysis,
    /// The first review part.
    Review,
    /// Any other part, by its slug after its lead's.
    Part(&'a str),
}

/// The name of a session that works on item `item`, at most [`SHOWN_CHARS`] characters.
///
/// It is `<id> <title>` for a build, `a<id> <title>` for an analysis, `r<id> <title>` for the first review part and
/// `<id> <part>: <title>` for any other part. The title loses what would split an address or a tab name, and is
/// shortened at a punctuation mark or a word when it does not fit.
#[must_use]
pub fn item_session_name(item: i64, kind: ItemSession<'_>, title: &str) -> String {
    let prefix = match kind {
        ItemSession::Build => item.to_string(),
        ItemSession::Analysis => format!("a{item}"),
        ItemSession::Review => format!("r{item}"),
        ItemSession::Part(part) => format!("{item} {part}"),
    };
    let mark = match kind {
        ItemSession::Part(_) => ":",
        ItemSession::Build | ItemSession::Analysis | ItemSession::Review => "",
    };
    let title = cleaned(title);
    if title.is_empty() {
        return cut_to(&prefix, SHOWN_CHARS);
    }
    let head = format!("{prefix}{mark} ");
    let room = SHOWN_CHARS.saturating_sub(head.chars().count());
    cut_to(&format!("{head}{}", shortened(&title, room)), SHOWN_CHARS)
}

/// Whether `name` has the form [`item_session_name`] gives: an optional `a` or `r`, an item id and a space. A slug,
/// a project's name and `<project>/<slug>` never do.
#[must_use]
pub fn is_item_session_name(name: &str) -> bool {
    let rest = name.strip_prefix(['a', 'r']).unwrap_or(name);
    rest.split_once(' ')
        .is_some_and(|(id, _)| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

/// A session name as part of a file name: spaces and the characters Windows refuses in one become `-`.
#[must_use]
pub fn file_name_of(session: &str) -> String {
    session.replace([' ', '\\', '/', ':', '*', '?', '"', '<', '>', '|'], "-")
}

fn cleaned(title: &str) -> String {
    title
        .split_whitespace()
        .map(|word| {
            word.chars()
                .filter(|c| !is_unsafe_char(*c) && !matches!(c, '"' | '`' | '[' | ']' | '/'))
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn cut_to(text: &str, room: usize) -> String {
    if text.chars().count() <= room {
        return text.to_owned();
    }
    let kept: String = text.chars().take(room.saturating_sub(1)).collect();
    format!("{}\u{2026}", kept.trim_end())
}

fn shortened(title: &str, room: usize) -> String {
    if title.chars().count() <= room {
        return title.to_owned();
    }
    let keep = room.saturating_sub(1);
    let fits = |end: &usize| {
        title
            .get(..*end)
            .is_some_and(|kept| kept.chars().count() <= keep)
    };
    let at_mark = CUT_MARKS
        .iter()
        .flat_map(|mark| title.match_indices(mark).map(|(at, _)| at))
        .filter(|end| {
            title
                .get(..*end)
                .is_some_and(|kept| kept.chars().count() >= CUT_FLOOR)
        })
        .filter(fits)
        .min();
    let at_word = || {
        title
            .match_indices(' ')
            .map(|(at, _)| at)
            .filter(fits)
            .max()
    };
    let kept = at_mark.or_else(at_word).and_then(|end| title.get(..end));
    let Some(kept) = kept else {
        return cut_to(title, room);
    };
    format!("{}\u{2026}", without_filler(kept))
}

fn without_filler(text: &str) -> &str {
    let trim = |text: &'_ str| -> usize {
        text.trim_end_matches([
            ' ', ',', ';', ':', '.', '-', '(', '\u{2013}', '\u{2014}', '\u{2026}',
        ])
        .len()
    };
    let mut kept = text.get(..trim(text)).unwrap_or(text);
    while let Some((before, last)) = kept.rsplit_once(' ') {
        if !TRAILING_FILLER.contains(&last.to_ascii_lowercase().as_str()) {
            break;
        }
        kept = before.get(..trim(before)).unwrap_or(before);
    }
    kept
}

impl fmt::Display for TaskName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.project, self.slug)
    }
}

/// Whether a character in agent-written text could change how the text around it shows.
///
/// That is a control character, a bidirectional override or isolate, a zero-width character, the byte-order mark, or a
/// line or paragraph separator; it applies to addresses, summaries and subagent labels.
#[must_use]
pub const fn is_unsafe_char(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
        )
}

/// Agent-written `text` kept for the store: trimmed, without [`is_unsafe_char`] characters and cut to
/// `limit` characters; none when nothing is left.
#[must_use]
pub fn kept_text(text: &str, limit: usize) -> Option<String> {
    let kept: String = text
        .trim()
        .chars()
        .filter(|character| !is_unsafe_char(*character))
        .take(limit)
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// What Claude Code's `SendMessage` tool takes after a session's name when two sessions share it: `name [ref]`, the
/// `[ref]` copied from its `ListAgents` listing. The name before it is the address.
pub const ADDRESS_REF_MARK: &str = " [";

/// The name a `SendMessage` address names, without a `[ref]` (see [`ADDRESS_REF_MARK`]).
#[must_use]
pub fn bare_address(address: &str) -> &str {
    address
        .split_once(ADDRESS_REF_MARK)
        .map_or(address, |(name, _)| name)
        .trim()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    #[test]
    fn kept_text_trims_cuts_and_drops_unsafe_characters() {
        let table = [
            ("  lead  ", 10, Some("lead")),
            ("a\u{202E}b\u{200B}c\u{1b}[2J", 10, Some("abc[2J")),
            ("žžžž", 2, Some("žž")),
            (" \u{2028} ", 10, None),
        ];
        for (text, limit, kept) in table {
            assert_eq!(kept_text(text, limit).as_deref(), kept, "{text:?}");
        }
        assert!(
            is_unsafe_char('\u{2066}') && !is_unsafe_char('é'),
            "isolates are unsafe, letters are not"
        );
    }

    #[test]
    fn a_bare_address_drops_its_ref() {
        assert_eq!(bare_address(" lead [ab12]"), "lead", "the name");
        assert_eq!(bare_address("lead"), "lead", "no ref");
    }

    #[test]
    fn item_sessions_are_named_by_number_and_readable_title() {
        let build = ItemSession::Build;
        let cases = [
            (
                1162,
                build,
                "Deploy after the merge in the background, past minute 07",
                "1162 Deploy after the merge\u{2026}",
            ),
            (
                1174,
                build,
                "Safe takeover of dead locks",
                "1174 Safe takeover of dead locks",
            ),
            (
                1176,
                build,
                "Enforce six ready guard rules",
                "1176 Enforce six ready guard rules",
            ),
            (
                1176,
                ItemSession::Review,
                "Enforce six ready guard rules",
                "r1176 Enforce six ready guard rules",
            ),
            (
                1181,
                build,
                "Safe takeover of a dead lock",
                "1181 Safe takeover of a dead lock",
            ),
            (
                1184,
                ItemSession::Analysis,
                "Let workers set \"after #N\", and review what else they may do",
                "a1184 Let workers set after #N\u{2026}",
            ),
            (
                1185,
                ItemSession::Analysis,
                "Clear session and tab names in the sidebar and Remote Control",
                "a1185 Clear session and tab names\u{2026}",
            ),
            (
                7,
                build,
                "Read `a/b` [x]\tand  \"c\"\u{202E}",
                "7 Read ab x and c",
            ),
            (
                7,
                build,
                "Short: a very long explanation of the rest",
                "7 Short: a very long explanation\u{2026}",
            ),
            (
                7,
                build,
                "Watchdog alarm: a very long explanation",
                "7 Watchdog alarm\u{2026}",
            ),
            (
                7,
                build,
                "abcdefghijklmnopqrstuvwxyzabcdefghijklmnop",
                "7 abcdefghijklmnopqrstuvwxyzabcdefghijk\u{2026}",
            ),
            (
                1176,
                ItemSession::Part("review-2"),
                "Enforce six ready guard rules",
                "1176 review-2: Enforce six ready guard\u{2026}",
            ),
            (
                1176,
                ItemSession::Part("docs"),
                "Fix it",
                "1176 docs: Fix it",
            ),
            (9, build, " \" ", "9"),
        ];
        for (item, kind, title, want) in cases {
            let got = item_session_name(item, kind, title);
            assert_eq!(got, want, "{title:?}");
            assert!(got.chars().count() <= SHOWN_CHARS, "{got:?}");
        }
    }

    #[test]
    fn a_long_title_and_a_long_part_stay_within_the_limit() {
        let title = "word ".repeat(14);
        assert_eq!(title.chars().count(), 70, "the longest title an item takes");
        for kind in [
            ItemSession::Build,
            ItemSession::Part("a-very-long-part-name-of-a-lead-task"),
        ] {
            let got = item_session_name(1200, kind, &title);
            assert!(got.chars().count() <= SHOWN_CHARS, "{got:?}");
            assert!(got.ends_with('\u{2026}'), "{got:?}");
        }
    }

    #[test]
    fn only_item_session_names_are_told_apart() {
        for yes in [
            "1176 Fix",
            "a1184 Let",
            "r1176 Enforce",
            "1176 review-2: Fix",
        ] {
            assert!(is_item_session_name(yes), "{yes}");
        }
        for no in ["i7-x", "desk", "headwork/1176", "a 1", "x1 y", "1176"] {
            assert!(!is_item_session_name(no), "{no}");
        }
        assert_eq!(
            file_name_of("7 part: a?"),
            "7-part--a-",
            "no space and no character a file name refuses"
        );
    }

    #[test]
    fn accepts_kebab_case() {
        for good in ["me-sim", "a", "sand-cascade-2", "0day"] {
            assert!(Slug::new(good).is_ok(), "{good} should be valid");
        }
    }

    #[test]
    fn rejects_other_forms() {
        assert_eq!(Slug::new(""), Err(NameError::Empty));
        assert!(
            matches!(Slug::new("-a"), Err(NameError::BadStart(_))),
            "leading hyphen"
        );
        assert!(
            matches!(Slug::new("Sand"), Err(NameError::BadStart(_))),
            "uppercase start"
        );
        assert!(
            matches!(Slug::new("sand_cascade"), Err(NameError::BadCharacter(_))),
            "underscore"
        );
        assert!(
            matches!(Slug::new("sand-"), Err(NameError::TrailingHyphen(_))),
            "trailing hyphen"
        );
    }

    #[test]
    fn resolves_the_longest_project_prefix() {
        let projects = [
            ProjectName::new("me").unwrap(),
            ProjectName::new("me-sim").unwrap(),
        ];
        let name = TaskName::resolve("me-sim-sand", &projects).unwrap();
        assert_eq!(name.project().as_str(), "me-sim", "longest project wins");
        assert_eq!(name.slug().as_str(), "sand", "slug is the rest");
        assert_eq!(
            name.to_string(),
            "me-sim-sand",
            "display joins with a hyphen"
        );
    }

    #[test]
    fn resolves_slash_form_and_rejects_unknown() {
        let projects = [ProjectName::new("me-sim").unwrap()];
        let name = TaskName::resolve("other/x", &projects).unwrap();
        assert_eq!(
            name.to_string(),
            "other-x",
            "slash form needs no known project"
        );
        assert!(
            TaskName::resolve("other-x", &projects).is_none(),
            "unknown project"
        );
    }

    #[test]
    fn shown_name_is_the_slug_unless_another_project_has_it_live() {
        let cases = [
            ("alone", vec![], "i7-x"),
            ("own task only", vec![("headwork", "i7-x")], "i7-x"),
            ("other slug", vec![("me-sim", "i8-y")], "i7-x"),
            ("clash", vec![("me-sim", "i7-x")], "headwork-i7-x"),
        ];
        for (label, live, want) in cases {
            assert_eq!(shown_name("headwork", "i7-x", live), want, "{label}");
        }
    }
}
