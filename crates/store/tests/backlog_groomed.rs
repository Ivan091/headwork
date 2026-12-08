//! The groomed mark: the column the migration adds, the edit that sets it, and the moves that take it off.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogStatus, BlockReason, MoveVia, Target, parse,
};
use headwork_core::lifecycle::{CleanupFacts, WorktreeEnd};
use headwork_core::{Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest, Trigger};
use headwork_store::{
    BacklogEdit, BacklogMove, EVENT_BACKLOG_MOVED, EventFilter, ItemShape, MIGRATIONS, NewTask,
    Store, Task, TaskId,
};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = parse(&format!("## me-sim\n\n- [ ] {text}\n"))
        .items
        .remove(0);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn add(store: &mut Store, text: &str) -> i64 {
    store
        .add_backlog_item_shaped(
            &draft(text),
            Actor::Orchestrator,
            BacklogActor::Orchestrator,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id
}

fn groom(store: &mut Store, id: i64, groomed: bool) -> BacklogItem {
    store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                groomed: Some(groomed),
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap()
}

fn by_user(store: &mut Store, id: i64, target: Target) -> BacklogItem {
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(target, BacklogActor::User, Actor::User, true),
        )
        .unwrap()
}

fn task(store: &mut Store, config: &Config, slug: &str, kind: &str) -> Task {
    store
        .create_task(
            config,
            &NewTask {
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new(slug).unwrap(),
                    kind: kind.to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Silent,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: format!("briefs/me-sim-{slug}.md"),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::Orchestrator,
        )
        .unwrap()
}

fn groomed(store: &Store, id: i64) -> bool {
    store.backlog_item(id).unwrap().groomed
}

fn last_move(store: &Store) -> serde_json::Value {
    store
        .events(EventFilter {
            task: None,
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .rfind(|event| event.kind == EVENT_BACKLOG_MOVED)
        .map(|event| event.data)
        .unwrap()
}

fn block(store: &mut Store, id: i64, reason: BlockReason) {
    by_user(
        store,
        id,
        Target::Blocked {
            reason,
            note: Some("why".to_owned()),
        },
    );
}

#[test]
fn the_migration_adds_the_column_with_default_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    for sql in &MIGRATIONS[..48] {
        conn.execute_batch(sql).unwrap();
    }
    conn.execute(
        "INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at)
         VALUES (1, 'me-sim', 'old row', 'backlog', 'user', 1, datetime('now'), datetime('now'))",
        [],
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 48).unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();

    assert!(!groomed(&store, 1), "an old row is not groomed");
    let conn = rusqlite::Connection::open(&path).unwrap();
    let (kind, not_null, default): (String, bool, String) = conn
        .query_row(
            "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('backlog_items') WHERE name = 'groomed'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (kind.as_str(), not_null, default.as_str()),
        ("INTEGER", true, "0"),
        "the column"
    );
}

#[test]
fn a_new_item_is_not_groomed_and_the_edit_sets_and_clears_the_mark() {
    let (mut store, _) = store();
    let id = add(&mut store, "plain item");
    assert!(!groomed(&store, id), "new items start ungroomed");

    let marked = groom(&mut store, id, true);
    assert!(marked.groomed, "the edit returns the mark");
    assert!(groomed(&store, id), "backlog_item reads it back");

    let cleared = groom(&mut store, id, false);
    assert!(!cleared.groomed, "the edit takes it off");
    assert!(!groomed(&store, id), "and it reads back off");
}

#[test]
fn an_edit_that_leaves_the_mark_out_keeps_it() {
    let (mut store, _) = store();
    let id = add(&mut store, "plain item");
    groom(&mut store, id, true);
    store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                night_ok: Some(true),
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    assert!(groomed(&store, id), "the night edit keeps the mark");
}

#[test]
fn an_unblock_takes_the_mark_off_and_says_so_in_the_event() {
    let (mut store, _) = store();
    let id = add(&mut store, "waits");
    block(&mut store, id, BlockReason::Event);
    groom(&mut store, id, true);

    by_user(&mut store, id, Target::Unblock);

    assert!(!groomed(&store, id), "unblocked");
    assert_eq!(last_move(&store)["groomed_cleared"], true, "event");
}

#[test]
fn a_later_takes_the_mark_off_and_says_so_in_the_event() {
    let (mut store, config) = store();
    let id = add(&mut store, "decide");
    let analyzer = task(&mut store, &config, "groomed-later", "explore");
    store
        .set_task_epic(analyzer.id, id, Actor::Orchestrator)
        .unwrap();
    store
        .move_backlog_item(
            id,
            &BacklogMove {
                link: Some(analyzer.id),
                ..BacklogMove::new(
                    Target::InProgress,
                    BacklogActor::Orchestrator,
                    Actor::Orchestrator,
                    true,
                )
                .with_via(MoveVia::Analyze)
            },
        )
        .unwrap();
    store
        .transition(analyzer.id, &Trigger::ForceClose, Actor::Orchestrator)
        .unwrap();
    store
        .transition(
            analyzer.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    groom(&mut store, id, true);

    by_user(&mut store, id, Target::Backlog);

    assert!(!groomed(&store, id), "put off");
    assert_eq!(last_move(&store)["groomed_cleared"], true, "event");
}

#[test]
fn a_finish_takes_the_mark_off_and_a_reopen_finds_it_off() {
    let (mut store, _) = store();
    let id = add(&mut store, "finish me");
    groom(&mut store, id, true);

    by_user(&mut store, id, Target::Done);

    assert!(!groomed(&store, id), "finished");
    assert_eq!(last_move(&store)["groomed_cleared"], true, "finish event");

    by_user(&mut store, id, Target::Backlog);
    assert!(!groomed(&store, id), "reopened");
    assert!(
        last_move(&store).get("groomed_cleared").is_none(),
        "nothing left to clear on the reopen"
    );
}

#[test]
fn a_reopen_clears_a_mark_set_on_the_done_item() {
    let (mut store, _) = store();
    let id = add(&mut store, "finish me");
    by_user(&mut store, id, Target::Done);
    groom(&mut store, id, true);

    by_user(&mut store, id, Target::Backlog);

    assert!(!groomed(&store, id), "reopened");
    assert_eq!(last_move(&store)["groomed_cleared"], true, "event");
}

#[test]
fn a_cancel_takes_the_mark_off_and_says_so_in_the_event() {
    let (mut store, _) = store();
    let id = add(&mut store, "drop me");
    groom(&mut store, id, true);

    by_user(&mut store, id, Target::Cancelled);

    assert!(!groomed(&store, id), "cancelled");
    assert_eq!(last_move(&store)["groomed_cleared"], true, "event");
}

#[test]
fn a_move_that_leaves_the_mark_off_logs_no_clearing() {
    let (mut store, _) = store();
    let id = add(&mut store, "never groomed");

    by_user(&mut store, id, Target::Cancelled);

    assert!(
        last_move(&store).get("groomed_cleared").is_none(),
        "no mark, no clearing"
    );
}

#[test]
fn starting_an_item_keeps_the_mark() {
    let (mut store, config) = store();
    let id = add(&mut store, "start me");
    groom(&mut store, id, true);
    let link: TaskId = task(&mut store, &config, "groomed-start", "scene").id;

    store
        .move_backlog_item(
            id,
            &BacklogMove {
                link: Some(link),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();

    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress,
        "started"
    );
    assert!(groomed(&store, id), "start keeps the mark");
    assert!(
        last_move(&store).get("groomed_cleared").is_none(),
        "and logs no clearing"
    );
}
