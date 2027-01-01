//! The tables after "Needs you".

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::{FinishedLine, ItemLine, Place, TaskLine, View, cell, chart, dates, pr_link, table};
use crate::backlog::{BacklogDate, BlockReason};

/// One section's text with what the summary line says about it.
#[derive(Debug)]
pub(super) struct Section {
    pub(super) text: String,
    pub(super) count: usize,
    pub(super) first: String,
}

impl Section {
    fn new(
        heading: &str,
        header: &[&str],
        rows: &[Vec<String>],
        empty: &str,
        first: String,
    ) -> Self {
        let mut text = format!("## {heading}\n\n");
        if rows.is_empty() {
            let _ = writeln!(text, "{empty}\n");
        } else {
            table(&mut text, header, rows);
        }
        Self {
            text,
            count: rows.len(),
            first,
        }
    }
}

/// `#1 #2`.
pub(super) fn numbers(ids: &[i64]) -> String {
    let ids: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
    ids.join(" ")
}

/// Leads in queue order, each followed by its parts.
fn ordered<'a>(view: &View<'a>) -> Vec<(&'a TaskLine, bool)> {
    let tasks = &view.input.tasks;
    let has_lead = |task: &TaskLine| {
        task.lead
            .as_deref()
            .is_some_and(|lead| tasks.iter().any(|other| other.name == lead))
    };
    let mut ordered = Vec::new();
    for task in tasks.iter().filter(|task| !has_lead(task)) {
        ordered.push((task, false));
        ordered.extend(
            tasks
                .iter()
                .filter(|part| part.lead.as_deref() == Some(task.name.as_str()))
                .map(|part| (part, true)),
        );
    }
    ordered
}

pub(super) fn running(view: &View<'_>) -> Section {
    let tasks = ordered(view);
    let states = tasks.iter().any(|(task, _)| task.state != "working");
    let prs = tasks.iter().any(|(task, _)| task.pr.is_some());
    let mut header = vec!["Item", "What", "Project", "Part of"];
    if states {
        header.push("State");
    }
    if prs {
        header.push("Pull request");
    }
    let rows: Vec<Vec<String>> = tasks
        .iter()
        .map(|(task, part)| {
            let what = match (&task.title, part) {
                (_, true) => format!("↳ {}", cell(&task.name)),
                (Some(title), false) => cell(title),
                (None, false) => cell(&task.name),
            };
            let mut row = vec![
                task.item
                    .map_or_else(|| "-".to_owned(), |id| format!("**#{id}**")),
                what,
                cell(&task.project),
                task.epic
                    .as_ref()
                    .map_or_else(String::new, |(id, title)| format!("#{id} {}", cell(title))),
            ];
            if states {
                row.push(cell(&task.state));
            }
            if prs {
                row.push(task.pr.as_ref().map_or_else(String::new, |pr| {
                    let checks = pr
                        .checks
                        .as_ref()
                        .map_or_else(String::new, |checks| format!(" checks {}", cell(checks)));
                    format!("{}{checks}", pr_link(&pr.url))
                }));
            }
            row
        })
        .collect();
    let live = tasks
        .iter()
        .filter(|(task, _)| task.state != "closed")
        .count();
    let mut section = Section::new(
        "🟢 Running now",
        &header,
        &rows,
        "Nothing runs.",
        String::new(),
    );
    section.count = live;
    section
}

/// The date that places an item in "Next": a start still ahead, else the due day, else the start that passed.
fn when<'a>(view: &View<'_>, item: &'a ItemLine) -> Option<&'a BacklogDate> {
    item.not_before
        .as_ref()
        .filter(|from| dates::day_number(from) > view.today)
        .or(item.due.as_ref())
        .or(item.not_before.as_ref())
}

/// How far the date of "Next" is: a start that passed with no due day is not overdue, the item is just ready.
fn far(view: &View<'_>, item: &ItemLine, date: &BacklogDate) -> String {
    if item.due.is_none() && dates::day_number(date) < view.today {
        "ready".to_owned()
    } else {
        dates::distance(date, view.today)
    }
}

pub(super) fn next(view: &View<'_>) -> Section {
    let mut items: Vec<&ItemLine> = view.placed(Place::Next).collect();
    items.sort_by_key(|item| {
        let date = when(view, item).map(dates::day_number);
        (date.is_none(), date, !item.waits.is_empty(), item.id)
    });
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            let date = when(view, item);
            let after = if item.waits.is_empty() {
                String::new()
            } else {
                format!("after {}", numbers(&item.waits))
            };
            let shown = date.map_or_else(
                || {
                    if after.is_empty() {
                        "no date".to_owned()
                    } else {
                        after.clone()
                    }
                },
                |date| format!("{} · {}", dates::short(date), far(view, item, date)),
            );
            let mut what = cell(&item.title);
            if let Some(due) = item.due.as_ref().filter(|due| Some(*due) != date) {
                let _ = write!(what, " (due {})", dates::short(due));
            }
            if date.is_some() && !after.is_empty() {
                let _ = write!(what, " ({after})");
            }
            vec![
                shown,
                format!("**#{}**", item.id),
                what,
                cell(&item.project),
            ]
        })
        .collect();
    let dated: Vec<(&ItemLine, &BacklogDate)> = items
        .iter()
        .filter_map(|item| when(view, item).map(|date| (*item, date)))
        .collect();
    let first = dated
        .iter()
        .find(|(_, date)| dates::day_number(date) >= view.today)
        .or_else(|| dated.first())
        .map_or_else(
            || "nothing dated".to_owned(),
            |(item, date)| format!("#{} {}", item.id, far(view, item, date)),
        );
    Section::new(
        "📅 Next",
        &["When", "Item", "What", "Project"],
        &rows,
        "Nothing is waiting to start.",
        first,
    )
}

