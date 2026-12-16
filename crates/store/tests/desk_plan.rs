//! A plan the user made at the desk or a console, stored with the go in one transaction (`Store::plan_at_desk`).

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, ItemKind, MoveVia, Target, parse,
};
use headwork_core::{Actor, Config};
use headwork_store::{
    BacklogMove, DeskPlan, DeskPlanRequest, EVENT_BACKLOG_MOVED, EventFilter, ItemPlan, ItemShape,
    Store, StoreError,
};

const SESSION: &str = "desk-session";

fn store() -> Store {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    store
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
        .add_backlog_item_shaped(&draft(text), Actor::User, BacklogActor::User, None, shape)
        .unwrap()
        .id
}

fn plain(store: &mut Store) -> i64 {
    add(store, "Plan me", &ItemShape::default())
}

fn prompt(store: &Store, data: &serde_json::Value) {
    store
        .append_event(Actor::Hook, None, Some(SESSION), "prompt", data)
        .unwrap();
}

fn typed(store: &Store) {
    prompt(
        store,
        &serde_json::json!({ "cross_session": false, "notification": false }),
    );
}

fn plan() -> ItemPlan {
    ItemPlan {
        brief: Some("Goal: do it.".to_owned()),
        model: Some("sonnet".to_owned()),
        review: Some(1),
        ..ItemPlan::default()
    }
}

const fn request() -> DeskPlanRequest<'static> {
    DeskPlanRequest {
        session: SESSION,
        kind: "code",
        kind_listed: true,
        kind_main_only: false,
    }
}

fn plan_at_desk(
    store: &mut Store,
    id: i64,
    by: Actor,
    request: DeskPlanRequest<'static>,
) -> Result<headwork_core::backlog::BacklogItem, StoreError> {
    let plan = plan();
    store.plan_at_desk(
        id,
        &DeskPlan {
            by,
            has_project: true,
            request,
            plan: &plan,
        },
    )
}

fn refusal(result: Result<headwork_core::backlog::BacklogItem, StoreError>) -> String {
    let error = result.unwrap_err();
    assert!(
        matches!(error, StoreError::BacklogRefused { .. }),
        "expected a refusal, got {error:?}"
    );
    error.to_string()
}

fn untouched(store: &Store, id: i64) {
    let item = store.backlog_item(id).unwrap();
    assert!(item.go_at.is_none(), "no go");
    assert!(!store.analysis_logged(id).unwrap(), "no analysis logged");
    assert_eq!(store.backlog_plan(id).unwrap().brief, None, "no plan");
    assert_eq!(
        item.draft.status,
        BacklogStatus::Backlog,
        "still in the backlog"
    );
}

