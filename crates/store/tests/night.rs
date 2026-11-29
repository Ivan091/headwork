//! The night list in the store: the flag on an item, the candidates and the running count the night runner reads, and the
//! switch that holds night on or off until a local hour.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::Actor;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, BlockReason, MoveVia, Target, parse,
};
use headwork_core::night::NightSwitch;
use headwork_store::{BacklogEdit, BacklogFilter, BacklogMove, ItemShape, Store};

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

fn flag(store: &mut Store, id: i64, on: bool) {
    store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                night_ok: Some(on),
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
}

fn move_to(store: &mut Store, id: i64, target: Target) {
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(target, BacklogActor::User, Actor::User, true)
                .with_via(MoveVia::Spawn),
        )
        .unwrap();
}

#[test]
fn the_flag_is_off_by_default_and_an_edit_sets_it_clears_it_and_leaves_it_alone() {
    let mut store = Store::open_in_memory().unwrap();
    let id = add(&mut store, "Flag me");
    assert!(!store.backlog_item(id).unwrap().night_ok, "off by default");
    flag(&mut store, id, true);
    let item = store.backlog_item(id).unwrap();
    assert!(item.night_ok, "set");
    assert!(item.line().contains("night"), "{}", item.line());
    store
        .edit_backlog_item(
            id,
            &BacklogEdit {
                append: Some("a note".to_owned()),
                ..BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    assert!(
        store.backlog_item(id).unwrap().night_ok,
        "an edit without it keeps it"
    );
    store.clear_night_ok(id, Actor::Tick).unwrap();
    assert!(!store.backlog_item(id).unwrap().night_ok, "cleared");
    let json = serde_json::to_value(store.backlog_item(id).unwrap()).unwrap();
    assert_eq!(json["night_ok"], serde_json::json!(false), "{json}");
}

#[test]
fn the_filter_lists_only_flagged_items() {
    let mut store = Store::open_in_memory().unwrap();
    let flagged = add(&mut store, "Flagged");
    add(&mut store, "Plain");
    flag(&mut store, flagged, true);
    let only = store
        .backlog_items(&BacklogFilter {
            night: true,
            ..BacklogFilter::default()
        })
        .unwrap();
    assert_eq!(
        only.iter().map(|item| item.id).collect::<Vec<_>>(),
        [flagged]
    );
    assert_eq!(
        store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn candidates_are_flagged_top_level_agent_items_ready_in_backlog_or_review_in_id_order() {
    let mut store = Store::open_in_memory().unwrap();
    let ready = add(&mut store, "Ready");
    let user = add(&mut store, "For you: mine");
    let later = add(&mut store, "Later (not before 2999-01-01)");
    let plain = add(&mut store, "Not flagged");
    let review = add(&mut store, "In review");
    let stuck = add(&mut store, "Blocked on an event");
    let running = add(&mut store, "Running");
    for id in [ready, user, later, review, stuck, running] {
        flag(&mut store, id, true);
    }
    move_to(
        &mut store,
        review,
        Target::Blocked {
            reason: BlockReason::Decision,
            note: None,
        },
    );
    move_to(
        &mut store,
        stuck,
        Target::Blocked {
            reason: BlockReason::Event,
            note: None,
        },
    );
    move_to(&mut store, running, Target::InProgress);
    let ids: Vec<i64> = store
        .night_candidates()
        .unwrap()
        .iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(
        ids,
        [ready, review],
        "plain {plain}, user {user}, later {later}"
    );
    assert_eq!(
        store.night_running().unwrap(),
        1,
        "only the flagged item in progress"
    );
    move_to(&mut store, ready, Target::InProgress);
    assert_eq!(store.night_running().unwrap(), 2);
}

#[test]
fn the_switch_holds_until_the_next_hour_and_lapses() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let store = Store::open(&path).unwrap();
    assert_eq!(store.night_switch().unwrap(), None, "never set");
    assert!(store.local_hour().unwrap() < 24);
    let on = store.set_night_switch(NightSwitch::On, 7).unwrap();
    assert_eq!(store.night_switch().unwrap(), Some(on));
    let off = store.set_night_switch(NightSwitch::Off, 7).unwrap();
    assert_eq!(off.mode, NightSwitch::Off);
    assert_eq!(
        store.night_switch().unwrap().unwrap().mode,
        NightSwitch::Off
    );
    assert!(off.until.ends_with('Z'), "{}", off.until);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE night_switch SET until = '2000-01-01T00:00:00.000Z'",
        [],
    )
    .unwrap();
    assert_eq!(store.night_switch().unwrap(), None, "lapsed");
}
