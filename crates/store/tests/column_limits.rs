//! The WIP limits of the board's columns in the store (`docs/decisions/*-column-wip-limits.md`): the seeded
//! limit, set and clear with their events, a value that survives reopening the file, and the claims of the three
//! runners that stop at the In progress limit and go on once there is room.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::num::NonZeroU32;

use headwork_core::Actor;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogStatus, ItemKind, MoveVia, Target, parse,
};
use headwork_core::wip::ColumnKey;
use headwork_store::{
    AnalysisClaim, BacklogEdit, BacklogMove, EVENT_COLUMN_LIMIT_CLEARED, EVENT_COLUMN_LIMIT_SET,
    EpicClaim, EventFilter, ItemClaim, ItemShape, Store,
};

const fn limit(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = parse(&format!("## demo\n\n- [ ] {text}\n")).items.remove(0);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn add(store: &mut Store, text: &str, shape: &ItemShape) -> BacklogItem {
    store
        .add_backlog_item_shaped(&draft(text), Actor::User, BacklogActor::User, None, shape)
        .unwrap()
}

fn start(store: &mut Store, id: i64) {
    let request = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    store.move_backlog_item(id, &request).unwrap();
}

fn events(store: &Store, kind: &str) -> Vec<serde_json::Value> {
    store
        .events(EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .map(|event| event.data)
        .collect()
}

fn go_item(store: &mut Store, text: &str) -> i64 {
    let id = add(store, text, &ItemShape::default()).id;
    store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                go: Some(true),
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    store
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": id, "kind": "analysis" }),
        )
        .unwrap();
    id
}

#[test]
fn the_migration_seeds_only_the_in_progress_limit_at_five() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(
        store.column_limits().unwrap(),
        vec![(ColumnKey::InProgress, limit(5))]
    );
}

#[test]
fn a_limit_is_set_changed_and_cleared_with_an_event_each() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .set_column_limit(ColumnKey::NeedsYou, limit(2), Actor::User)
        .unwrap();
    store
        .set_column_limit(ColumnKey::NeedsYou, limit(3), Actor::User)
        .unwrap();
    assert_eq!(
        store.column_limits().unwrap(),
        vec![
            (ColumnKey::InProgress, limit(5)),
            (ColumnKey::NeedsYou, limit(3))
        ]
    );
    assert!(
        store
            .clear_column_limit(ColumnKey::NeedsYou, Actor::User)
            .unwrap()
    );
    assert!(
        !store
            .clear_column_limit(ColumnKey::NeedsYou, Actor::User)
            .unwrap(),
        "nothing left to clear"
    );
    let set = events(&store, EVENT_COLUMN_LIMIT_SET);
    assert_eq!(set.len(), 2, "{set:?}");
    assert_eq!(set[1]["max"], 3);
    assert_eq!(set[1]["was"], 2);
    let cleared = events(&store, EVENT_COLUMN_LIMIT_CLEARED);
    assert_eq!(cleared.len(), 1, "{cleared:?}");
    assert_eq!(cleared[0]["column"], "needs_you");
}

#[test]
fn a_limit_survives_reopening_the_database_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    {
        let mut store = Store::open(&path).unwrap();
        store
            .set_column_limit(ColumnKey::OnHold, limit(7), Actor::User)
            .unwrap();
        store
            .clear_column_limit(ColumnKey::InProgress, Actor::User)
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.column_limits().unwrap(),
        vec![(ColumnKey::OnHold, limit(7))]
    );
}

#[test]
fn an_item_claim_stops_at_the_in_progress_limit_and_goes_on_with_room() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .set_column_limit(ColumnKey::InProgress, limit(1), Actor::User)
        .unwrap();
    let first = go_item(&mut store, "First");
    let second = go_item(&mut store, "Second");
    assert!(matches!(
        store.claim_item(first, Actor::Tick).unwrap(),
        ItemClaim::Claimed(_)
    ));
    let refused = store.claim_item(second, Actor::Tick).unwrap();
    let ItemClaim::Skipped(why) = refused else {
        unreachable!("{refused:?}")
    };
    assert!(why.contains("limit is 1"), "{why}");
    store
        .set_column_limit(ColumnKey::InProgress, limit(2), Actor::User)
        .unwrap();
    assert!(matches!(
        store.claim_item(second, Actor::Tick).unwrap(),
        ItemClaim::Claimed(_)
    ));
}

