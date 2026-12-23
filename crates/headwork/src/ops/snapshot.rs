//! The snapshot of the board and the backlog, gathered in one read transaction (`docs/internals.md`, "The snapshot").
//!
//! `headwork snapshot` and `GET /api/snapshot.md` render what [`collect`] reads with [`headwork_core::snapshot::render`].
//!
//! Nothing here writes to the store, adds an event or runs as a tick stage; only [`write()`] writes a file, and only the
//! one the user asked for or the stamped file in `<home>/snapshots`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use headwork_core::backlog::{BacklogItem, ItemStatus, goal_line};
use headwork_core::names::is_unsafe_char;
use headwork_core::snapshot::{
    AskLine, ItemLine, PlanLine, RECENT_DAYS, SnapshotInput, TaskLine, WaitingPr, render,
};
use headwork_core::{Config, TaskShape};
use headwork_store::{
    AskRow, BacklogFilter, Board, HISTORY_LIMIT_MAX, HistoryFilter, Store, local_time_now,
};

use crate::home::Home;

/// The folder under the home that holds the snapshots written without `--out`.
pub const SNAPSHOT_DIR: &str = "snapshots";

/// The most characters of one agent-written text a snapshot line keeps.
const TEXT_LIMIT: usize = 300;

/// The facts of a snapshot, read in one transaction; `all` adds the closed tasks to the board.
///
/// # Errors
///
/// Returns the store's failure.
pub fn collect(store: &Store, home: &Home, config: &Config, all: bool) -> Result<SnapshotInput> {
    store.read_consistent(|store| gather(store, home, config, all))
}

/// The snapshot as Markdown, as of now.
///
/// # Errors
///
/// Returns the store's failure.
pub fn markdown(store: &Store, home: &Home, config: &Config, all: bool) -> Result<String> {
    Ok(render(&collect(store, home, config, all)?))
}

/// The time part of a snapshot's file name and download name: `YYYY-MM-DD-HHMMSS`, local time.
#[must_use]
pub fn stamp() -> String {
    local_time_now().map_or_else(
        || "snapshot".to_owned(),
        |now| now.replace(' ', "-").replace(':', ""),
    )
}

/// Where a snapshot goes: `out` when it is a file path, the stamped name inside `out` when it is a folder (or ends in a
/// separator), and `<home>/snapshots/<stamp>.md` without `out`.
#[must_use]
pub fn target(home: &Home, out: Option<&Path>) -> PathBuf {
    let stamped = format!("{}.md", stamp());
    match out {
        None => home.root().join(SNAPSHOT_DIR).join(stamped),
        Some(path) => {
            let text = path.to_string_lossy();
            if path.is_dir() || text.ends_with('/') || text.ends_with('\\') {
                path.join(stamped)
            } else {
                path.to_path_buf()
            }
        }
    }
}

/// Writes `text` to `path`, creating its folder; returns the bytes written.
///
/// # Errors
///
/// Returns the file system's failure.
pub fn write(path: &Path, text: &str) -> Result<usize> {
    if let Some(folder) = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        std::fs::create_dir_all(folder).with_context(|| format!("create {}", folder.display()))?;
    }
    std::fs::write(path, text).with_context(|| format!("write {}", path.display()))?;
    Ok(text.len())
}

