//! The "Needs you" table: asks, pull requests, digest facts the user acts on and the user's own items.

use std::fmt::Write as _;

use super::findings::{Shown, shown};
use super::{ItemLine, Place, View, cell, dates, pr_link, table};
use crate::FindingId;
use crate::backlog::{BacklogOwner, BlockReason};
use crate::digest::{FindingFact, age};

/// One row, its cells already safe for a table.
pub(super) type Row = Vec<String>;

fn row(icon: &str, item: String, what: String, todo: String) -> Row {
    vec![icon.to_owned(), item, what, todo]
}

fn number(id: i64) -> String {
    format!("**#{id}**")
}

/// The Item cell and the title for a task's name: its item when it has one, else the name.
fn of_task(view: &View<'_>, task: Option<&str>) -> (String, Option<String>) {
    let Some(name) = task else {
        return ("headwork".to_owned(), None);
    };
    let line = view.input.tasks.iter().find(|line| line.name == name);
    match line.and_then(|line| line.item.map(|item| (item, line.title.as_deref()))) {
        Some((item, title)) => (number(item), title.map(cell)),
        None => (cell(name), None),
    }
}

pub(super) fn rows(view: &View<'_>) -> Vec<Row> {
    let mut rows = Vec::new();
    asks(&mut rows, view);
    for waiting in &view.input.waiting_prs {
        let (item, title) = of_task(view, Some(&waiting.task));
        let links: Vec<String> = waiting.urls.iter().map(|url| pr_link(url)).collect();
        rows.push(row(
            "🔀",
            item,
            title.unwrap_or_else(|| cell(&waiting.task)),
            format!("review and merge {}", links.join(" ")),
        ));
    }
    for lost in &view.input.lost {
        let (item, _) = of_task(view, lost.task.as_deref());
        rows.push(row(
            "🕳️",
            item,
            format!(
                "Unanswered review ask {}: {} (ended: {})",
                lost.id,
                cell(&lost.question),
                cell(&lost.reason)
            ),
            "look at the result".to_owned(),
        ));
    }
    for comment in &view.input.comments {
        let (item, _) = of_task(view, Some(&comment.task));
        let held = comment
            .reason
            .as_ref()
            .map_or_else(String::new, |reason| format!(", held: {}", cell(reason)));
        rows.push(row(
            "💬",
            item,
            format!(
                "Pull request comments not delivered: {}{held}",
                comment.count
            ),
            "resume the task".to_owned(),
        ));
    }
    for note in &view.input.notes {
        rows.push(row(
            "🧩",
            "migration".to_owned(),
            cell(&note.title),
            format!(
                "ask the desk to run `headwork migrate apply {}`",
                cell(&note.address)
            ),
        ));
    }
    for item in view
        .placed(Place::Needs)
        .filter(|item| View::for_user(item))
    {
        rows.push(blocked(item));
    }
    rows.extend(
        view.input
            .findings
            .iter()
            .filter_map(|finding| found(view, finding)),
    );
    for item in view
        .placed(Place::Needs)
        .filter(|item| !View::for_user(item))
    {
        rows.push(own(view, item));
    }
    rows
}

fn asks(rows: &mut Vec<Row>, view: &View<'_>) {
    for ask in &view.input.asks {
        let (item, _) = of_task(view, ask.task.as_deref());
        let mut what = cell(&ask.question);
        for (at, option) in ask.options.iter().enumerate() {
            let _ = write!(what, "<br>{}. {}", at + 1, cell(option));
        }
        let todo = ask.task.as_deref().map_or_else(
            || format!("answer ask {}", ask.id),
            |task| format!("answer in the tab of {}", cell(task)),
        );
        rows.push(row("❓", item, what, todo));
    }
}

fn blocked(item: &ItemLine) -> Row {
    let (reason, note) = item
        .blocked
        .as_ref()
        .map_or((BlockReason::Partial, None), |(reason, note)| {
            (*reason, note.as_deref())
        });
    let (what, todo) = match reason {
        BlockReason::TaskLost => ("its task was lost", "start it again or cancel it"),
        BlockReason::DepCancelled => (
            "a dependency was cancelled",
            "drop the dependency or cancel it",
        ),
        BlockReason::Partial
        | BlockReason::Decision
        | BlockReason::Depends
        | BlockReason::Event
        | BlockReason::Paused
        | BlockReason::DepPaused => ("left unfinished", "finish or cancel it on its ticket"),
    };
    let note = note.map_or_else(String::new, |note| format!(" - {}", cell(note)));
    let whose = if item.owner == BacklogOwner::User {
        " (yours)"
    } else {
        ""
    };
    row(
        "⛔",
        number(item.id),
        format!("{}{whose}: {what}{note}", cell(&item.title)),
        todo.to_owned(),
    )
}

fn found(view: &View<'_>, finding: &FindingFact) -> Option<Row> {
    let Shown::Row { icon, what, todo } = shown(&finding.kind) else {
        return None;
    };
    let release = finding.kind == FindingId::ReleaseFailed.as_str();
    let (item, title) = match (finding.item, finding.task.as_deref()) {
        (Some(id), _) => (
            number(id),
            view.items.get(&id).map(|line| cell(&line.title)),
        ),
        (None, Some(task)) => of_task(view, Some(task)),
        (None, None) if release => ("**release**".to_owned(), None),
        (None, None) => (cell(&finding.kind), None),
    };
    let mut said = title.map_or_else(|| what.to_owned(), |title| format!("{title}: {what}"));
    if let Some(reason) = finding
        .reason
        .as_deref()
        .filter(|reason| !reason.is_empty())
    {
        let _ = write!(said, " ({})", cell(reason));
    }
    let _ = write!(said, ", {} ago", age(finding.open_s));
    let mut todo = todo.to_owned();
    if let Some(why) = finding.why.as_deref().filter(|_| finding.item.is_none()) {
        let _ = write!(said, " - {}", cell(why));
    } else if finding.kind == FindingId::ItemStranded.as_str()
        && let Some(why) = &finding.why
    {
        todo = cell(why);
    }
    Some(row(icon, item, said, todo))
}

fn own(view: &View<'_>, item: &ItemLine) -> Row {
    let mut todo = "yours to do".to_owned();
    if let Some(from) = item
        .not_before
        .as_ref()
        .filter(|from| dates::day_number(from) > view.today)
    {
        let _ = write!(todo, " from {}", dates::short(from));
    }
    if let Some(due) = &item.due {
        let _ = write!(todo, ", due {}", dates::short(due));
    }
    if !item.waits.is_empty() {
        let _ = write!(todo, ", after {}", super::sections::numbers(&item.waits));
    }
    row("👤", number(item.id), cell(&item.title), todo)
}

pub(super) fn write(text: &mut String, view: &View<'_>, rows: &[Row]) {
    let _ = writeln!(text, "## 🔴 Needs you\n");
    if rows.is_empty() {
        let _ = writeln!(text, "Nothing waits on you.\n");
    } else {
        table(text, &["", "Item", "What", "Do"], rows);
    }
    let worktrees = view
        .input
        .findings
        .iter()
        .filter(|finding| shown(&finding.kind) == Shown::Counted)
        .count();
    if worktrees > 0 || view.input.unread > 0 {
        let _ = writeln!(
            text,
            "Also: kept worktrees: {worktrees}, unread reports: {} (`headwork digest`).\n",
            view.input.unread
        );
    }
}
