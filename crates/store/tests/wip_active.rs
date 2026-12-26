//! The In progress bound counts active work only (the decision `wip-counts-active-work`): tasks that only
//! wait on the user and analyzers hold no place, the `wip-full` event is logged once for each stretch, and the migration
//! seeds the Needs you limit.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::num::NonZeroU32;
use std::path::Path;

use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogStatus, MoveVia, Target};
use headwork_core::lifecycle::{MergePolicy, MergeSource, SessionFacts};
use headwork_core::wip::ColumnKey;
use headwork_core::{
    Actor, AskKind, Config, PermissionMode, ProjectName, Role, Slug, TaskRequest, TaskState,
    Trigger,
};
use headwork_store::{
    BacklogMove, EventFilter, ItemClaim, ItemShape, NewAsk, NewSession, NewTask, Store, Task,
    TaskId, WipFull,
};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn plain(store: &mut Store, text: &str) -> i64 {
    let mut draft = BacklogDraft::from_line("me-sim", text);
    draft.status = BacklogStatus::Backlog;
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
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    store
        .create_task(
            config,
            &NewTask {
                loop_spec: None,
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
            Actor::User,
        )
        .unwrap()
}

fn link(store: &mut Store, item: i64, task: TaskId, via: MoveVia) {
    let request = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true).with_via(via)
    };
    store.move_backlog_item(item, &request).unwrap();
}

fn session(store: &mut Store, id: &str, task: &Task) {
    store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: id.to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Hook,
        )
        .unwrap();
}

fn drive(store: &mut Store, task: &Task, triggers: &[Trigger]) {
    store.start_task(task.id, Actor::Tick).unwrap();
    for trigger in triggers {
        store.transition(task.id, trigger, Actor::Tick).unwrap();
    }
}

const fn started() -> Trigger {
    Trigger::SessionStarted(SessionFacts {
        session_matches: true,
        launcher_alive: true,
    })
}

const fn reviewed() -> Trigger {
    Trigger::ReviewOpened { repo_allowed: true }
}

const fn merged() -> Trigger {
    Trigger::Merged {
        source: MergeSource::GitHost,
        policy: MergePolicy::Deliver,
    }
}

fn item_with_task(
    store: &mut Store,
    config: &Config,
    slug: &str,
    triggers: &[Trigger],
) -> (i64, Task) {
    let item = plain(store, slug);
    let task = task(store, config, slug);
    if !triggers.is_empty() {
        drive(store, &task, triggers);
    }
    session(store, &format!("s-{slug}"), &task);
    link(store, item, task.id, MoveVia::Spawn);
    (item, store.task(task.id).unwrap())
}

fn wip_full(store: &Store) -> Vec<serde_json::Value> {
    store
        .events(EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "wip-full")
        .map(|event| event.data)
        .collect()
}

