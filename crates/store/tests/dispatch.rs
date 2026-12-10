//! The dispatch pause in the store: the migration, the switch, the start guard and the admission guard.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::TaskHolds;
use headwork_core::{
    Actor, Config, DispatchGate, PermissionMode, ProjectName, Refusal, Slug, TaskRequest,
    TaskShape, TaskState,
};
use headwork_store::{
    Dispatch, DispatchChange, MIGRATIONS, NewTask, Store, StoreError, Task, TaskId, migrate,
};
use rusqlite::Connection;

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn new_task(slug: &str, shape: TaskShape<TaskId>) -> NewTask {
    NewTask {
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
        shape,
        holds: TaskHolds::default(),
    }
}

fn create(store: &mut Store, config: &Config, slug: &str, shape: TaskShape<TaskId>) -> Task {
    store
        .create_task(config, &new_task(slug, shape), Actor::User)
        .unwrap()
}

fn count(store: &Store, kind: &str) -> usize {
    store.events_of_kind_after(kind, 0, 100).unwrap().len()
}

#[test]
fn migration_0057_adds_the_pause_columns_to_a_0056_database() {
    let mut conn = Connection::open_in_memory().unwrap();
    for sql in &MIGRATIONS[..56] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", 56).unwrap();
    assert_eq!(
        migrate(&mut conn).unwrap(),
        i64::try_from(MIGRATIONS.len()).unwrap()
    );
    let paused: (Option<String>, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT dispatch_paused_at, dispatch_paused_by, dispatch_pause_note FROM machine WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(paused, (None, None, None), "running after the migration");
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('tasks')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        columns.contains(&"dispatch_override".to_owned()),
        "{columns:?}"
    );
}

#[test]
fn pausing_twice_keeps_since_and_updates_the_note() {
    let (mut store, _config) = store();
    assert_eq!(store.dispatch().unwrap(), Dispatch::Running);
    assert_eq!(
        store
            .pause_dispatch(Some("deploy freeze"), Actor::User)
            .unwrap(),
        DispatchChange::Changed
    );
    let Dispatch::Paused { since, by, note } = store.dispatch().unwrap() else {
        panic!("not paused");
    };
    assert_eq!(
        (by.as_str(), note.as_deref()),
        ("user", Some("deploy freeze"))
    );
    assert_eq!(
        store
            .pause_dispatch(Some("still frozen"), Actor::User)
            .unwrap(),
        DispatchChange::NoteUpdated
    );
    let Dispatch::Paused {
        since: again,
        note: renewed,
        ..
    } = store.dispatch().unwrap()
    else {
        panic!("not paused");
    };
    assert_eq!(again, since, "since is kept");
    assert_eq!(renewed.as_deref(), Some("still frozen"));
    assert_eq!(count(&store, "dispatch-paused"), 2, "each pause is logged");
}

#[test]
fn resuming_a_running_dispatch_is_a_no_op_and_logs_nothing() {
    let (mut store, _config) = store();
    assert_eq!(
        store.resume_dispatch(Actor::User).unwrap(),
        DispatchChange::Unchanged
    );
    assert_eq!(count(&store, "dispatch-resumed"), 0);
    store.pause_dispatch(None, Actor::User).unwrap();
    assert_eq!(
        store.resume_dispatch(Actor::User).unwrap(),
        DispatchChange::Changed
    );
    assert_eq!(store.dispatch().unwrap(), Dispatch::Running);
    assert_eq!(count(&store, "dispatch-resumed"), 1, "logged once");
}

#[test]
fn a_pause_refuses_a_top_level_task_and_allows_a_part_of_a_live_lead() {
    let (mut store, config) = store();
    let lead = create(&mut store, &config, "lead", TaskShape::Lead);
    store.pause_dispatch(None, Actor::User).unwrap();
    let refused = store
        .create_task(&config, &new_task("fresh", TaskShape::Plain), Actor::User)
        .unwrap_err();
    assert!(
        matches!(
            refused,
            StoreError::NotAdmitted(headwork_core::AdmissionRefusal::DispatchPaused)
        ),
        "{refused:?}"
    );
    let part = create(
        &mut store,
        &config,
        "part",
        TaskShape::Part { parent: lead.id },
    );
    assert_eq!(part.state, TaskState::Queued);
}

