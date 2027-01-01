//! `/api/kanban`: the facts of the board read from the store, the pure build in [`headwork_core::kanban`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::Result;
use headwork_core::Config;
use headwork_core::backlog::{BacklogItem, ItemStatus};
use headwork_core::digest::waiting_items;
use headwork_core::gate::GateClass;
use headwork_core::kanban::{
    CardReview, Finished, Kanban, Marks, Options, TaskCard, UnreadEntry, build, stage_name,
    task_stage,
};
use headwork_core::usage::UsageConfig;
use headwork_core::wip::Wip;
use headwork_store::{BacklogFilter, HistoryFilter, Store, TaskId, all_models};

use crate::home::Home;
use crate::ops::status::{StatusLine, lines_waiting};

/// The most cards on the Finished strip.
pub const RECENT_CARDS: usize = 12;

/// The board: every item (an epic as a lane, its children's tokens summed), the top-level tasks not closed,
/// the ids waiting on the user, and the items finished lately.
///
/// `waiting` holds the live gate waiters as `(task id, class)`; `prices` makes the estimate.
///
/// # Errors
///
/// Returns the store's failure.
pub fn kanban(
    store: &Store,
    prices: &UsageConfig,
    waiting: &[(i64, GateClass)],
    options: &Options,
) -> Result<Kanban> {
    let today = store.backlog_today()?;
    let items = store.backlog_items(&BacklogFilter::default())?;
    let open: Vec<_> = items
        .iter()
        .filter(|item| item.draft.status.kind().is_open())
        .cloned()
        .collect();
    let waiting_ids = waiting_items(&open, &today);
    let board = store.board(false)?;
    let tasks: Vec<TaskCard> = lines_waiting(store, &board, prices, waiting)?
        .into_iter()
        .map(card)
        .collect();
    let usage = store.usage_task_tokens()?;
    let spend: BTreeMap<i64, u64> = items
        .iter()
        .filter_map(|item| item.task.as_ref())
        .map(|task| (task.id, all_models(&usage.tree(TaskId(task.id))).total()))
        .collect();
    let mut marks = marks(store, &open)?;
    marks.analysis_queue.clone_from(&options.analysis_queue);
    let mut board = build(
        &items,
        &tasks,
        &waiting_ids,
        &spend,
        &today,
        &marks,
        options,
    );
    let limits = store.column_limits()?;
    let wip = if options.project.is_some() {
        wip(store)?
    } else {
        board.wip(limits)
    };
    board.set_limits(&wip);
    for result in store.unread_results()? {
        let item = store.backlog_item(result.item)?;
        board.unread.push(UnreadEntry::of(result, &item));
    }
    match store.backlog_history(&HistoryFilter {
        project: options.project.clone(),
        within_days: Some(options.recent_days),
        limit: RECENT_CARDS,
        ..HistoryFilter::default()
    }) {
        Ok(finished) => {
            board.recent_total = finished.total;
            board.recent = finished
                .items
                .into_iter()
                .map(|row| Finished {
                    item: row.item,
                    finished: row.finished,
                })
                .collect();
        }
        Err(error) => board.recent_error = Some(error.to_string()),
    }
    Ok(board)
}

/// The six columns as `headwork board` and the `board` tool build them, with the analysis queue.
///
/// # Errors
///
/// Returns the store's failure.
pub fn for_board(store: &Store, config: &Config, home: &Home) -> Result<Kanban> {
    let waiting = super::gate::waiting_tasks(home, &config.gates);
    kanban(
        store,
        &config.usage,
        &waiting,
        &Options {
            analysis_queue: super::analysis_runner::queue(store, config)?,
            ..Options::default()
        },
    )
}

