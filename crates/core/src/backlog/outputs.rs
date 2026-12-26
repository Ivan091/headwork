//! What agents leave on a ticket (`docs/backlog.md`, section 19): the kinds of stored outputs, the rule a new output
//! must meet, and the plan for exporting a stored report to its file.
//!
//! Pure: the store keeps the rows (`item_outputs`), the binary reads and writes the files.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnknownWord;
use crate::vocabulary::text_enum;

text_enum!(
    /// The kind of an output stored on a ticket. A new kind is a new word here, never a migration: the table keeps it as
    /// text.
    OutputKind, "output kind" {
        /// An explorer's or analyzer's report, full Markdown in the body.
        Report => "report",
        /// An analysis plan.
        Plan => "plan",
        /// A decision: the question, its options and the chosen answer.
        Decision => "decision",
        /// A rendered thumbnail or clip, by path or URL.
        Preview => "preview",
        /// A render a project produced, by path.
        Render => "render",
        /// A free note.
        Note => "note",
        /// A pull request's summary.
        PrSummary => "pr_summary" | "pr-summary",
        /// A review's summary.
        ReviewSummary => "review_summary" | "review-summary",
        /// A link to something outside headwork.
        Link => "link",
    }
);

/// The longest title an output may carry, in characters.
pub const MAX_OUTPUT_TITLE: usize = 200;

/// Why an output cannot be stored.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutputRefusal {
    /// The title is empty or only whitespace.
    #[error("an output needs a title")]
    NoTitle,
    /// The title is longer than [`MAX_OUTPUT_TITLE`] characters or spans lines.
    #[error("an output title is one line of at most {MAX_OUTPUT_TITLE} characters")]
    BadTitle,
    /// Neither a body, a path nor a URL was given.
    #[error("an output needs a body, a path or a url")]
    Empty,
    /// The meta text is not a JSON object.
    #[error("the meta of an output is a JSON object")]
    BadMeta,
}

/// The facts of an output about to be stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputDraft<'a> {
    /// Its title.
    pub title: &'a str,
    /// Its body, empty when it only points somewhere.
    pub body: &'a str,
    /// The file it points at.
    pub path: Option<&'a str>,
    /// The URL it points at.
    pub url: Option<&'a str>,
    /// Whether its meta is a JSON object (an absent meta counts as one).
    pub meta_is_object: bool,
}

/// Checks an output before it is stored.
///
/// # Errors
///
/// Returns the first [`OutputRefusal`] the draft breaks.
pub fn check_output(draft: &OutputDraft<'_>) -> Result<(), OutputRefusal> {
    let title = draft.title.trim();
    if title.is_empty() {
        return Err(OutputRefusal::NoTitle);
    }
    if title.chars().count() > MAX_OUTPUT_TITLE || title.contains(['\n', '\r']) {
        return Err(OutputRefusal::BadTitle);
    }
    let blank = |value: Option<&str>| value.is_none_or(|text| text.trim().is_empty());
    if draft.body.trim().is_empty() && blank(draft.path) && blank(draft.url) {
        return Err(OutputRefusal::Empty);
    }
    if !draft.meta_is_object {
        return Err(OutputRefusal::BadMeta);
    }
    Ok(())
}

/// The media type of a file from its extension, kept in an output's `meta`.
///
/// `None` for a file it does not serve: anything that could run in the page, such as HTML, SVG or scripts, is never served.
#[must_use]
pub fn media_type_of(path: &str) -> Option<&'static str> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (_, extension) = name.rsplit_once('.')?;
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        _ => None,
    }
}

/// Whether outputs of `kind` point at a file whose size, hash and media type are recorded when they are added.
#[must_use]
pub const fn is_file_kind(kind: OutputKind) -> bool {
    matches!(kind, OutputKind::Preview | OutputKind::Render)
}

/// What writing a stored report to its file does, decided from the file as it is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportExport {
    /// The file already holds the stored body: nothing to write.
    Current,
    /// The file is missing or holds what headwork last wrote: write the body.
    Write,
    /// The file changed by hand since headwork last wrote it, or holds another owner's text: keep a copy, then write.
    BackUpThenWrite,
}