/// Ten blocks, full only when every child is done.
fn bar(done: usize, total: usize) -> String {
    let filled = if total == 0 {
        0
    } else if done >= total {
        10
    } else {
        ((done * 10 + total / 2) / total).min(9)
    };
    format!(
        "{}{} {done}/{total}",
        "█".repeat(filled),
        "░".repeat(10 - filled)
    )
}

pub(super) fn epics(text: &mut String, view: &View<'_>) {
    let _ = writeln!(text, "## 📦 Epics\n");
    let epics: Vec<&ItemLine> = view.input.items.iter().filter(|item| item.epic).collect();
    if epics.is_empty() {
        let _ = writeln!(text, "No open epics.\n");
        return;
    }
    let rows: Vec<Vec<String>> = epics
        .iter()
        .map(|epic| {
            let (total, done) = view
                .input
                .epic_counts
                .get(&epic.id)
                .copied()
                .unwrap_or_default();
            let waits: Vec<String> = std::iter::once(*epic)
                .chain(
                    view.input
                        .items
                        .iter()
                        .filter(|item| item.parent == Some(epic.id)),
                )
                .filter(|item| !item.waits.is_empty())
                .map(|item| format!("#{} after {}", item.id, numbers(&item.waits)))
                .collect();
            let waits = if View::parked(epic) {
                "parked".to_owned()
            } else if waits.is_empty() {
                "nothing waits".to_owned()
            } else {
                waits.join(", ")
            };
            vec![
                format!("**#{}** {}", epic.id, cell(&epic.title)),
                bar(done, total),
                cell(&epic.project),
                waits,
            ]
        })
        .collect();
    table(
        text,
        &["Epic", "Done", "Project", "What waits for what"],
        &rows,
    );
    for epic in epics.into_iter().filter(|epic| !View::parked(epic)) {
        chart::write(text, view, epic);
    }
}

fn until(item: &ItemLine) -> String {
    let Some((reason, note)) = &item.blocked else {
        return String::new();
    };
    note.as_deref().map_or_else(
        || {
            match reason {
                BlockReason::Decision => "your decision",
                BlockReason::Event => "an outside event",
                BlockReason::Paused => "you resume it",
                BlockReason::DepPaused => "a paused dependency is resumed",
                BlockReason::Depends
                | BlockReason::TaskLost
                | BlockReason::Partial
                | BlockReason::DepCancelled => "unblocked",
            }
            .to_owned()
        },
        cell,
    )
}

pub(super) fn parked(view: &View<'_>) -> Section {
    let rows: Vec<Vec<String>> = view
        .input
        .items
        .iter()
        .filter(|item| {
            view.place(item) == Place::Parked
                || (item.epic && View::parked(item) && view.place(item) != Place::Folded)
        })
        .map(|item| {
            let folded: Vec<i64> = view
                .placed(Place::Folded)
                .filter(|child| child.parent == Some(item.id))
                .map(|child| child.id)
                .collect();
            let mut what = cell(&item.title);
            if !folded.is_empty() {
                let _ = write!(what, " (with {})", numbers(&folded));
            }
            vec![format!("**#{}**", item.id), what, until(item)]
        })
        .collect();
    Section::new(
        "⏸️ Parked",
        &["Item", "What", "Until"],
        &rows,
        "Nothing is parked.",
        String::new(),
    )
}

fn older_line(older: &[&FinishedLine]) -> String {
    let mut by_project: BTreeMap<&str, usize> = BTreeMap::new();
    for line in older {
        *by_project.entry(line.project.as_str()).or_default() += 1;
    }
    let mut counts: Vec<(&str, usize)> = by_project.into_iter().collect();
    counts.sort_by_key(|(project, count)| (std::cmp::Reverse(*count), *project));
    let counts: Vec<String> = counts
        .into_iter()
        .map(|(project, count)| format!("{} {count}", cell(project)))
        .collect();
    format!(
        "Before that, in the last {} days, by project: {}\n",
        super::RECENT_DAYS,
        counts.join(" · ")
    )
}

pub(super) fn closed(view: &View<'_>) -> Section {
    let (recent, older): (Vec<&FinishedLine>, Vec<&FinishedLine>) = view
        .input
        .finished
        .iter()
        .partition(|line| super::is_recent(&line.finished, &view.input.today));
    let rows: Vec<Vec<String>> = recent
        .iter()
        .map(|line| {
            let mark = if line.cancelled { "🚫 " } else { "" };
            let links: Vec<String> = line.prs.iter().map(|url| pr_link(url)).collect();
            vec![
                line.finished
                    .as_str()
                    .get(5..)
                    .unwrap_or_default()
                    .to_owned(),
                format!("#{}", line.id),
                format!("{mark}{}", cell(&line.title)),
                cell(&line.project),
                links.join(" "),
            ]
        })
        .collect();
    let mut section = Section::new(
        "✅ Closed since yesterday (🚫 = cancelled)",
        &["Day", "Item", "What", "Project", "PR"],
        &rows,
        "Nothing closed since yesterday.",
        String::new(),
    );
    if !older.is_empty() {
        section.text.push_str(&older_line(&older));
    }
    section
}
