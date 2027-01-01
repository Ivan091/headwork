//! The snapshot of the board and the backlog, gathered in one read transaction (`docs/internals.md`, "The snapshot").
//!
//! `headwork snapshot` and `GET /api/snapshot.md` render what [`collect`] reads with [`headwork_core::snapshot::render`].
//!
//! Nothing here writes to the store, adds an event or runs as a tick stage; only [`write()`] writes a file, and only the
//! one the user asked for or the stamped file in `<home>/snapshots`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use headwork_core::backlog::{BacklogDate, BacklogItem, ItemKind, ItemStatus};
use headwork_core::digest::{CommentFact, FindingFact, LostFact, NoteFact};
use headwork_core::names::is_unsafe_char;
use headwork_core::snapshot::{
    AskLine, FinishedLine, ItemLine, PrLink, RECENT_DAYS, SnapshotInput, TaskLine, is_recent,
    render,
};
use headwork_core::{Config, TaskShape};
use headwork_store::{
    AskRow, BacklogFilter, Board, HISTORY_LIMIT_MAX, HistoryCursor, HistoryFilter, Store,
    local_time_now,
};

use super::digest::{DELAY_MINUTES, LOST_HOURS};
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
    let today = store.backlog_today()?;
    Ok(SnapshotInput {
        generated_at: local_time_now().unwrap_or_default(),
        version: crate::version::number().to_owned(),
        machine: board.machine.to_string(),
        dispatch: board.dispatch.line().map(|line| clean(&line)),
        gates: super::gate::board_line(home, &config.gates)
            .map(|line| line.trim().trim_start_matches("Gates: ").to_owned()),
        asks: asks(&board),
        waiting_prs: store.digest_prs()?,
        lost: store
            .digest_lost(LOST_HOURS)?
            .into_iter()
            .map(|lost| LostFact {
                question: clean(&lost.question),
                ..lost
            })
            .collect(),
        comments: store
            .digest_pr_comments(DELAY_MINUTES)?
            .into_iter()
            .map(|fact| CommentFact {
                reason: fact.reason.as_deref().map(clean),
                ..fact
            })
            .collect(),
        notes: store
            .digest_notes()?
            .into_iter()
            .map(|note| NoteFact {
                address: clean(&note.address),
                title: clean(&note.title),
            })
            .collect(),
        findings: store
            .digest_findings()?
            .into_iter()
            .map(|fact| FindingFact {
                kind: clean(&fact.kind),
                why: fact.why.as_deref().map(clean),
                reason: fact.reason.as_deref().map(clean),
                ..fact
            })
            .collect(),
        unread: store.digest_unread()?.len(),
        tasks: tasks(&board, &items),
        items: open_items(&items),
        epic_counts: epic_counts(&items),
        finished: finished(store, &today)?,
        today,
    })
}

/// One line of agent-written text, `<` escaped, cut at a word with an ellipsis past [`TEXT_LIMIT`].
fn clean(text: &str) -> String {
    let single: String = text
        .chars()
        .filter(|character| !is_unsafe_char(*character) || *character == '\n')
        .map(|character| if character == '\n' { ' ' } else { character })
        .collect();
    let single = single.trim();
    let mut kept: String = single.chars().take(TEXT_LIMIT).collect();
    if kept.len() < single.len() {
        if let Some((words, _)) = kept.rsplit_once(' ') {
            kept.truncate(words.trim_end().len());
        }
        kept.push('…');
    }
    kept.replace('<', "&lt;")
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

fn tasks(board: &Board, items: &[BacklogItem]) -> Vec<TaskLine> {
    let item_of_task: BTreeMap<i64, &BacklogItem> = items
        .iter()
        .filter_map(|item| item.task.as_ref().map(|task| (task.id, item)))
        .collect();
    let titles: BTreeMap<i64, &str> = items
        .iter()
        .map(|item| (item.id, item.title.as_str()))
        .collect();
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
            let item = item_of_task.get(&task.id.0);
            TaskLine {
                name: task.name.to_string(),
                project: task.project().to_string(),
                lead,
                item: item.map(|item| item.id),
                title: item.map(|item| clean(&item.title)),
                epic: item
                    .and_then(|item| item.parent)
                    .and_then(|epic| titles.get(&epic).map(|title| (epic, clean(title)))),
                state: task.state.to_string(),
                pr: entry.pr.as_ref().map(|pr| PrLink {
                    url: pr.url.clone(),
                    checks: pr.checks.map(|checks| checks.to_string()),
                }),
            }
        })
        .collect()
}

