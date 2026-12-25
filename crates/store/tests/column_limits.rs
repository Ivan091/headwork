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
    BacklogActor, BacklogDraft, BacklogItem, BacklogStatus, ItemKind, MoveVia, Target,
};
use headwork_core::wip::ColumnKey;
use headwork_store::{
    AnalysisClaim, BacklogEdit, BacklogMove, EVENT_COLUMN_LIMIT_CLEARED, EVENT_COLUMN_LIMIT_SET,
    EpicClaim, EventFilter, ItemClaim, ItemShape, Store,
};

mod common;

const fn limit(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = BacklogDraft::from_line("demo", text);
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
    go_item_in(store, "demo", text)
}

fn go_item_in(store: &mut Store, project: &str, text: &str) -> i64 {
    let mut draft = draft(text);
    project.clone_into(&mut draft.project);
    let id = store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id;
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

const DROP_DISMISSED: &str = "ALTER TABLE pr_comments DROP COLUMN dismissed_at;
     ALTER TABLE pr_comments DROP COLUMN dismissed;
     DROP TABLE review_yield;
     DROP TABLE pr_listing_marks;
     ALTER TABLE backlog_deps DROP COLUMN needs;
     ALTER TABLE backlog_deps DROP COLUMN installed_at;
     ALTER TABLE backlog_deps DROP COLUMN merge_commit;
     ALTER TABLE backlog_deps DROP COLUMN checked_for;
     ALTER TABLE backlog_deps DROP COLUMN read_failed_at;
     ALTER TABLE backlog_deps DROP COLUMN read_error;
     ALTER TABLE machine DROP COLUMN migrations_checked_at; DROP TABLE tick_passes; ALTER TABLE machine DROP COLUMN runaway_sampled_at;
     ALTER TABLE backlog_items DROP COLUMN keep; ALTER TABLE jobs DROP COLUMN park_cause;";

#[test]
fn the_migrations_seed_the_in_progress_and_needs_you_limits_at_five() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(
        store.column_limits().unwrap(),
        vec![
            (ColumnKey::InProgress, limit(5)),
            (ColumnKey::NeedsYou, limit(5))
        ]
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
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    {
        let mut store = Store::open(&path).unwrap();
        store
            .set_column_limit(ColumnKey::OnHold, limit(7), Actor::User)
            .unwrap();
        store
            .clear_column_limit(ColumnKey::InProgress, Actor::User)
            .unwrap();
        store
            .clear_column_limit(ColumnKey::NeedsYou, Actor::User)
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
fn a_per_project_limit_stops_one_project_and_leaves_the_others_their_places() {
    let mut store = Store::open_in_memory().unwrap();
    let first = go_item_in(&mut store, "me-sim", "Train");
    let second = go_item_in(&mut store, "me-sim", "Render");
    let other = go_item_in(&mut store, "headwork", "Fix");
    assert!(matches!(
        store.claim_item_within(first, Actor::Tick, 1).unwrap(),
        ItemClaim::Claimed(_)
    ));
    let refused = store.claim_item_within(second, Actor::Tick, 1).unwrap();
    let ItemClaim::Skipped(why) = refused else {
        unreachable!("{refused:?}")
    };
    assert!(why.contains("per-project limit is 1"), "{why}");
    assert!(matches!(
        store.claim_item_within(other, Actor::Tick, 1).unwrap(),
        ItemClaim::Claimed(_)
    ));
    assert_eq!(
        store.in_progress_held_by_project().unwrap(),
        vec![("headwork".to_owned(), 1), ("me-sim".to_owned(), 1)]
    );
    assert!(matches!(
        store.claim_item_within(second, Actor::Tick, 0).unwrap(),
        ItemClaim::Claimed(_)
    ));
}

#[test]
fn the_total_limit_still_caps_all_projects_together() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .set_column_limit(ColumnKey::InProgress, limit(1), Actor::User)
        .unwrap();
    let a = go_item_in(&mut store, "me-sim", "A");
    let b = go_item_in(&mut store, "headwork", "B");
    assert!(matches!(
        store.claim_item_within(a, Actor::Tick, 3).unwrap(),
        ItemClaim::Claimed(_)
    ));
    assert!(matches!(
        store.claim_item_within(b, Actor::Tick, 3).unwrap(),
        ItemClaim::Skipped(_)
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
fn an_epic_child_claim_stops_at_the_per_project_limit() {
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
    assert!(matches!(
        store.claim_epic_child_within(a, 0, Actor::Tick, 1).unwrap(),
        EpicClaim::Claimed(_)
    ));
    let refused = store.claim_epic_child_within(b, 0, Actor::Tick, 1).unwrap();
    let EpicClaim::Skipped(why) = refused else {
        unreachable!("{refused:?}")
    };
    assert!(why.contains("per-project limit is 1"), "{why}");
    assert!(matches!(
        store.claim_epic_child_within(b, 0, Actor::Tick, 2).unwrap(),
        EpicClaim::Claimed(_)
    ));
}

#[test]
fn an_analysis_claim_counts_the_cards_in_progress_and_not_the_claims_not_started() {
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
            AnalysisClaim::Claimed
        ),
        "the board shows a claimed idea in the backlog, so only the card in progress counts"
    );
    store
        .set_column_limit(ColumnKey::InProgress, limit(1), Actor::User)
        .unwrap();
    let c = add(&mut store, "Idea C", &ItemShape::default()).id;
    assert!(matches!(
        store.claim_analysis(c, 5, Actor::Tick).unwrap(),
        AnalysisClaim::Skipped(_)
    ));
}

fn before_the_needs_you_seed(path: &std::path::Path, needs_you: Option<i64>) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "{DROP_DISMISSED} {}",
        "DROP TABLE wip_full; PRAGMA user_version = 65;"
    ))
    .unwrap();
    conn.execute(
        "DELETE FROM column_limits WHERE column_key = 'needs_you'",
        [],
    )
    .unwrap();
    if let Some(max) = needs_you {
        conn.execute(
            "INSERT INTO column_limits (column_key, max, updated) VALUES ('needs_you', ?1, 'then')",
            [max],
        )
        .unwrap();
    }
}

#[test]
fn the_needs_you_seed_fills_a_missing_row_and_leaves_an_existing_one_alone() {
    let dir = common::tempdir();
    for (existing, expected) in [(None, 5), (Some(3), 3)] {
        let path = dir.path().join(format!("state-{expected}.db"));
        drop(Store::open(&path).unwrap());
        before_the_needs_you_seed(&path, existing);
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.column_limits().unwrap(),
            vec![
                (ColumnKey::InProgress, limit(5)),
                (ColumnKey::NeedsYou, limit(expected))
            ],
            "existing {existing:?}"
        );
    }
}

#[test]
fn every_column_takes_a_limit_analyze_and_standing_included() {
    let mut store = Store::open_in_memory().unwrap();
    for column in ColumnKey::ALL {
        store
            .set_column_limit(column, limit(2), Actor::User)
            .unwrap();
    }
    assert_eq!(store.column_limits().unwrap().len(), ColumnKey::ALL.len());
}
