//! Pausing items: the block reasons `paused` and `dep_paused`, the epic's pause of its children, and the migration that
//! widened the block reasons while other rows referenced `backlog_items`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogStatus, Block, BlockReason, ItemKind, MoveVia,
    ReturnTo, Target, parse,
};
use headwork_core::{Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{
    BacklogMove, EVENT_BACKLOG_MOVED, EventFilter, ItemShape, MIGRATIONS, NewTask, Store,
    StoreError, Task, TaskId,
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

fn add(store: &mut Store, text: &str, shape: &ItemShape) -> i64 {
    store
        .add_backlog_item_shaped(
            &draft(text),
            Actor::Orchestrator,
            BacklogActor::Orchestrator,
            None,
            shape,
        )
        .unwrap()
        .id
}

fn plain(store: &mut Store, text: &str) -> i64 {
    add(store, text, &ItemShape::default())
}

fn epic(store: &mut Store, text: &str) -> i64 {
    let shape = ItemShape {
        kind: Some(ItemKind::Epic),
        ..ItemShape::default()
    };
    add(store, text, &shape)
}

fn child(store: &mut Store, epic: i64, text: &str) -> i64 {
    let shape = ItemShape {
        parent: Some(epic),
        ..ItemShape::default()
    };
    add(store, text, &shape)
}

fn depend(store: &mut Store, item: i64, dep: i64) {
    store
        .add_backlog_dependency(item, dep, Actor::User, None)
        .unwrap();
}

fn by_user(
    store: &mut Store,
    id: i64,
    target: Target,
    reason: Option<&str>,
) -> Result<BacklogItem, StoreError> {
    store.move_backlog_item(
        id,
        &BacklogMove::new(target, BacklogActor::User, Actor::User, true).with_reason(reason),
    )
}

fn pause(store: &mut Store, id: i64, note: &str) -> Result<BacklogItem, StoreError> {
    by_user(
        store,
        id,
        Target::Blocked {
            reason: BlockReason::Paused,
            note: Some(note.to_owned()),
        },
        None,
    )
}

fn status_of(store: &Store, id: i64) -> BacklogStatus {
    store.backlog_item(id).unwrap().draft.status
}

fn blocked_for(reason: BlockReason, note: &str, before: ReturnTo) -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason,
        note: Some(note.to_owned()),
        before,
    })
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    store
        .create_task(
            config,
            &NewTask {
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new(slug).unwrap(),
                    kind: "scene".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Confirm,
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

fn link(store: &mut Store, id: i64, task: TaskId) {
    store
        .move_backlog_item(
            id,
            &BacklogMove {
                link: Some(task),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
}

fn moves(store: &Store) -> Vec<serde_json::Value> {
    store
        .events(EventFilter {
            task: None,
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EVENT_BACKLOG_MOVED)
        .map(|event| event.data)
        .collect()
}

#[test]
fn pausing_an_item_pauses_its_dependants_and_unpausing_releases_them() {
    let (mut store, _) = store();
    let dep = plain(&mut store, "the base");
    let item = plain(&mut store, "the follow-up");
    depend(&mut store, item, dep);

    pause(&mut store, dep, "waiting for the audit").unwrap();

    assert_eq!(
        status_of(&store, dep),
        blocked_for(
            BlockReason::Paused,
            "waiting for the audit",
            ReturnTo::Backlog
        ),
        "the item is paused with its note"
    );
    assert_eq!(
        status_of(&store, item),
        blocked_for(
            BlockReason::DepPaused,
            &format!("#{dep} paused"),
            ReturnTo::Backlog
        ),
        "the dependant waits on the paused item"
    );
    assert!(
        store.paused_since(dep).unwrap().is_some(),
        "the pause is dated"
    );
    assert!(
        store.paused_since(item).unwrap().is_some(),
        "the dependant's pause is dated"
    );
    let pause_move = moves(&store)
        .into_iter()
        .rfind(|data| data["item"] == dep)
        .unwrap();
    assert_eq!(pause_move["pause"], true, "the event says it is a pause");

    by_user(&mut store, dep, Target::Unblock, None).unwrap();

    assert_eq!(
        status_of(&store, dep),
        BacklogStatus::Backlog,
        "the item is back"
    );
    assert_eq!(
        status_of(&store, item),
        blocked_for(BlockReason::Depends, &format!("#{dep}"), ReturnTo::Backlog),
        "the dependant waits on the open item again"
    );

    by_user(&mut store, dep, Target::Done, None).unwrap();

    assert_eq!(
        status_of(&store, item),
        BacklogStatus::Backlog,
        "the dependant is released"
    );
}

#[test]
fn unpausing_a_blocked_item_returns_it_to_its_earlier_block() {
    let (mut store, _) = store();
    let id = plain(&mut store, "ship it");
    by_user(
        &mut store,
        id,
        Target::Blocked {
            reason: BlockReason::Event,
            note: Some("the release".to_owned()),
        },
        None,
    )
    .unwrap();

    pause(&mut store, id, "later").unwrap();
    let paused = moves(&store).pop().unwrap();
    assert_eq!(
        paused["from_blocked_reason"], "event",
        "the event keeps the block it left"
    );
    assert_eq!(paused["from_blocked_note"], "the release", "and its note");

    by_user(&mut store, id, Target::Unblock, None).unwrap();

    assert_eq!(
        status_of(&store, id),
        blocked_for(BlockReason::Event, "the release", ReturnTo::Backlog),
        "the earlier block is restored"
    );
}

#[test]
fn a_live_task_refuses_a_pause_and_only_the_user_or_orchestrator_resumes() {
    let (mut store, config) = store();
    let worked = plain(&mut store, "in the works");
    let live = task(&mut store, &config, "live");
    link(&mut store, worked, live.id);

    let refused = pause(&mut store, worked, "stop");
    assert!(
        matches!(refused, Err(StoreError::BacklogRefused { .. })),
        "a live task blocks the pause: {refused:?}"
    );

    let idle = plain(&mut store, "idle");
    pause(&mut store, idle, "hold").unwrap();
    for actor in [BacklogActor::Headwork, BacklogActor::Worker] {
        let resumed = store.move_backlog_item(
            idle,
            &BacklogMove::new(Target::Unblock, actor, Actor::Tick, true),
        );
        assert!(
            matches!(resumed, Err(StoreError::BacklogRefused { .. })),
            "{actor:?} cannot resume: {resumed:?}"
        );
    }
    assert!(
        matches!(status_of(&store, idle), BacklogStatus::Blocked(_)),
        "the item stays paused"
    );
}

#[test]
fn pausing_an_epic_pauses_its_children_and_unpausing_resumes_only_those() {
    let (mut store, _) = store();
    let parent = epic(&mut store, "the epic");
    let (a, b, c) = (
        child(&mut store, parent, "a"),
        child(&mut store, parent, "b"),
        child(&mut store, parent, "c"),
    );
    pause(&mut store, b, "my own reason").unwrap();

    pause(&mut store, parent, "epic on hold").unwrap();

    let note = format!("paused with epic #{parent}");
    for id in [a, c] {
        assert_eq!(
            status_of(&store, id),
            blocked_for(BlockReason::Paused, &note, ReturnTo::Backlog),
            "child {id} is paused with the epic"
        );
    }
    assert_eq!(
        status_of(&store, b),
        blocked_for(BlockReason::Paused, "my own reason", ReturnTo::Backlog),
        "the child paused on its own keeps its note"
    );

    by_user(&mut store, parent, Target::Unblock, None).unwrap();

    assert_eq!(status_of(&store, a), BacklogStatus::Backlog, "a resumes");
    assert_eq!(status_of(&store, c), BacklogStatus::Backlog, "c resumes");
    assert_eq!(
        status_of(&store, b),
        blocked_for(BlockReason::Paused, "my own reason", ReturnTo::Backlog),
        "b stays paused"
    );
}

#[test]
fn an_epic_with_a_child_on_a_live_task_cannot_be_paused() {
    let (mut store, config) = store();
    let parent = epic(&mut store, "busy epic");
    let worked = child(&mut store, parent, "worked");
    let idle = child(&mut store, parent, "idle");
    let live = task(&mut store, &config, "live");
    link(&mut store, worked, live.id);
    let before = (
        status_of(&store, parent),
        status_of(&store, worked),
        status_of(&store, idle),
    );

    let refused = pause(&mut store, parent, "stop");

    assert!(
        matches!(refused, Err(StoreError::BacklogRefused { .. })),
        "the epic is refused: {refused:?}"
    );
    assert_eq!(
        before,
        (
            status_of(&store, parent),
            status_of(&store, worked),
            status_of(&store, idle)
        ),
        "nothing changed"
    );
}

fn foreign_key_violations(path: &Path) -> i64 {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
        row.get(0)
    })
    .unwrap()
}

#[test]
fn the_migration_keeps_rows_that_reference_items() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    for sql in &MIGRATIONS[..47] {
        conn.execute_batch(sql).unwrap();
    }
    for (id, text) in [(1, "base"), (2, "follow-up")] {
        conn.execute(
            "INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at)
             VALUES (?1, 'me-sim', ?2, 'backlog', 'user', ?1, datetime('now'), datetime('now'))",
            rusqlite::params![id, text],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO backlog_deps (item_id, depends_on_id, created_at) VALUES (2, 1, datetime('now'))",
        [],
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 47).unwrap();
    drop(conn);

    let mut store = Store::open(&path).unwrap();

    assert_eq!(
        store.backlog_item(1).unwrap().draft.text,
        "base",
        "the rows are read after the migration"
    );
    pause(&mut store, 1, "hold").unwrap();
    assert_eq!(
        status_of(&store, 2),
        blocked_for(BlockReason::DepPaused, "#1 paused", ReturnTo::Backlog),
        "the dependency edge survived"
    );
    drop(store);
    assert_eq!(
        foreign_key_violations(&path),
        0,
        "no row references a missing item"
    );
}
