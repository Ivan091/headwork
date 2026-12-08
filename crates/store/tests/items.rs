//! The stored go in the store: the go on an item and the moves that clear it, the candidates and the running count the
//! item runner reads, and its claim.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::Actor;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, BlockReason, MoveVia, Target, parse,
};
use headwork_store::{
    BacklogEdit, BacklogFilter, BacklogMove, EventFilter, ITEM_CLAIM_REASON, ItemClaim, ItemShape,
    Store,
};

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
                go: Some(on),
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
    assert!(
        store.backlog_item(id).unwrap().go_at.is_none(),
        "off by default"
    );
    flag(&mut store, id, true);
    let item = store.backlog_item(id).unwrap();
    assert!(item.go_at.is_some(), "set");
    assert!(item.line().contains("go"), "{}", item.line());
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
        store.backlog_item(id).unwrap().go_at.is_some(),
        "an edit without it keeps it"
    );
    flag(&mut store, id, false);
    assert!(store.backlog_item(id).unwrap().go_at.is_none(), "cleared");
    let json = serde_json::to_value(store.backlog_item(id).unwrap()).unwrap();
    assert_eq!(json["go_at"], serde_json::Value::Null, "{json}");
}

#[test]
fn the_filter_lists_only_flagged_items() {
    let mut store = Store::open_in_memory().unwrap();
    let flagged = add(&mut store, "Flagged");
    add(&mut store, "Plain");
    flag(&mut store, flagged, true);
    let only = store
        .backlog_items(&BacklogFilter {
            go: true,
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
        .go_candidates()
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
        store.go_running().unwrap(),
        1,
        "only the flagged item in progress"
    );
    move_to(&mut store, ready, Target::InProgress);
    assert_eq!(store.go_running().unwrap(), 2);
}

fn analyzed(store: &Store, id: i64) {
    store
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": id, "kind": "analysis" }),
        )
        .unwrap();
}

const fn mover(target: Target) -> BacklogMove<'static> {
    BacklogMove::new(target, BacklogActor::User, Actor::User, true)
}

#[test]
fn a_claim_moves_a_ready_item_once_and_never_past_max_running_or_an_unanalyzed_one() {
    let mut store = Store::open_in_memory().unwrap();
    let first = add(&mut store, "First claim");
    let second = add(&mut store, "Second claim");
    let raw = add(&mut store, "Never analyzed");
    for id in [first, second, raw] {
        flag(&mut store, id, true);
    }
    analyzed(&store, first);
    analyzed(&store, second);
    let claim = store.claim_item(first, 1, Actor::Tick).unwrap();
    let ItemClaim::Claimed(item) = claim else {
        panic!("claimed: {claim:?}");
    };
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert!(item.task.is_none(), "no task yet");
    assert!(item.go_at.is_some(), "a claim keeps the flag");
    assert!(matches!(
        store.claim_item(first, 0, Actor::Tick).unwrap(),
        ItemClaim::Skipped(_)
    ));
    assert!(matches!(
        store.claim_item(second, 1, Actor::Tick).unwrap(),
        ItemClaim::Skipped(_)
    ));
    assert!(matches!(
        store.claim_item(raw, 0, Actor::Tick).unwrap(),
        ItemClaim::Skipped(_)
    ));
    flag(&mut store, second, false);
    assert!(
        matches!(
            store.claim_item(second, 0, Actor::Tick).unwrap(),
            ItemClaim::Skipped(_)
        ),
        "a flag turned off is read again"
    );
    assert_eq!(
        store.backlog_item(second).unwrap().draft.status,
        BacklogStatus::Backlog
    );
}

#[test]
fn a_claim_only_approves_a_block_its_analysis_made() {
    let mut store = Store::open_in_memory().unwrap();
    let review = add(&mut store, "Analysis under review");
    let decided = add(&mut store, "Blocked by the user");
    for id in [review, decided] {
        flag(&mut store, id, true);
        analyzed(&store, id);
        move_to(&mut store, id, Target::InProgress);
        store
            .move_backlog_item(
                id,
                &mover(Target::Blocked {
                    reason: BlockReason::Decision,
                    note: None,
                }),
            )
            .unwrap();
    }
    store
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": review, "to": "blocked", "kind": "analysis" }),
        )
        .unwrap();
    assert!(matches!(
        store.claim_item(decided, 0, Actor::Tick).unwrap(),
        ItemClaim::Skipped(_)
    ));
    let claim = store.claim_item(review, 0, Actor::Tick).unwrap();
    assert!(matches!(claim, ItemClaim::Claimed(_)), "{claim:?}");
    assert_eq!(
        store.backlog_item(review).unwrap().draft.status,
        BacklogStatus::InProgress
    );
}