/// The columns as text: each name with its count, then its items (id, text, task) and the tasks no item links.
#[must_use]
pub fn items(kanban: &Kanban) -> String {
    let mut text = String::new();
    for column in &kanban.columns {
        let _ = writeln!(text, "{} ({})", stage_name(column.key), column.count);
        for card in &column.cards {
            let _ = write!(
                text,
                "  #{} {}",
                card.item.id,
                headwork_core::digest::shorten(&card.item.draft.text, 80)
            );
            if let Some(task) = &card.task {
                let _ = write!(
                    text,
                    " · task #{} {} {}",
                    task.id,
                    task.name,
                    task.state.as_str()
                );
            }
            if let Some(label) = &card.stage_label {
                let _ = write!(text, " · {label}");
            }
            text.push('\n');
        }
        if column.count > column.cards.len() {
            let _ = writeln!(text, "  … {} more", column.count - column.cards.len());
        }
    }
    if !kanban.unlinked.is_empty() {
        text.push_str("Tasks no item links\n");
        for task in &kanban.unlinked {
            let _ = writeln!(
                text,
                "  task #{} {} {} [{}]",
                task.id,
                task.name,
                task.state.as_str(),
                stage_name(task_stage(task))
            );
        }
    }
    text
}

/// The cards each column holds beside the limits set on them, for the whole board (every project).
///
/// The runners read it before a pull: the same `build` and `stage_of` as `headwork board`, without the spend. The ids that
/// wait on the user are passed, since a standing session's card counts against Needs you by them.
///
/// # Errors
///
/// Returns the store's failure.
pub fn wip(store: &Store) -> Result<Wip> {
    let today = store.backlog_today()?;
    let items = store.backlog_items(&BacklogFilter::default())?;
    let open: Vec<_> = items
        .iter()
        .filter(|item| item.draft.status.kind().is_open())
        .cloned()
        .collect();
    let board = store.board(false)?;
    let tasks: Vec<TaskCard> = lines_waiting(store, &board, &UsageConfig::default(), &[])?
        .into_iter()
        .map(card)
        .collect();
    let marks = marks(store, &open)?;
    let built = build(
        &items,
        &tasks,
        &waiting_items(&open, &today),
        &BTreeMap::new(),
        &today,
        &marks,
        &Options::default(),
    );
    Ok(built.wip(store.column_limits()?))
}

/// The items under analysis (in progress, linked to their analyzer), the blocked ones whose newest block is an analysis, and
/// the tasks items blocked `task_lost` lost.
pub(crate) fn marks(store: &Store, open: &[BacklogItem]) -> Result<Marks> {
    let mut marks = Marks::default();
    for item in open {
        match item.draft.status.kind() {
            ItemStatus::InProgress => {
                if let Some(task) = &item.task
                    && store.is_analyzer(item.id, TaskId(task.id))?
                {
                    marks.analyzing.insert(item.id);
                }
            }
            ItemStatus::Blocked if item.draft.status.is_paused() => {
                if let Some(since) = store.paused_since(item.id)? {
                    marks.paused_since.insert(item.id, since);
                }
            }
            ItemStatus::Blocked => {
                if store.analysis_blocked(item.id)? {
                    marks.analysis_ready.insert(item.id);
                }
            }
            ItemStatus::Backlog => {
                if store.analysis_logged(item.id)? {
                    marks.analyzed.insert(item.id);
                }
            }
            ItemStatus::Done | ItemStatus::Cancelled => {}
        }
    }
    marks.lost_tasks = store
        .items_lost_since(0)?
        .into_iter()
        .filter_map(|lost| lost.old_task.map(|task| task.0))
        .collect();
    Ok(marks)
}