#[test]
fn a_typed_turn_of_the_desk_stores_the_plan_the_analysis_move_and_the_go_together() {
    for by in [Actor::Desk, Actor::Console] {
        let mut store = store();
        let id = plain(&mut store);
        typed(&store);
        let item = plan_at_desk(&mut store, id, by, request()).unwrap();
        assert_eq!(item.draft.status, BacklogStatus::Backlog);
        assert!(item.go_at.is_some(), "{by:?}: the go is set");
        assert!(
            store.analysis_logged(id).unwrap(),
            "{by:?}: analysis logged"
        );
        let stored = store.backlog_plan(id).unwrap();
        assert_eq!(stored.brief.as_deref(), Some("Goal: do it."));
        assert_eq!(stored.task_kind.as_deref(), Some("code"));
        assert_eq!(stored.model.as_deref(), Some("sonnet"));
        assert_eq!(stored.review, Some(1));
        let moved: Vec<_> = store
            .events(EventFilter {
                task: None,
                limit: 100,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EVENT_BACKLOG_MOVED && event.data["item"] == id)
            .collect();
        let data = &moved.last().unwrap().data;
        assert_eq!(data["kind"], "analysis");
        assert_eq!(data["reason"], "planned with the user at the desk");
        assert_eq!(data["to"], "backlog");
    }
}

#[test]
fn the_newest_prompt_decides_whether_the_turn_is_typed() {
    let table: &[(&str, &[serde_json::Value], bool)] = &[
        ("no prompt at all", &[], false),
        (
            "a cross-session message",
            &[serde_json::json!({ "cross_session": true, "notification": false })],
            false,
        ),
        (
            "a notification",
            &[serde_json::json!({ "cross_session": false, "notification": true })],
            false,
        ),
        (
            "typed, then a cross-session message",
            &[
                serde_json::json!({ "cross_session": false, "notification": false }),
                serde_json::json!({ "cross_session": true, "notification": false }),
            ],
            false,
        ),
        (
            "a notification, then typed",
            &[
                serde_json::json!({ "cross_session": false, "notification": true }),
                serde_json::json!({ "cross_session": false, "notification": false }),
            ],
            true,
        ),
    ];
    for (name, prompts, allowed) in table {
        let mut store = store();
        let id = plain(&mut store);
        for data in *prompts {
            prompt(&store, data);
        }
        let result = plan_at_desk(&mut store, id, Actor::Desk, request());
        if *allowed {
            result.unwrap();
        } else {
            assert!(refusal(result).contains("typed"), "{name}");
            untouched(&store, id);
        }
    }
}

#[test]
fn a_prompt_of_another_session_is_not_this_sessions_turn() {
    let mut store = store();
    let id = plain(&mut store);
    store
        .append_event(
            Actor::Hook,
            None,
            Some("other"),
            "prompt",
            &serde_json::json!({ "cross_session": false, "notification": false }),
        )
        .unwrap();
    assert!(refusal(plan_at_desk(&mut store, id, Actor::Desk, request())).contains("typed"));
    untouched(&store, id);
}

#[test]
fn only_the_console_tier_plans() {
    for by in [Actor::User, Actor::Worker, Actor::Tick, Actor::Hook] {
        let mut store = store();
        let id = plain(&mut store);
        typed(&store);
        let reason = refusal(plan_at_desk(&mut store, id, by, request()));
        assert!(reason.contains("may not move"), "{by:?}: {reason}");
        untouched(&store, id);
    }
}

#[test]
fn every_refusal_leaves_the_item_untouched() {
    type Setup = fn(&mut Store) -> i64;
    let table: &[(&str, Setup, DeskPlanRequest<'static>, &str)] = &[
        (
            "an epic",
            |store| {
                add(
                    store,
                    "Epic",
                    &ItemShape {
                        kind: Some(ItemKind::Epic),
                        ..ItemShape::default()
                    },
                )
            },
            request(),
            "epic",
        ),
        (
            "an epic's child",
            |store| {
                let epic = add(
                    store,
                    "Epic",
                    &ItemShape {
                        kind: Some(ItemKind::Epic),
                        ..ItemShape::default()
                    },
                );
                add(
                    store,
                    "Child",
                    &ItemShape {
                        parent: Some(epic),
                        ..ItemShape::default()
                    },
                )
            },
            request(),
            "belongs to an epic",
        ),
        (
            "an item for the user",
            |store| {
                let mut draft = draft("For me");
                draft.owner = BacklogOwner::User;
                store
                    .add_backlog_item_shaped(
                        &draft,
                        Actor::User,
                        BacklogActor::User,
                        None,
                        &ItemShape::default(),
                    )
                    .unwrap()
                    .id
            },
            request(),
            "for the user",
        ),
        (
            "a main-only kind",
            plain,
            DeskPlanRequest {
                kind_main_only: true,
                ..request()
            },
            "main only",
        ),
        (
            "a kind not listed",
            plain,
            DeskPlanRequest {
                kind_listed: false,
                ..request()
            },
            "start_now_kinds",
        ),
    ];
    for (name, setup, request, expected) in table {
        let mut store = store();
        let id = setup(&mut store);
        typed(&store);
        let reason = refusal(plan_at_desk(&mut store, id, Actor::Desk, *request));
        assert!(reason.contains(expected), "{name}: {reason}");
        assert!(store.backlog_item(id).unwrap().go_at.is_none(), "{name}");
        assert_eq!(store.backlog_plan(id).unwrap().brief, None, "{name}");
        assert!(!store.analysis_logged(id).unwrap(), "{name}");
    }
}

#[test]
fn an_item_planned_once_is_not_planned_again() {
    let mut store = store();
    let id = plain(&mut store);
    typed(&store);
    plan_at_desk(&mut store, id, Actor::Desk, request()).unwrap();
    assert!(refusal(plan_at_desk(&mut store, id, Actor::Desk, request())).contains("analyzed"));
}

#[test]
fn an_item_analyzed_before_is_not_planned() {
    let mut store = store();
    let id = plain(&mut store);
    typed(&store);
    let analysis = BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::Desk, true)
        .with_desk_plan(request());
    store.move_backlog_item(id, &analysis).unwrap();
    assert_eq!(analysis.via, MoveVia::DeskPlan);
    assert!(refusal(plan_at_desk(&mut store, id, Actor::Desk, request())).contains("analyzed"));
}

#[test]
fn a_plan_without_a_brief_is_refused() {
    let mut store = store();
    let id = plain(&mut store);
    typed(&store);
    for brief in [None, Some("  ".to_owned())] {
        let plan = ItemPlan {
            brief,
            ..ItemPlan::default()
        };
        let result = store.plan_at_desk(
            id,
            &DeskPlan {
                by: Actor::Desk,
                has_project: true,
                request: request(),
                plan: &plan,
            },
        );
        assert!(refusal(result).contains("brief"));
        untouched(&store, id);
    }
}

#[test]
fn a_project_no_task_can_work_in_is_refused() {
    let mut store = store();
    let id = plain(&mut store);
    typed(&store);
    let plan = plan();
    let result = store.plan_at_desk(
        id,
        &DeskPlan {
            by: Actor::Desk,
            has_project: false,
            request: request(),
            plan: &plan,
        },
    );
    assert!(refusal(result).contains("no task can work"));
    untouched(&store, id);
}

#[test]
fn an_unknown_item_is_unknown() {
    let mut store = store();
    typed(&store);
    assert!(matches!(
        plan_at_desk(&mut store, 99, Actor::Desk, request()),
        Err(StoreError::UnknownBacklogItem(_))
    ));
}