#[test]
fn a_finish_a_cancel_a_reopen_a_later_and_an_analyze_clear_the_flag_and_a_block_keeps_it() {
    let mut store = Store::open_in_memory().unwrap();
    let finished = add(&mut store, "Finished");
    let cancelled = add(&mut store, "Cancelled");
    let blocked = add(&mut store, "Blocked");
    let reanalyzed = add(&mut store, "Analyzed again");
    let parked = add(&mut store, "Parked for later");
    for id in [finished, cancelled, blocked, reanalyzed, parked] {
        flag(&mut store, id, true);
    }
    move_to(&mut store, finished, Target::InProgress);
    assert!(
        store.backlog_item(finished).unwrap().go_at.is_some(),
        "a start keeps it"
    );
    store
        .move_backlog_item(finished, &mover(Target::Done))
        .unwrap();
    assert!(
        store.backlog_item(finished).unwrap().go_at.is_none(),
        "done"
    );
    store
        .move_backlog_item(cancelled, &mover(Target::Cancelled))
        .unwrap();
    assert!(
        store.backlog_item(cancelled).unwrap().go_at.is_none(),
        "cancelled"
    );
    flag(&mut store, cancelled, true);
    store
        .move_backlog_item(cancelled, &mover(Target::Backlog))
        .unwrap();
    assert!(
        store.backlog_item(cancelled).unwrap().go_at.is_none(),
        "reopened"
    );
    move_to(&mut store, blocked, Target::InProgress);
    store
        .move_backlog_item(
            blocked,
            &mover(Target::Blocked {
                reason: BlockReason::Event,
                note: None,
            }),
        )
        .unwrap();
    assert!(
        store.backlog_item(blocked).unwrap().go_at.is_some(),
        "a block keeps it"
    );
    store
        .move_backlog_item(
            reanalyzed,
            &mover(Target::InProgress).with_via(MoveVia::Analyze),
        )
        .unwrap();
    assert!(
        store.backlog_item(reanalyzed).unwrap().go_at.is_none(),
        "an analyze clears it"
    );
    store
        .move_backlog_item(
            parked,
            &mover(Target::Blocked {
                reason: BlockReason::Decision,
                note: None,
            }),
        )
        .unwrap();
    assert!(
        store.backlog_item(parked).unwrap().go_at.is_some(),
        "a block for a decision keeps it"
    );
    store
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": parked, "to": "blocked", "kind": "analysis" }),
        )
        .unwrap();
    store
        .move_backlog_item(parked, &mover(Target::Backlog))
        .unwrap();
    assert!(
        store.backlog_item(parked).unwrap().go_at.is_none(),
        "a later clears it"
    );
}

#[test]
fn a_stale_claim_is_one_headwork_made_with_no_task_past_the_grace() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    let claimed = add(&mut store, "Claimed");
    let by_hand = add(&mut store, "Started by hand");
    for id in [claimed, by_hand] {
        flag(&mut store, id, true);
        analyzed(&store, id);
    }
    assert!(matches!(
        store.claim_item(claimed, 0, Actor::Tick).unwrap(),
        ItemClaim::Claimed(_)
    ));
    move_to(&mut store, by_hand, Target::InProgress);
    assert!(
        store.stale_item_claims(600).unwrap().is_empty(),
        "inside the grace"
    );
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE events SET at = '2000-01-01T00:00:00.000Z' WHERE type = 'backlog-moved'",
        [],
    )
    .unwrap();
    assert_eq!(
        store.stale_item_claims(600).unwrap(),
        [claimed],
        "only the item claim past the grace"
    );
}

fn backdate(path: &std::path::Path) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 day') WHERE type = 'backlog-moved'",
            [],
        )
        .unwrap();
}

