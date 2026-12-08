//! Start holds in the store: a second task that plans a store migration or works on the same scene stays queued while
//! the first runs.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{BacklogActor, BacklogStatus, ItemKind, TaskHolds, parse};
use headwork_core::lifecycle::CleanupFacts;
use headwork_core::lifecycle::WorktreeEnd;
use headwork_core::{
    Actor, Config, PermissionMode, ProjectName, Refusal, Slug, TaskRequest, TaskState, Trigger,
};
use headwork_store::ItemShape;
use headwork_store::{EventFilter, NewTask, Store, StoreError, Task};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn create(store: &mut Store, config: &Config, slug: &str, holds: &TaskHolds) -> Task {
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
                holds: holds.clone(),
            },
            Actor::Orchestrator,
        )
        .unwrap()
}

#[test]
fn create_task_writes_the_holds_with_the_task() {
    let (mut store, config) = store();
    let first = create(
        &mut store,
        &config,
        "first",
        &TaskHolds::new(true, Some("cars")),
    );
    let by_migration = create(
        &mut store,
        &config,
        "migrating",
        &TaskHolds::new(true, None),
    );
    let by_scene = create(
        &mut store,
        &config,
        "scened",
        &TaskHolds::new(false, Some("cars")),
    );
    store.start_task(first.id, Actor::Tick).unwrap();
    assert_held(&mut store, &by_migration, &first);
    assert_held(&mut store, &by_scene, &first);
}

fn refusals(store: &Store, task: &Task) -> usize {
    store
        .events(EventFilter {
            task: Some(task.id),
            limit: 100,
        })
        .unwrap()
        .iter()
        .filter(|event| event.kind == "refused")
        .count()
}

fn close(store: &mut Store, task: &Task) {
    let clean = CleanupFacts {
        pane_gone: true,
        processes_gone: true,
        worktree: WorktreeEnd::Removed,
    };
    for trigger in [Trigger::Drop, Trigger::BeginClosing] {
        store
            .transition(task.id, &trigger, Actor::Orchestrator)
            .unwrap();
    }
    store
        .transition(task.id, &Trigger::Cleaned(clean), Actor::Tick)
        .unwrap();
}

fn assert_held(store: &mut Store, task: &Task, holder: &Task) {
    let refused = store.start_task(task.id, Actor::Tick).unwrap_err();
    let holder_of = if let StoreError::Refused {
        refusal: Refusal::Held(hold),
        ..
    } = &refused
    {
        Some(hold.holder.clone())
    } else {
        None
    };
    assert_eq!(holder_of, Some(holder.name.to_string()), "{refused}");
}

#[test]
fn a_second_migration_waits_for_the_first_to_close() {
    let (mut store, config) = store();
    let migration = TaskHolds::new(true, None);
    let first = create(&mut store, &config, "first", &migration);
    let second = create(&mut store, &config, "second", &migration);
    store.start_task(first.id, Actor::Tick).unwrap();
    for _ in 0..2 {
        assert_held(&mut store, &second, &first);
    }
    assert_eq!(refusals(&store, &second), 1, "the refusal is logged once");
    assert_eq!(store.task(second.id).unwrap().state, TaskState::Queued);
    close(&mut store, &first);
    store.start_task(second.id, Actor::Tick).unwrap();
    assert_eq!(store.task(second.id).unwrap().state, TaskState::Spawning);
}

#[test]
fn a_second_task_on_one_scene_waits_and_another_scene_does_not() {
    let (mut store, config) = store();
    let first = create(
        &mut store,
        &config,
        "first",
        &TaskHolds::new(false, Some("sand")),
    );
    let same = create(
        &mut store,
        &config,
        "same",
        &TaskHolds::new(false, Some("sand")),
    );
    let other = create(
        &mut store,
        &config,
        "other",
        &TaskHolds::new(false, Some("water")),
    );
    let plain = create(&mut store, &config, "plain", &TaskHolds::default());
    store.start_task(first.id, Actor::Tick).unwrap();
    assert_held(&mut store, &same, &first);
    store.start_task(other.id, Actor::Tick).unwrap();
    store.start_task(plain.id, Actor::Tick).unwrap();
    close(&mut store, &first);
    store.start_task(same.id, Actor::Tick).unwrap();
}

#[test]
fn a_planned_item_meets_the_hold_of_a_live_task() {
    let (mut store, config) = store();
    let first = create(
        &mut store,
        &config,
        "first",
        &TaskHolds::new(true, Some("sand")),
    );
    store.start_task(first.id, Actor::Tick).unwrap();
    let hold = store
        .item_hold("me-sim", &TaskHolds::new(false, Some("sand")), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        hold.holder, "me-sim-first",
        "the live task holds the planned item"
    );
    assert!(
        store
            .item_hold("me-sim", &TaskHolds::new(false, Some("water")), None)
            .unwrap()
            .is_none(),
        "another scene"
    );
    assert!(
        store
            .item_hold("other", &TaskHolds::new(true, None), None)
            .unwrap()
            .is_none(),
        "another project"
    );
}

fn epic(store: &mut Store, text: &str) -> i64 {
    let mut draft = parse(&format!(
        "## me-sim

- [ ] {text}
"
    ))
    .items
    .remove(0);
    draft.status = BacklogStatus::Backlog;
    store
        .add_backlog_item_shaped(
            &draft,
            Actor::Orchestrator,
            BacklogActor::Orchestrator,
            None,
            &ItemShape {
                kind: Some(ItemKind::Epic),
                ..ItemShape::default()
            },
        )
        .unwrap()
        .id
}

#[test]
fn children_of_one_integration_epic_do_not_hold_each_other_but_other_epics_do() {
    let (mut store, config) = store();
    let migration = TaskHolds::new(true, None);
    let (one, two) = (epic(&mut store, "Epic one"), epic(&mut store, "Epic two"));
    let first = create(&mut store, &config, "first", &migration);
    let sibling = create(&mut store, &config, "sibling", &migration);
    let stranger = create(&mut store, &config, "stranger", &migration);
    store
        .record_task_base(first.id, one, "epic-one", None)
        .unwrap();
    store
        .record_task_base(sibling.id, one, "epic-one", None)
        .unwrap();
    store
        .record_task_base(stranger.id, two, "epic-two", None)
        .unwrap();
    store.start_task(first.id, Actor::Tick).unwrap();
    store.start_task(sibling.id, Actor::Tick).unwrap();
    assert_held(&mut store, &stranger, &first);
}

#[test]
fn item_touches_round_trip_and_the_shadow_would_hold_logs_once() {
    let (mut store, _config) = store();
    let item = epic(&mut store, "touch the store");
    assert!(store.item_touches(item).unwrap().is_empty(), "none planned");
    let touches = vec!["crates/store/**".to_owned()];
    store.set_item_touches(item, &touches).unwrap();
    assert_eq!(store.item_touches(item).unwrap(), touches, "stored");
    assert!(
        store
            .log_item_would_hold(
                Actor::Tick,
                item,
                "me-sim-first",
                "crates/store/**",
                "crates/store/src/a.rs"
            )
            .unwrap(),
        "first log"
    );
    assert!(
        !store
            .log_item_would_hold(
                Actor::Tick,
                item,
                "me-sim-first",
                "crates/store/**",
                "crates/store/src/a.rs"
            )
            .unwrap(),
        "the same would-hold is not logged again"
    );
    store.set_item_touches(item, &[]).unwrap();
    assert!(store.item_touches(item).unwrap().is_empty(), "cleared");
}
