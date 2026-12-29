//! The headwork side of the video flow (`docs/video-flow.md`).
//!
//! The phone push of me-studio's outbox. Pure: the tick reads the file, these functions decide.

use serde::Deserialize;

/// The event that records the last outbox line pushed; its data holds that line's `id`.
pub const EVENT_OUTBOX_SENT: &str = "push-outbox-sent";

/// One line of me-studio's push outbox.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OutboxEntry {
    /// `<project>-runs_failing-<unix nanos>`.
    pub id: String,
    /// The project, `-` when the failing streak is host-wide.
    #[serde(default)]
    pub project: String,
    /// What failed, `runs_failing`.
    #[serde(default)]
    pub kind: String,
    /// How many runs failed in a row.
    #[serde(default)]
    pub streak: u32,
    /// The short title.
    #[serde(default)]
    pub title: String,
    /// The text to push.
    #[serde(default)]
    pub message: String,
}

impl OutboxEntry {
    /// The text pushed to the phone: the title and the message.
    #[must_use]
    pub fn text(&self) -> String {
        match (self.title.is_empty(), self.message.is_empty()) {
            (false, false) => format!("{}: {}", self.title, self.message),
            (false, true) => self.title.clone(),
            (true, false) => self.message.clone(),
            (true, true) => self.id.clone(),
        }
    }
}

/// The parseable lines of `content` after the line whose id is `last_sent`, found by position.
///
/// A last line without its newline may still be written and is ignored; a line that does not parse is skipped. With no
/// `last_sent`, or one the file no longer holds (a first run, a rotated file), only the newest line is new: older streaks
/// are history and a burst of them would be a flood.
#[must_use]
pub fn new_entries(content: &str, last_sent: Option<&str>) -> Vec<OutboxEntry> {
    let complete = content.rsplit_once('\n').map_or("", |(head, _)| head);
    let entries: Vec<OutboxEntry> = complete
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect();
    let after = last_sent
        .and_then(|id| entries.iter().rposition(|entry| entry.id == id))
        .map_or_else(|| entries.len().saturating_sub(1), |at| at + 1);
    entries.into_iter().skip(after).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str) -> String {
        format!(
            "{{\"id\":\"{id}\",\"at\":\"t\",\"project\":\"-\",\"kind\":\"runs_failing\",\"streak\":2,\"title\":\"T\",\"message\":\"M\"}}\n"
        )
    }

    #[test]
    fn partial_last_line_is_ignored_then_read_once_finished() {
        let mut content = line("a");
        content.push_str("{\"id\":\"b\",\"ti");
        let first = new_entries(&content, None);
        assert_eq!(first.len(), 1, "only the complete line counts");
        assert_eq!(first[0].id, "a", "the first line");
        let finished = format!("{}{}", line("a"), line("b"));
        let next = new_entries(&finished, Some("a"));
        assert_eq!(
            next.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["b"],
            "b arrives once finished"
        );
    }

    #[test]
    fn repeated_read_finds_nothing_new() {
        let content = format!("{}{}", line("a"), line("b"));
        assert!(
            new_entries(&content, Some("b")).is_empty(),
            "nothing after the last id"
        );
    }

    #[test]
    fn new_lines_after_the_cursor_and_garbage_skipped() {
        let content = format!("{}not json\n{}{}", line("a"), line("b"), line("c"));
        let ids: Vec<_> = new_entries(&content, Some("a"))
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, ["b", "c"], "the garbage line is skipped");
    }

    #[test]
    fn unknown_cursor_sends_only_the_newest_line() {
        let content = format!("{}{}", line("a"), line("b"));
        let ids = |last| {
            new_entries(&content, last)
                .into_iter()
                .map(|e| e.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(Some("gone")),
            ["b"],
            "a replaced file sends its newest line"
        );
        assert_eq!(ids(None), ["b"], "a first run sends the newest line");
        assert!(
            new_entries("", None).is_empty(),
            "an empty file sends nothing"
        );
    }

    #[test]
    fn text_joins_title_and_message() {
        let entry = new_entries(&line("a"), None).remove(0);
        assert_eq!(entry.text(), "T: M", "title and message");
    }
}