fn card(line: StatusLine) -> TaskCard {
    TaskCard {
        id: line.task_id,
        name: line.task,
        project: line.project,
        state: line.state,
        status: line.status,
        model: line.model,
        effort: line.effort,
        review_plan: line.review_plan,
        review: line.review.map(|review| CardReview {
            level: review.level,
            round: review.round,
            state: review.state,
            findings: review.findings_awaiting_lead,
        }),
        prs: line.prs,
        pr_badges: line.pr_badges,
        parts: line.parts,
        asking_parts: line.asking_parts,
        tokens: line.tokens,
        estimate: line.estimate,
        findings: u32::try_from(line.findings.len()).unwrap_or(u32::MAX),
        waiting_for: line.waiting_for.map(|class| class.to_string()),
        silent: line.close == headwork_core::CloseMode::Silent,
        dead_dependency: line.dead_dependency,
        updated_at: line.updated_at,
        waits: line.waits,
        keep: line.keep,
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use headwork_core::gate::GateClass;
    use headwork_core::{CloseMode, TaskState, TaskStatus};

    use super::*;
    use crate::ops::status::StatusReview;

    #[test]
    fn a_status_line_maps_field_by_field_onto_its_card() {
        let line = StatusLine {
            task: "demo-plan".to_owned(),
            task_id: 7,
            project: "demo".to_owned(),
            model: "opus".to_owned(),
            effort: "high".to_owned(),
            parts: 3,
            state: TaskState::InReview,
            updated_at: "2026-11-28 10:00:00".to_owned(),
            status: TaskStatus::InReview,
            prs: vec!["https://github.com/o/r/pull/9".to_owned()],
            pr_badges: Vec::new(),
            asking_parts: vec!["demo-plan-a".to_owned(), "demo-plan-b".to_owned()],
            dead_dependency: Some("demo-gone closed".to_owned()),
            line: String::new(),
            tokens: 1234,
            estimate: Some("$1.50".to_owned()),
            findings: vec!["stuck (open 1h)".to_owned(), "idle (open 2h)".to_owned()],
            review: Some(StatusReview {
                level: 2,
                flow: "code".to_owned(),
                round: 3,
                state: "running".to_owned(),
                focus: String::new(),
                findings_awaiting_lead: 5,
            }),
            review_tokens: 0,
            close: CloseMode::Silent,
            review_plan: Some(3),
            waiting_for: Some(GateClass::Gpu),
            waits: true,
            keep: true,
            age_s: 60,
            loop_row: None,
        };
        let card = card(line);
        assert!(card.waits, "waits");
        assert!(card.keep, "keep");
        assert_eq!(
            (card.id, card.name.as_str(), card.project.as_str()),
            (7, "demo-plan", "demo")
        );
        assert_eq!(
            (card.model.as_str(), card.effort.as_str()),
            ("opus", "high")
        );
        assert_eq!(
            (card.state, card.status),
            (TaskState::InReview, TaskStatus::InReview)
        );
        assert_eq!(
            card.prs,
            vec!["https://github.com/o/r/pull/9".to_owned()],
            "prs"
        );
        assert_eq!(
            (card.parts, card.asking_parts.len()),
            (3, 2),
            "parts and asking parts"
        );
        assert_eq!(
            card.dead_dependency.as_deref(),
            Some("demo-gone closed"),
            "dead dependency"
        );
        assert_eq!(
            (card.tokens, card.estimate.as_deref()),
            (1234, Some("$1.50")),
            "tokens"
        );
        assert_eq!(card.findings, 2, "findings are counted");
        let review = card.review.unwrap();
        assert_eq!(
            (
                review.level,
                review.round,
                review.state.as_str(),
                review.findings
            ),
            (2, 3, "running", 5),
            "review"
        );
        assert_eq!(card.review_plan, Some(3), "review plan");
        assert_eq!(card.waiting_for.as_deref(), Some("gpu"), "gate class");
        assert!(card.silent, "silent close");
        assert_eq!(card.updated_at, "2026-11-28 10:00:00", "updated_at");
    }

    #[test]
    fn the_items_text_lists_the_seven_stages_in_order() {
        let kanban = build(
            &[],
            &[],
            &[],
            &BTreeMap::new(),
            &headwork_core::backlog::BacklogDate::parse("2026-11-28").unwrap(),
            &Marks::default(),
            &Options::default(),
        );
        let text = items(&kanban);
        let names: Vec<&str> = text
            .lines()
            .map(|line| line.split(" (").next().unwrap_or(line))
            .collect();
        assert_eq!(
            names,
            [
                "Analyze",
                "To Do",
                "In progress",
                "Needs you",
                "On hold",
                "Paused",
                "Standing"
            ],
            "{text}"
        );
    }
}