#[test]
fn an_epic_child_claim_stops_at_the_in_progress_limit() {
    let mut store = Store::open_in_memory().unwrap();
    let epic = add(
        &mut store,
        "The epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    )
    .id;
    start(&mut store, epic);
    let shape = ItemShape {
        parent: Some(epic),
        ..ItemShape::default()
    };
    let a = add(&mut store, "A", &shape).id;
    let b = add(&mut store, "B", &shape).id;
    store
        .set_column_limit(ColumnKey::InProgress, limit(1), Actor::User)
        .unwrap();
    assert!(matches!(
        store.claim_epic_child(a, 0, Actor::Tick).unwrap(),
        EpicClaim::Claimed(_)
    ));
    assert!(matches!(
        store.claim_epic_child(b, 0, Actor::Tick).unwrap(),
        EpicClaim::Skipped(_)
    ));
    store
        .clear_column_limit(ColumnKey::InProgress, Actor::User)
        .unwrap();
    assert!(matches!(
        store.claim_epic_child(b, 0, Actor::Tick).unwrap(),
        EpicClaim::Claimed(_)
    ));
}

#[test]
fn an_analysis_claim_counts_the_cards_in_progress_and_the_claims_not_started() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .set_column_limit(ColumnKey::InProgress, limit(2), Actor::User)
        .unwrap();
    let busy = add(&mut store, "Busy", &ItemShape::default()).id;
    start(&mut store, busy);
    let a = add(&mut store, "Idea A", &ItemShape::default()).id;
    let b = add(&mut store, "Idea B", &ItemShape::default()).id;
    assert!(matches!(
        store.claim_analysis(a, 5, Actor::Tick).unwrap(),
        AnalysisClaim::Claimed
    ));
    assert!(
        matches!(
            store.claim_analysis(b, 5, Actor::Tick).unwrap(),
            AnalysisClaim::Skipped(_)
        ),
        "one in progress and one claim fill the column"
    );
    store
        .set_column_limit(ColumnKey::InProgress, limit(3), Actor::User)
        .unwrap();
    assert!(matches!(
        store.claim_analysis(b, 5, Actor::Tick).unwrap(),
        AnalysisClaim::Claimed
    ));
}

fn file_store(name: &str) -> (Store, rusqlite::Connection) {
    let dir = std::env::temp_dir().join(format!("column-limits-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.db");
    drop(std::fs::remove_file(&path));
    let store = Store::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    (store, conn)
}

fn give_task(conn: &rusqlite::Connection, item: i64, state: &str) {
    conn.execute(
        "INSERT OR IGNORE INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tasks (project, slug, kind, state, model, brief_path, queued_at, updated_at)
         VALUES ('demo', ?1, 'task', ?2, 'haiku', 'b.md', 'now', 'now')",
        rusqlite::params![format!("t{item}"), state],
    )
    .unwrap();
    conn.execute(
        "UPDATE backlog_items SET task_id = last_insert_rowid() WHERE id = ?1",
        [item],
    )
    .unwrap();
}

#[test]
fn only_items_whose_task_is_live_count_toward_the_in_progress_limit() {
    let (mut store, conn) = file_store("held");
    let epic = add(
        &mut store,
        "Lane",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    )
    .id;
    start(&mut store, epic);
    for state in ["parked", "interrupted", "failed", "dropped", "closed"] {
        let id = add(&mut store, state, &ItemShape::default()).id;
        start(&mut store, id);
        give_task(&conn, id, state);
    }
    store
        .set_column_limit(ColumnKey::InProgress, limit(1), Actor::User)
        .unwrap();
    let first = go_item(&mut store, "First");
    let second = go_item(&mut store, "Second");
    assert!(
        matches!(
            store.claim_item(first, Actor::Tick).unwrap(),
            ItemClaim::Claimed(_)
        ),
        "epics and held tasks leave room"
    );
    assert!(
        matches!(
            store.claim_item(second, Actor::Tick).unwrap(),
            ItemClaim::Skipped(_)
        ),
        "an item in progress with no task counts"
    );
    let live = add(&mut store, "Live", &ItemShape::default()).id;
    start(&mut store, live);
    give_task(&conn, live, "working");
    store
        .set_column_limit(ColumnKey::InProgress, limit(2), Actor::User)
        .unwrap();
    assert!(matches!(
        store.claim_item(second, Actor::Tick).unwrap(),
        ItemClaim::Skipped(_)
    ));
}

#[test]
fn an_analysis_claim_stops_holding_a_slot_when_its_start_failed_or_its_hold_ran_out() {
    let (mut store, conn) = file_store("claims");
    store
        .set_column_limit(ColumnKey::InProgress, limit(1), Actor::User)
        .unwrap();
    let a = add(&mut store, "Idea A", &ItemShape::default()).id;
    let b = add(&mut store, "Idea B", &ItemShape::default()).id;
    assert!(matches!(
        store.claim_analysis(a, 5, Actor::Tick).unwrap(),
        AnalysisClaim::Claimed
    ));
    assert!(matches!(
        store.claim_analysis(b, 5, Actor::Tick).unwrap(),
        AnalysisClaim::Skipped(_)
    ));
    store
        .append_event(
            Actor::Tick,
            None,
            None,
            headwork_store::EVENT_ANALYSIS_START_FAILED,
            &serde_json::json!({ "item": a }),
        )
        .unwrap();
    assert!(
        matches!(
            store.claim_analysis(b, 5, Actor::Tick).unwrap(),
            AnalysisClaim::Claimed
        ),
        "a failed start frees the slot"
    );
    let c = add(&mut store, "Idea C", &ItemShape::default()).id;
    assert!(matches!(
        store.claim_analysis(c, 5, Actor::Tick).unwrap(),
        AnalysisClaim::Skipped(_)
    ));
    conn.execute(
        "UPDATE events SET at = '2020-01-01T00:00:00.000Z' WHERE type = ?1",
        [headwork_store::EVENT_ANALYSIS_CLAIMED],
    )
    .unwrap();
    assert!(
        matches!(
            store.claim_analysis(c, 5, Actor::Tick).unwrap(),
            AnalysisClaim::Claimed
        ),
        "an old claim no longer holds a slot"
    );
}

#[test]
fn the_analyze_column_can_be_limited() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .set_column_limit(ColumnKey::Analyze, limit(3), Actor::User)
        .unwrap();
    assert_eq!(
        store.column_limits().unwrap().first(),
        Some(&(ColumnKey::Analyze, limit(3)))
    );
}