fn gather(store: &Store, home: &Home, config: &Config, all: bool) -> Result<SnapshotInput> {
    let board = store.board(all)?;
    let items = store.backlog_items(&BacklogFilter::default())?;
    let ages = store.task_ages()?;
    let digest = super::digest::digest(store, config)?;
    let item_of_task: BTreeMap<i64, i64> = items
        .iter()
        .filter_map(|item| item.task.as_ref().map(|task| (task.id, item.id)))
        .collect();
    let epic_counts = epic_counts(&items);
    let mut open = Vec::new();
    for item in items.iter().filter(|item| item.draft.status.is_open()) {
        let plan = store.backlog_plan(item.id)?;
        open.push(item_line(item, Some(plan_line(&plan))));
    }
    let history = store.backlog_history(&HistoryFilter {
        within_days: Some(RECENT_DAYS),
        limit: HISTORY_LIMIT_MAX,
        ..HistoryFilter::default()
    })?;
    let recent = history
        .items
        .iter()
        .map(|row| {
            let mut line = item_line(&row.item, None);
            line.finished = Some(row.finished.clone());
            line
        })
        .collect();
    Ok(SnapshotInput {
        generated_at: local_time_now().unwrap_or_default(),
        version: crate::version::number().to_owned(),
        machine: board.machine.to_string(),
        dispatch: board.dispatch.line(),
        live_workers: board.live_workers,
        waiting_workers: board.waiting_workers,
        gates: super::gate::board_line(home, &config.gates)
            .map(|line| line.trim().trim_start_matches("Gates: ").to_owned()),
        open_findings: board.findings.len(),
        digest: digest.render(),
        asks: asks(&board),
        waiting_prs: store
            .digest_prs()?
            .into_iter()
            .map(|fact| WaitingPr {
                task: fact.task,
                urls: fact.urls,
            })
            .collect(),
        all,
        tasks: tasks(home, config, &board, &ages, &item_of_task),
        items: open,
        epic_counts,
        recent,
    })
}

fn clean(text: &str) -> String {
    let single: String = text
        .chars()
        .filter(|character| !is_unsafe_char(*character) || *character == '\n')
        .map(|character| if character == '\n' { ' ' } else { character })
        .take(TEXT_LIMIT)
        .collect();
    single.replace('<', "&lt;").trim().to_owned()
}

fn asks(board: &Board) -> Vec<AskLine> {
    let own = board.tasks.iter().flat_map(|entry| {
        entry
            .asks
            .iter()
            .map(|ask| (Some(entry.task.name.to_string()), ask))
    });
    let other = board.other_asks.iter().map(|ask| (None, ask));
    own.chain(other)
        .map(|(task, ask): (Option<String>, &AskRow)| AskLine {
            id: ask.id.0,
            task,
            question: clean(&ask.question),
            options: ask.options.iter().map(|option| clean(option)).collect(),
        })
        .collect()
}

fn tasks(
    home: &Home,
    config: &Config,
    board: &Board,
    ages: &BTreeMap<i64, u64>,
    item_of_task: &BTreeMap<i64, i64>,
) -> Vec<TaskLine> {
    board
        .tasks
        .iter()
        .map(|entry| {
            let task = &entry.task;
            let lead = match task.shape {
                TaskShape::Part { parent } => board
                    .tasks
                    .iter()
                    .find(|other| other.task.id == parent)
                    .map(|other| other.task.name.to_string()),
                TaskShape::Lead | TaskShape::Plain => None,
            };
            let mut prs = Vec::new();
            if let Some(pr) = &entry.pr {
                prs.push(pr.checks.map_or_else(
                    || pr.url.clone(),
                    |checks| format!("{} (checks {checks})", pr.url),
                ));
            }
            TaskLine {
                name: task.name.to_string(),
                project: task.project().to_string(),
                lead,
                item: item_of_task.get(&task.id.0).copied(),
                kind: task.kind.clone(),
                state: task.state.to_string(),
                model: task.model.to_string(),
                effort: super::effort::of_task(home, config, task).to_string(),
                session: entry.session.as_ref().map(|session| {
                    session.host_pane.as_ref().map_or_else(
                        || session.state.to_string(),
                        |pane| format!("pane {pane}, {}", session.state),
                    )
                }),
                prs,
                review: entry.review.as_ref().map(ToString::to_string),
                age_s: ages.get(&task.id.0).copied().unwrap_or(0),
            }
        })
        .collect()
}

fn epic_counts(items: &[BacklogItem]) -> BTreeMap<i64, (usize, usize)> {
    let mut counts: BTreeMap<i64, (usize, usize)> = BTreeMap::new();
    for item in items {
        if let Some(parent) = item.parent {
            let entry = counts.entry(parent).or_default();
            entry.0 += 1;
            if item.draft.status.kind() == ItemStatus::Done {
                entry.1 += 1;
            }
        }
    }
    counts
}