/// Decides how a stored report reaches its file, by content hashes (as the `backlog.md` export does).
///
/// `on_disk` is the hash of the file now (`None` when there is no file), `stored` the hash of the stored body, and
/// `last_written` the hash of what headwork wrote there last (`None` when it never wrote it). A file headwork never wrote
/// that differs from the body is kept as a copy too, and so is one whose last text came from another item or another kind
/// of output (`another_owner`).
#[must_use]
pub fn report_export(
    on_disk: Option<&str>,
    stored: &str,
    last_written: Option<&str>,
    another_owner: bool,
) -> ReportExport {
    match on_disk {
        None => ReportExport::Write,
        Some(found) if found == stored => ReportExport::Current,
        Some(found) if Some(found) == last_written && !another_owner => ReportExport::Write,
        Some(_) => ReportExport::BackUpThenWrite,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft<'a>(title: &'a str, body: &'a str) -> OutputDraft<'a> {
        OutputDraft {
            title,
            body,
            path: None,
            url: None,
            meta_is_object: true,
        }
    }

    #[test]
    fn kinds_round_trip_with_aliases() {
        for kind in OutputKind::ALL {
            assert_eq!(kind.as_str().parse::<OutputKind>(), Ok(*kind), "{kind}");
        }
        assert_eq!(
            "pr-summary".parse::<OutputKind>(),
            Ok(OutputKind::PrSummary),
            "the hyphen spelling is accepted"
        );
        assert!(
            "recap".parse::<OutputKind>().is_err(),
            "an unknown kind is refused"
        );
    }

    #[test]
    fn check_output_table() {
        let long = "x".repeat(MAX_OUTPUT_TITLE + 1);
        let cases: &[(OutputDraft<'_>, Result<(), OutputRefusal>)] = &[
            (draft("Report", "body"), Ok(())),
            (draft("  ", "body"), Err(OutputRefusal::NoTitle)),
            (draft("a\nb", "body"), Err(OutputRefusal::BadTitle)),
            (draft(&long, "body"), Err(OutputRefusal::BadTitle)),
            (draft("Report", " "), Err(OutputRefusal::Empty)),
            (
                OutputDraft {
                    path: Some("S:/x.png"),
                    ..draft("Preview", "")
                },
                Ok(()),
            ),
            (
                OutputDraft {
                    url: Some("https://example.com"),
                    ..draft("Link", "")
                },
                Ok(()),
            ),
            (
                OutputDraft {
                    meta_is_object: false,
                    ..draft("Report", "body")
                },
                Err(OutputRefusal::BadMeta),
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(&check_output(input), expected, "{input:?}");
        }
    }

    #[test]
    fn media_types_come_from_the_extension_and_never_include_active_content() {
        let cases = [
            ("S:/a/shot.PNG", Some("image/png")),
            (r"S:\a\clip.mp4", Some("video/mp4")),
            ("x.jpeg", Some("image/jpeg")),
            ("page.html", None),
            ("vector.svg", None),
            ("noextension", None),
            ("S:/dir.png/file", None),
        ];
        for (path, expected) in cases {
            assert_eq!(media_type_of(path), expected, "{path}");
        }
    }

    #[test]
    fn report_export_table() {
        use ReportExport::{BackUpThenWrite, Current, Write};
        let cases = [
            (None, "s", None, false, Write),
            (None, "s", Some("old"), true, Write),
            (Some("s"), "s", None, false, Current),
            (Some("s"), "s", Some("old"), true, Current),
            (Some("old"), "s", Some("old"), false, Write),
            (Some("old"), "s", Some("old"), true, BackUpThenWrite),
            (Some("hand"), "s", Some("old"), false, BackUpThenWrite),
            (Some("hand"), "s", None, false, BackUpThenWrite),
        ];
        for (on_disk, stored, last, another, expected) in cases {
            assert_eq!(
                report_export(on_disk, stored, last, another),
                expected,
                "{on_disk:?} {stored} {last:?} {another}"
            );
        }
    }
}