#[test]
fn a_stale_claim_is_found_by_its_move_whatever_its_flag_and_another_headwork_move_is_not_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    let cleared = add(&mut store, "Claimed then unflagged");
    let other = add(&mut store, "Moved by headwork");
    for id in [cleared, other] {
        flag(&mut store, id, true);
        analyzed(&store, id);
    }
    assert!(
        matches!(
            store.claim_item(cleared, 0, Actor::Tick).unwrap(),
            ItemClaim::Claimed(_)
        ),
        "claimed"
    );
    flag(&mut store, cleared, false);
    store
        .move_backlog_item(
            other,
            &BacklogMove::new(
                Target::InProgress,
                BacklogActor::Headwork,
                Actor::Tick,
                true,
            ),
        )
        .unwrap();
    let claim = store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .find(|event| {
            event.kind == "backlog-moved"
                && event.data["item"] == cleared
                && event.data["to"] == "in_progress"
        })
        .unwrap();
    assert_eq!(claim.data["reason"], ITEM_CLAIM_REASON, "{:?}", claim.data);
    backdate(&path);
    assert_eq!(
        store.stale_item_claims(600).unwrap(),
        [cleared],
        "the claim counts with its flag cleared, a plain headwork move does not"
    );
}

#[test]
fn a_move_that_clears_a_set_flag_says_so_in_its_event() {
    let mut store = Store::open_in_memory().unwrap();
    let flagged = add(&mut store, "Flagged cancel");
    let plain = add(&mut store, "Plain cancel");
    flag(&mut store, flagged, true);
    for id in [flagged, plain] {
        store
            .move_backlog_item(id, &mover(Target::Cancelled))
            .unwrap();
    }
    let moves: Vec<serde_json::Value> = store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "backlog-moved")
        .map(|event| event.data)
        .collect();
    let of = |id: i64| {
        moves
            .iter()
            .find(|data| data["item"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(of(flagged)["go_cleared"], true, "{moves:?}");
    assert!(of(plain).get("go_cleared").is_none(), "{moves:?}");
}

#[test]
fn an_item_runner_error_stands_until_an_item_runner_ok_and_the_same_error_is_not_logged_twice() {
    let store = Store::open_in_memory().unwrap();
    let log = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Tick, None, None, kind, &data)
            .unwrap();
    };
    assert_eq!(store.item_runner_failing().unwrap(), None);
    assert!(!store.item_runner_error_logged("disk full").unwrap());
    log(
        "item-runner-error",
        serde_json::json!({ "error": "disk full" }),
    );
    assert!(store.item_runner_error_logged("disk full").unwrap());
    assert!(!store.item_runner_error_logged("locked").unwrap());
    assert_eq!(
        store.item_runner_failing().unwrap().as_deref(),
        Some("disk full")
    );
    log("item-runner-ok", serde_json::json!({}));
    assert_eq!(store.item_runner_failing().unwrap(), None);
    assert!(!store.item_runner_error_logged("disk full").unwrap());
}

#[test]
fn the_migration_turns_a_night_approval_into_a_go() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let before = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("ADD COLUMN go_at"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(before).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');",
    )
    .unwrap();
    for (position, night_ok) in [1, 0].into_iter().enumerate() {
        conn.execute(
            "INSERT INTO backlog_items (project, text, status, owner, position, created_at, updated_at, night_ok)
             VALUES ('demo', 'x', 'backlog', 'agent', ?1, 'now', 'now', ?2)",
            rusqlite::params![i64::try_from(position).unwrap() + 1, night_ok],
        )
        .unwrap();
    }
    headwork_store::migrate(&mut conn).unwrap();
    let go: Vec<Option<String>> = conn
        .prepare("SELECT go_at FROM backlog_items ORDER BY position")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        go[0].as_deref().is_some_and(|at| at.ends_with('Z')),
        "the approved row got a go: {go:?}"
    );
    assert_eq!(go[1], None, "the plain row has none");
    let switch: Result<i64, _> =
        conn.query_row("SELECT count(*) FROM night_switch", [], |row| row.get(0));
    assert!(switch.is_err(), "the night switch table is gone");
}