fn plan_line(plan: &headwork_store::ItemPlan) -> PlanLine {
    PlanLine {
        kind: plan.task_kind.clone(),
        model: plan.model.clone(),
        review: plan.review.map(|level| level.to_string()),
        merge: plan.merge.map(|mode| mode.to_string()),
        close: plan.close.map(|mode| mode.to_string()),
        effort: plan.effort.map(|effort| effort.to_string()),
        migration: plan.migration,
        scene: plan.scene.as_deref().map(clean),
        keep: plan.keep.unwrap_or(false),
        goal: plan
            .brief
            .as_deref()
            .and_then(goal_line)
            .map(|goal| clean(&goal)),
    }
}

fn item_line(item: &BacklogItem, plan: Option<PlanLine>) -> ItemLine {
    let draft = &item.draft;
    ItemLine {
        id: item.id,
        epic: item.kind == headwork_core::backlog::ItemKind::Epic,
        parent: item.parent,
        title: clean(&item.title),
        project: draft.project.clone(),
        section: draft.section.as_deref().map(clean),
        status: draft.status.kind().as_str().to_owned(),
        owner: draft.owner.to_string(),
        not_before: draft.not_before.as_ref().map(ToString::to_string),
        due: draft.due.as_ref().map(ToString::to_string),
        deps: item.deps.clone(),
        blocked: draft.status.block().map(|block| {
            block.note.as_ref().map_or_else(
                || block.reason.to_string(),
                |note| format!("{}: {}", block.reason, clean(note)),
            )
        }),
        go: item.go_at.is_some(),
        task: item
            .task
            .as_ref()
            .map(|task| format!("{}, {}", task.name, task.state)),
        finished: draft.done_on.as_ref().map(ToString::to_string),
        finished_note: draft.done_note.as_deref().map(clean),
        plan: plan.filter(|plan| *plan != PlanLine::default()),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use headwork_core::Actor;
    use headwork_core::backlog::{BacklogDraft, BacklogOwner, BacklogStatus};

    use super::*;

    fn draft(text: &str) -> BacklogDraft {
        BacklogDraft {
            project: "demo".to_owned(),
            section: None,
            text: text.to_owned(),
            notes: Vec::new(),
            status: BacklogStatus::Backlog,
            owner: BacklogOwner::Agent,
            added: None,
            not_before: None,
            due: None,
            done_on: None,
            done_note: None,
        }
    }

    #[test]
    fn collecting_leaves_the_store_and_the_event_count_unchanged() {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().to_path_buf())).unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let config =
            Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap();
        let mut store = Store::open(&home.store_path()).unwrap();
        store
            .add_backlog_item(&draft("first"), Actor::User)
            .unwrap();
        let before = store.event_range().unwrap().last_id;
        let input = collect(&store, &home, &config, true).unwrap();
        let text = render(&input);
        assert!(text.contains("first"), "{text}");
        assert_eq!(store.event_range().unwrap().last_id, before);
        assert_eq!(
            store
                .backlog_items(&BacklogFilter::default())
                .unwrap()
                .len(),
            1
        );
        drop(store);
        let after = Store::open_read_only(&home.store_path()).unwrap();
        assert_eq!(after.event_range().unwrap().last_id, before);
    }

    #[test]
    fn a_folder_target_gets_the_stamped_name_and_a_file_target_is_kept() {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().to_path_buf())).unwrap();
        let folder = target(&home, Some(dir.path()));
        assert_eq!(folder.parent().unwrap(), dir.path());
        assert!(folder.extension().is_some_and(|ext| ext == "md"));
        let file = dir.path().join("mine.md");
        assert_eq!(target(&home, Some(&file)), file);
        let default = target(&home, None);
        assert_eq!(default.parent().unwrap(), dir.path().join(SNAPSHOT_DIR));
    }

    #[test]
    fn agent_text_cannot_open_a_tag_or_run_over_a_line() {
        assert_eq!(clean("a <b>\nc"), "a &lt;b> c");
    }
}