#[test]
fn a_queued_task_waits_for_the_resume_and_then_starts() {
    let (mut store, config) = store();
    let waiting = create(&mut store, &config, "waiting", TaskShape::Plain);
    store.pause_dispatch(None, Actor::User).unwrap();
    let refusal = store.start_task(waiting.id, Actor::Tick).unwrap_err();
    assert!(
        matches!(
            refusal,
            StoreError::Refused {
                refusal: Refusal::DispatchPaused,
                ..
            }
        ),
        "{refusal:?}"
    );
    assert_eq!(store.task(waiting.id).unwrap().state, TaskState::Queued);
    store.resume_dispatch(Actor::User).unwrap();
    store.start_task(waiting.id, Actor::Tick).unwrap();
    assert_eq!(store.task(waiting.id).unwrap().state, TaskState::Spawning);
}

#[test]
fn the_refusal_is_logged_once_per_task_while_it_repeats() {
    let (mut store, config) = store();
    let waiting = create(&mut store, &config, "waiting", TaskShape::Plain);
    store.pause_dispatch(None, Actor::User).unwrap();
    for _ in 0..3 {
        store.start_task(waiting.id, Actor::Tick).unwrap_err();
    }
    assert_eq!(count(&store, "refused"), 1, "one refusal is logged");
}

#[test]
fn an_override_creates_and_starts_one_task_and_the_pause_stays() {
    let (mut store, config) = store();
    let queued = create(&mut store, &config, "queued", TaskShape::Plain);
    store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    store.allow_despite_pause();
    let chosen = create(&mut store, &config, "chosen", TaskShape::Plain);
    assert_eq!(count(&store, "dispatch-override"), 1);
    store.start_task(chosen.id, Actor::User).unwrap();
    assert!(
        store.start_task(queued.id, Actor::User).is_err(),
        "the other task waits"
    );
    assert!(
        matches!(store.dispatch().unwrap(), Dispatch::Paused { .. }),
        "the pause stays"
    );
}

#[test]
fn the_gate_enum_lets_everything_but_paused_start() {
    assert!(DispatchGate::Open.lets_start());
    assert!(DispatchGate::PausedButPart.lets_start());
    assert!(DispatchGate::Overridden.lets_start());
    assert!(!DispatchGate::Paused.lets_start());
    let (store, _config) = store();
    assert_eq!(store.dispatch_waiting().unwrap().queued, 0);
}

#[test]
fn a_part_starts_while_its_lead_is_live_and_waits_once_the_lead_is_over() {
    let path = std::env::temp_dir().join(format!("dispatch-part-{}.db", std::process::id()));
    std::fs::remove_file(&path).ok();
    let (_, config) = store();
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config).unwrap();
    let lead = create(&mut store, &config, "lead", TaskShape::Lead);
    let first = create(
        &mut store,
        &config,
        "first",
        TaskShape::Part { parent: lead.id },
    );
    let second = create(
        &mut store,
        &config,
        "second",
        TaskShape::Part { parent: lead.id },
    );
    store.pause_dispatch(None, Actor::User).unwrap();
    store.start_task(first.id, Actor::Tick).unwrap();
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE tasks SET state = 'closed' WHERE id = ?1",
            [lead.id.0],
        )
        .unwrap();
    let refusal = store.start_task(second.id, Actor::Tick).unwrap_err();
    assert!(
        matches!(
            refusal,
            StoreError::Refused {
                refusal: Refusal::DispatchPaused,
                ..
            }
        ),
        "{refusal:?}"
    );
}

#[test]
fn a_pause_keeps_the_machine_modes_own_refusal() {
    let (mut store, config) = store();
    let waiting = create(&mut store, &config, "waiting", TaskShape::Plain);
    store.pause_dispatch(None, Actor::User).unwrap();
    store
        .set_machine_mode(headwork_core::MachineMode::Parked, Actor::User)
        .unwrap();
    let refusal = store.start_task(waiting.id, Actor::Tick).unwrap_err();
    assert!(
        matches!(
            refusal,
            StoreError::Refused {
                refusal: Refusal::MachineMode(headwork_core::MachineMode::Parked),
                ..
            }
        ),
        "{refusal:?}"
    );
}

#[test]
fn a_resume_clears_the_override_of_a_task_that_never_started() {
    let (mut store, config) = store();
    store.pause_dispatch(None, Actor::User).unwrap();
    store.allow_despite_pause();
    let chosen = create(&mut store, &config, "chosen", TaskShape::Plain);
    store.resume_dispatch(Actor::User).unwrap();
    store.pause_dispatch(None, Actor::User).unwrap();
    assert!(
        store.start_task(chosen.id, Actor::User).is_err(),
        "the old override is gone"
    );
}
