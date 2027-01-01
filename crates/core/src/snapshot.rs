//! The Markdown snapshot of the board and the backlog (`headwork snapshot`, `docs/internals.md`, "The snapshot").
//!
//! [`render`] is pure: it turns the typed facts of a [`SnapshotInput`] into one shareable file, today's date included. The
//! input holds no token, no full brief and no recap, so the file never can.

mod chart;
mod dates;
mod findings;
mod needs;
mod sections;
#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::string_slice,
    reason = "test code"
)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::backlog::{BacklogDate, BacklogOwner, BlockReason};
use crate::digest::{CommentFact, FindingFact, LostFact, NoteFact, PrFact};

/// How many days back the count of finished items reaches.
pub const RECENT_DAYS: u32 = 14;

/// Whether an item finished on `day` is listed by name: it finished today or yesterday.
#[must_use]
pub fn is_recent(day: &BacklogDate, today: &BacklogDate) -> bool {
    dates::day_number(day) >= dates::day_number(today) - 1
}

/// An ask that waits on the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskLine {
    /// The ask's id.
    pub id: i64,
    /// The task's name; none for an ask without a task.
    pub task: Option<String>,
    /// The question.
    pub question: String,
    /// The options, in order.
    pub options: Vec<String>,
}

/// A pull request of a live task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrLink {
    /// The URL.
    pub url: String,
    /// How its checks stand, when the tick has asked.
    pub checks: Option<String>,
}

/// One task on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLine {
    /// `<project>-<slug>`.
    pub name: String,
    /// The project.
    pub project: String,
    /// The lead's name when this task is a part of one.
    pub lead: Option<String>,
    /// The backlog item it works on.
    pub item: Option<i64>,
    /// That item's short title.
    pub title: Option<String>,
    /// The epic that item belongs to, with its title.
    pub epic: Option<(i64, String)>,
    /// The lifecycle state.
    pub state: String,
    /// Its pull request.
    pub pr: Option<PrLink>,
}

/// One open backlog item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemLine {
    /// The id.
    pub id: i64,
    /// Whether it is an epic.
    pub epic: bool,
    /// The epic it belongs to.
    pub parent: Option<i64>,
    /// The short title.
    pub title: String,
    /// The project.
    pub project: String,
    /// Whose it is.
    pub owner: BacklogOwner,
    /// The first day it may start.
    pub not_before: Option<BacklogDate>,
    /// The day it is due.
    pub due: Option<BacklogDate>,
    /// The dependencies still open: not done, or done and not installed.
    pub waits: Vec<i64>,
    /// Why it is blocked, with the note.
    pub blocked: Option<(BlockReason, Option<String>)>,
}

/// One item finished in the last [`RECENT_DAYS`] days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedLine {
    /// The id.
    pub id: i64,
    /// The short title.
    pub title: String,
    /// The project.
    pub project: String,
    /// The day it was done or cancelled.
    pub finished: BacklogDate,
    /// Whether it was cancelled.
    pub cancelled: bool,
    /// Its pull requests; filled for today's and yesterday's.
    pub prs: Vec<String>,
}

/// Everything a snapshot shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInput {
    /// When it was taken, local time, `YYYY-MM-DD HH:MM`.
    pub generated_at: String,
    /// Today on this machine's clock.
    pub today: BacklogDate,
    /// The headwork version.
    pub version: String,
    /// The machine mode.
    pub machine: String,
    /// The dispatch pause line, when dispatch is paused.
    pub dispatch: Option<String>,
    /// The gates line, when a gate is busy.
    pub gates: Option<String>,
    /// The asks that wait on the user.
    pub asks: Vec<AskLine>,
    /// The pull requests that wait on the user.
    pub waiting_prs: Vec<PrFact>,
    /// The `Merge` asks that ended unanswered.
    pub lost: Vec<LostFact>,
    /// The tasks whose pull request comments wait undelivered.
    pub comments: Vec<CommentFact>,
    /// The migration notes that wait.
    pub notes: Vec<NoteFact>,
    /// The standing findings.
    pub findings: Vec<FindingFact>,
    /// How many finished items have results the user has not read.
    pub unread: usize,
    /// The tasks, by project and queue order.
    pub tasks: Vec<TaskLine>,
    /// Every backlog item that is not finished.
    pub items: Vec<ItemLine>,
    /// How many children each epic has and how many of them are done, by epic id.
    pub epic_counts: BTreeMap<i64, (usize, usize)>,
    /// The items finished in the last [`RECENT_DAYS`] days, newest first.
    pub finished: Vec<FinishedLine>,
}

/// Where an open item is listed, besides its epic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Needs,
    Flagged,
    Parked,
    Running,
    Epic,
    Folded,
    Next,
}