#[test]
fn the_bound_counts_active_work_and_leaves_out_waiting_tasks_and_analyzers() {
    let (mut store, config) = store();
    assert_eq!(store.in_progress_held().unwrap(), 0);

    let (_, working) = item_with_task(&mut store, &config, "working", &[started()]);
    assert_eq!(working.state, TaskState::Working);
    let (_, queued) = item_with_task(&mut store, &config, "queued", &[]);
    assert_eq!(queued.state, TaskState::Queued);
    let (_, review) = item_with_task(&mut store, &config, "review", &[started(), reviewed()]);
    assert_eq!(review.state, TaskState::InReview);
    let (_, done) = item_with_task(
        &mut store,
        &config,
        "done",
        &[started(), reviewed(), merged()],
    );
    assert_eq!(done.state, TaskState::Merged);
    let bare = plain(&mut store, "bare");
    let claim = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    store.move_backlog_item(bare, &claim).unwrap();
    assert_eq!(
        store.in_progress_held().unwrap(),
        5,
        "working, queued, in review, merged and a claim whose task is being spawned"
    );
    assert!(store.waiting_task_ids().unwrap().is_empty());

    store
        .set_session_idle("s-review", true, Actor::Tick)
        .unwrap();
    store.set_session_idle("s-done", true, Actor::Tick).unwrap();
    assert_eq!(store.in_progress_held().unwrap(), 3, "two idle ones wait");
    assert_eq!(
        store.waiting_task_ids().unwrap(),
        [review.id.0, done.id.0].into_iter().collect()
    );

    store
        .open_ask(
            &NewAsk {
                task_id: Some(working.id),
                session_id: Some("s-working".to_owned()),
                kind: AskKind::Question,
                question: "Which one?".to_owned(),
                options: Vec::new(),
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    assert_eq!(
        store.in_progress_held().unwrap(),
        3,
        "an open ask alone is no wait until the session is marked"
    );
    store
        .set_session_waiting("s-working", true, Actor::Tick)
        .unwrap();
    assert_eq!(store.in_progress_held().unwrap(), 2, "a dialog ask waits");

    store
        .set_session_idle("s-review", false, Actor::Tick)
        .unwrap();
    assert_eq!(store.in_progress_held().unwrap(), 3, "work resumed");

    let idea = plain(&mut store, "idea");
    let analyzer = task(&mut store, &config, "analyzer");
    store.set_task_epic(analyzer.id, idea, Actor::User).unwrap();
    link(&mut store, idea, analyzer.id, MoveVia::Analyze);
    assert_eq!(
        store.in_progress_held().unwrap(),
        3,
        "an item under analysis is in Analyze"
    );
}

#[test]
fn an_idle_mark_waits_only_in_working_review_or_merged() {
    let (mut store, config) = store();
    let (_, queued) = item_with_task(&mut store, &config, "queued", &[]);
    store
        .set_session_idle("s-queued", true, Actor::Tick)
        .unwrap();
    assert_eq!(queued.state, TaskState::Queued);
    assert!(store.waiting_task_ids().unwrap().is_empty());
    assert_eq!(store.in_progress_held().unwrap(), 1);
}

#[test]
fn an_analysis_claim_not_taken_yet_holds_no_place() {
    let (mut store, _) = store();
    store
        .set_column_limit(
            ColumnKey::InProgress,
            NonZeroU32::new(1).unwrap(),
            Actor::User,
        )
        .unwrap();
    let idea = plain(&mut store, "idea");
    store.claim_analysis(idea, 5, Actor::Tick).unwrap();
    assert_eq!(store.in_progress_held().unwrap(), 0);
}

#[test]
fn a_refused_claim_logs_one_wip_full_for_the_stretch() {
    let (mut store, config) = store();
    store
        .set_column_limit(
            ColumnKey::InProgress,
            NonZeroU32::new(1).unwrap(),
            Actor::User,
        )
        .unwrap();
    item_with_task(&mut store, &config, "busy", &[started()]);
    let go = |store: &mut Store, text: &str| {
        let id = plain(store, text);
        store
            .edit_backlog_item(
                id,
                &headwork_store::BacklogEdit {
                    go: Some(true),
                    ..headwork_store::BacklogEdit::default()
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
    };
    let a = go(&mut store, "A");
    let b = go(&mut store, "B");
    for id in [a, b] {
        assert!(matches!(
            store.claim_item(id, Actor::Tick).unwrap(),
            ItemClaim::Skipped(_)
        ));
    }
    let logged = wip_full(&store);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0]["column"], "in_progress");
    assert_eq!(logged[0]["count"], 1);
    assert_eq!(logged[0]["limit"], 1);
    assert_eq!(logged[0]["runner"], "item");
    assert_eq!(logged[0]["item"], serde_json::json!(a));

    store.note_wip_room(ColumnKey::InProgress).unwrap();
    store.claim_item(b, Actor::Tick).unwrap();
    assert_eq!(wip_full(&store).len(), 2, "a new stretch logs again");
}

#[test]
fn note_wip_full_dedupes_by_column_until_room_returns() {
    let (mut store, _) = store();
    let full = |column, item| WipFull {
        column,
        count: 5,
        limit: 5,
        runner: "epic",
        item: Some(item),
    };
    assert!(
        store
            .note_wip_full(Actor::Tick, &full(ColumnKey::NeedsYou, 1))
            .unwrap()
    );
    assert!(
        !store
            .note_wip_full(Actor::Tick, &full(ColumnKey::NeedsYou, 2))
            .unwrap()
    );
    assert!(
        store
            .note_wip_full(Actor::Tick, &full(ColumnKey::InProgress, 3))
            .unwrap(),
        "another column has its own stretch"
    );
    store.note_wip_room(ColumnKey::NeedsYou).unwrap();
    assert!(
        store
            .note_wip_full(Actor::Tick, &full(ColumnKey::NeedsYou, 4))
            .unwrap()
    );
    assert_eq!(wip_full(&store).len(), 3);
}

#[test]
fn the_sql_bound_and_the_rust_predicate_agree_on_edge_cases() {
    let (mut store, config) = store();
    let (_, tool) = item_with_task(&mut store, &config, "tool", &[started()]);
    let (_, ended) = item_with_task(&mut store, &config, "ended", &[started()]);
    let (_, queued) = item_with_task(&mut store, &config, "queued", &[]);
    let ask = |store: &mut Store, task: &Task, session: &str, kind| {
        store
            .open_ask(
                &NewAsk {
                    task_id: Some(task.id),
                    session_id: Some(session.to_owned()),
                    kind,
                    question: "Q".to_owned(),
                    options: Vec::new(),
                    header: None,
                },
                Actor::Hook,
            )
            .unwrap();
        store
            .set_session_waiting(session, true, Actor::Tick)
            .unwrap();
    };
    let agree = |store: &Store, waiting: usize| {
        assert_eq!(store.waiting_task_ids().unwrap().len(), waiting);
        assert_eq!(
            usize::try_from(store.in_progress_held().unwrap()).unwrap(),
            3 - waiting
        );
    };
    ask(&mut store, &tool, "s-tool", AskKind::Tool);
    agree(&store, 0);
    ask(&mut store, &ended, "s-ended", AskKind::Permission);
    store.session_ended("s-ended", Some(0)).unwrap();
    agree(&store, 1);
    ask(&mut store, &queued, "s-queued", AskKind::Question);
    agree(&store, 1);
    assert_eq!(queued.state, TaskState::Queued);
}

#[test]
fn a_working_task_whose_session_is_marked_idle_waits_in_the_bound_and_in_the_predicate() {
    let (mut store, config) = store();
    let (_, working) = item_with_task(&mut store, &config, "working", &[started()]);
    let (_, other) = item_with_task(&mut store, &config, "other", &[started()]);
    assert_eq!(working.state, TaskState::Working);
    assert_eq!(other.state, TaskState::Working);
    assert_eq!(store.in_progress_held().unwrap(), 2);
    assert!(store.waiting_task_ids().unwrap().is_empty());

    store
        .set_session_idle("s-working", true, Actor::Tick)
        .unwrap();
    assert_eq!(
        store.in_progress_held().unwrap(),
        1,
        "the marked task waits"
    );
    assert_eq!(
        store.waiting_task_ids().unwrap(),
        std::iter::once(working.id.0).collect(),
        "the predicate agrees with the bound"
    );

    store
        .set_session_idle("s-working", false, Actor::Hook)
        .unwrap();
    assert_eq!(
        store.in_progress_held().unwrap(),
        2,
        "a hook event takes the place back"
    );
    assert!(store.waiting_task_ids().unwrap().is_empty());
}