fn open_items(items: &[BacklogItem]) -> Vec<ItemLine> {
    let open: BTreeSet<i64> = items
        .iter()
        .filter(|item| item.draft.status.is_open())
        .map(|item| item.id)
        .collect();
    items
        .iter()
        .filter(|item| item.draft.status.is_open())
        .map(|item| {
            let draft = &item.draft;
            ItemLine {
                id: item.id,
                epic: item.kind == ItemKind::Epic,
                parent: item.parent,
                title: clean(&item.title),
                project: draft.project.clone(),
                owner: draft.owner,
                not_before: draft.not_before.clone(),
                due: draft.due.clone(),
                waits: item
                    .deps
                    .iter()
                    .copied()
                    .filter(|dep| open.contains(dep) || item.uninstalled_deps.contains(dep))
                    .collect(),
                blocked: draft
                    .status
                    .block()
                    .map(|block| (block.reason, block.note.as_deref().map(clean))),
            }
        })
        .collect()
}

/// Every item finished in the last [`RECENT_DAYS`] days, read page by page, with the pull requests of today's and
/// yesterday's.
fn finished(store: &Store, today: &BacklogDate) -> Result<Vec<FinishedLine>> {
    let mut lines = Vec::new();
    let mut after = None;
    loop {
        let page = store.backlog_history(&HistoryFilter {
            within_days: Some(RECENT_DAYS),
            flat: true,
            after,
            limit: HISTORY_LIMIT_MAX,
            ..HistoryFilter::default()
        })?;
        for row in page.items {
            let day = BacklogDate::parse(&row.finished)?;
            let prs = if is_recent(&day, today) {
                store.item_pr_urls(row.item.id)?
            } else {
                Vec::new()
            };
            lines.push(FinishedLine {
                id: row.item.id,
                title: clean(&row.item.title),
                project: row.item.draft.project.clone(),
                finished: day,
                cancelled: row.item.draft.status.kind() == ItemStatus::Cancelled,
                prs,
            });
        }
        after = page.next.as_deref().and_then(HistoryCursor::parse);
        if after.is_none() {
            return Ok(lines);
        }
    }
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use headwork_core::Actor;
    use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, Target};
    use headwork_store::BacklogMove;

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
        let before = store.last_event_id().unwrap();
        let input = collect(&store, &home, &config, true).unwrap();
        let text = render(&input);
        assert!(text.contains("first"), "{text}");
        assert_eq!(store.last_event_id().unwrap(), before);
        assert_eq!(
            store
                .backlog_items(&BacklogFilter::default())
                .unwrap()
                .len(),
            1
        );
        drop(store);
        let after = Store::open_read_only(&home.store_path()).unwrap();
        assert_eq!(after.last_event_id().unwrap(), before);
    }

    #[test]
    fn every_finished_item_is_collected_past_the_history_page() {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().to_path_buf())).unwrap();
        let mut store = Store::open(&home.store_path()).unwrap();
        let today = store.backlog_today().unwrap();
        for at in 0..HISTORY_LIMIT_MAX + 5 {
            let id = store
                .add_backlog_item(&draft(&format!("done {at}")), Actor::User)
                .unwrap()
                .id;
            let done = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
            store.move_backlog_item(id, &done).unwrap();
        }
        assert_eq!(
            finished(&store, &today).unwrap().len(),
            HISTORY_LIMIT_MAX + 5
        );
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

    #[test]
    fn long_text_is_cut_at_a_word_with_an_ellipsis() {
        let cut = clean(&"word ".repeat(100));
        assert!(cut.ends_with("word…"), "{cut}");
        assert!(cut.chars().count() <= TEXT_LIMIT + 1, "{cut}");
    }
}