/// The open items and what follows from them, worked out once.
#[derive(Debug)]
struct View<'a> {
    input: &'a SnapshotInput,
    items: BTreeMap<i64, &'a ItemLine>,
    running: BTreeSet<i64>,
    today: i64,
}

impl<'a> View<'a> {
    fn new(input: &'a SnapshotInput) -> Self {
        Self {
            input,
            items: input.items.iter().map(|item| (item.id, item)).collect(),
            running: input
                .tasks
                .iter()
                .filter(|task| task.state != "closed")
                .filter_map(|task| task.item)
                .collect(),
            today: dates::day_number(&input.today),
        }
    }

    fn open_epic(&self, id: Option<i64>) -> Option<&'a ItemLine> {
        id.and_then(|id| self.items.get(&id).copied())
            .filter(|item| item.epic)
    }

    fn parked(item: &ItemLine) -> bool {
        item.blocked.as_ref().is_some_and(|(reason, _)| {
            *reason == BlockReason::Decision
                || (!reason.waits_on_user() && *reason != BlockReason::Depends)
        })
    }

    fn for_user(item: &ItemLine) -> bool {
        item.blocked
            .as_ref()
            .is_some_and(|(reason, _)| reason.waits_on_user() && *reason != BlockReason::Decision)
    }

    fn named_by_a_finding(&self, id: i64) -> bool {
        self.input.findings.iter().any(|finding| {
            finding.item == Some(id)
                && matches!(findings::shown(&finding.kind), findings::Shown::Row { .. })
        })
    }

    fn place(&self, item: &ItemLine) -> Place {
        let parent = self.open_epic(item.parent);
        let folded = parent.is_some_and(Self::parked);
        let dated = item.not_before.is_some() || item.due.is_some();
        if Self::for_user(item) {
            Place::Needs
        } else if self.running.contains(&item.id) {
            Place::Running
        } else if item.owner == BacklogOwner::User && item.blocked.is_none() {
            Place::Needs
        } else if item.blocked.is_none() && self.named_by_a_finding(item.id) {
            Place::Flagged
        } else if folded {
            Place::Folded
        } else if Self::parked(item) {
            Place::Parked
        } else if !dated && (item.epic || (parent.is_some() && !item.waits.is_empty())) {
            Place::Epic
        } else {
            Place::Next
        }
    }

    fn placed(&self, place: Place) -> impl Iterator<Item = &'a ItemLine> + '_ {
        self.input
            .items
            .iter()
            .filter(move |item| self.place(item) == place)
    }
}

/// The snapshot as Markdown.
#[must_use]
pub fn render(input: &SnapshotInput) -> String {
    let view = View::new(input);
    let needs = needs::rows(&view);
    let running = sections::running(&view);
    let next = sections::next(&view);
    let parked = sections::parked(&view);
    let closed = sections::closed(&view);

    let mut text = String::new();
    let _ = writeln!(text, "# headwork, {}\n", dates::title(&input.generated_at));
    let _ = writeln!(
        text,
        "🔴 **{} need you** · 🟢 **{} running** · 📅 **next:** {} · ⏸️ **{} parked** · ✅ **{} closed since yesterday**\n",
        needs.len(),
        running.count,
        next.first,
        parked.count,
        closed.count
    );
    let mut facts = vec![
        format!("headwork {}", input.version),
        format!("machine {}", input.machine),
    ];
    if let Some(gates) = &input.gates {
        facts.push(format!("gates {gates}"));
    }
    let _ = writeln!(text, "{}\n", cell(&facts.join(" · ")));
    if let Some(dispatch) = &input.dispatch {
        let _ = writeln!(text, "⏸️ **Dispatch is paused:** {}\n", cell(dispatch));
    }
    needs::write(&mut text, &view, &needs);
    text.push_str(&running.text);
    text.push_str(&next.text);
    sections::epics(&mut text, &view);
    text.push_str(&parked.text);
    text.push_str(&closed.text);
    text
}

/// A value made safe for one table cell.
fn cell(value: &str) -> String {
    value
        .replace(['\r', '\n'], " ")
        .replace('\\', "\\\\")
        .replace('|', "\\|")
}

/// A Markdown table from its header and rows; the cells are already safe.
fn table(text: &mut String, header: &[&str], rows: &[Vec<String>]) {
    let _ = writeln!(text, "| {} |", header.join(" | "));
    let _ = writeln!(text, "|{}", "---|".repeat(header.len()));
    for row in rows {
        let _ = writeln!(text, "| {} |", row.join(" | "));
    }
    text.push('\n');
}

/// `[PR <number>](url)`.
fn pr_link(url: &str) -> String {
    let number = url
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|last| !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit()));
    let label = number.map_or_else(|| "PR".to_owned(), |number| format!("PR {number}"));
    format!(
        "[{label}]({})",
        url.replace(' ', "%20")
            .replace('(', "%28")
            .replace(')', "%29")
            .replace('|', "%7C")
    )
}
