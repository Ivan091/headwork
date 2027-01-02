//! The store against in-memory and on-disk databases, with the config fixtures.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork_core::config::ParkPolicy;
use headwork_core::lifecycle::{CleanupFacts, MergePolicy, MergeSource, SessionFacts, WorktreeEnd};
use headwork_core::process::ProcessIdentity;
use headwork_core::wait::{PrRef, WaitedOn};
use headwork_core::{
    Actor, AdmissionRefusal, AskKind, AskState, Config, Effort, JobMove, JobState, MachineMode,
    Model, ParkCause, PermissionMode, PlaceKind, ProjectName, RecapKind, Refusal, Role,
    SessionState, Slug, TaskRequest, TaskState, Trigger,
};
use headwork_store::testing::{count_only_store, newest_migration, store_before};
use headwork_store::{
    BACKUP_DIR, Backup, EventFilter, FABLE_ALLOW, Launched, MIGRATIONS, Migrate, NewAsk, NewJob,
    NewPr, NewRecap, NewSession, NewTask, Place, PrSeen, Store, StoreError, SupersedeReason, Task,
    TaskId, TooNew,
};

fn config() -> Config {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap()
}

fn store() -> (Store, Config) {
    let config = config();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn request(project: &str, slug: &str, kind: &str) -> NewTask {
    NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new(project).unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: kind.to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: format!("briefs/{project}-{slug}.md"),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: headwork_core::TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    }
}

fn create(store: &mut Store, config: &Config, project: &str, slug: &str) -> Task {
    store
        .create_task(config, &request(project, slug, "scene"), Actor::User)
        .unwrap()
}

const LIVE: SessionFacts = SessionFacts {
    session_matches: true,
    launcher_alive: true,
};

#[test]
fn migrations_bring_a_new_database_to_the_latest_version() {
    let store = Store::open_in_memory().unwrap();
    let latest = i64::try_from(MIGRATIONS.len()).unwrap();
    assert_eq!(store.schema_version().unwrap(), latest, "fully migrated");
    assert_eq!(
        store.machine_mode().unwrap(),
        MachineMode::Normal,
        "machine starts normal"
    );
}

#[test]
fn reopening_keeps_data_and_newer_schemas_are_refused() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let config = config();
    {
        let mut store = Store::open(&path).unwrap();
        store.sync_projects(&config).unwrap();
        create(&mut store, &config, "me-sim", "sand-cascade");
    }
    let store = Store::open(&path).unwrap();
    assert!(
        store.find_task("me-sim-sand-cascade").unwrap().is_some(),
        "task survives a reopen"
    );
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);
    let error = Store::open(&path).unwrap_err();
    assert!(
        matches!(error, StoreError::SchemaTooNew { found: 99, .. }),
        "{error}"
    );
}

#[test]
fn a_tasks_claude_is_read_from_a_store_of_an_older_or_newer_build() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let latest = MIGRATIONS.last().unwrap().name;
    old_store(&path, latest);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    conn.execute_batch(
        "INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
             VALUES (1, 'demo', 'a', 'task', 'working', 'haiku', 'b.md', 't', 't');
         INSERT INTO sessions (id, task_id, role, rc_name, runtime, host, state, started_at, claude_pid, claude_image,
                 claude_started, pids_at)
             VALUES ('s', 1, 'worker', 'a', 'pane', 'zellij', 'live', 't', 42, 'claude', 7, 9);",
    )
    .unwrap();
    assert!(
        matches!(
            Store::open_read_only(&path),
            Err(StoreError::SchemaBehind { .. })
        ),
        "behind"
    );
    let read = || Store::task_claude_at(&path, TaskId(1)).unwrap().unwrap();
    let found = read();
    assert_eq!((found.pid, found.recorded_at), (42, Some(9)), "behind");
    assert_eq!(found.identity.unwrap().started, 7, "identity");
    assert!(
        Store::task_claude_at(&path, TaskId(2)).unwrap().is_none(),
        "no session"
    );
    conn.pragma_update(None, "user_version", 9999).unwrap();
    assert!(
        matches!(
            Store::open_read_only(&path),
            Err(StoreError::SchemaTooNew { .. })
        ),
        "ahead"
    );
    assert_eq!(read().pid, 42, "ahead");
}

fn old_store(path: &Path, before: &str) -> i64 {
    let mut conn = rusqlite::Connection::open(path).unwrap();
    let version = store_before(&mut conn, before);
    conn.execute_batch(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('me-sim', 'S:/m', 'h')",
    )
    .unwrap();
    version
}

#[test]
fn opening_an_older_store_copies_it_before_migrating() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let from = old_store(&path, newest_migration());
    let store = Store::open(&path).unwrap();
    let backup = store.backup().cloned();
    assert!(
        matches!(backup, Some(Backup::Made { .. })),
        "a copy is made: {backup:?}"
    );
    let Some(Backup::Made {
        path: copy,
        from: copied,
        to,
    }) = backup
    else {
        return;
    };
    assert_eq!(copied, from, "the old version is copied");
    assert_eq!(to, store.schema_version().unwrap(), "the store is migrated");
    assert_eq!(
        copy.parent(),
        Some(dir.path().join(BACKUP_DIR).as_path()),
        "beside the store"
    );
    let conn = rusqlite::Connection::open(&copy).unwrap();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(
        version, copied,
        "the copy holds the schema before the migration"
    );
    let projects: i64 = conn
        .query_row("SELECT count(*) FROM projects", [], |row| row.get(0))
        .unwrap();
    assert_eq!(projects, 1, "the copy holds the data");
    drop(store);
    let reopened = Store::open(&path).unwrap();
    assert_eq!(
        reopened.backup(),
        None,
        "a current store is not copied again"
    );
}

#[test]
fn a_new_store_is_not_copied() {
    let dir = common::tempdir();
    let store = Store::open(&dir.path().join("state.db")).unwrap();
    assert_eq!(store.backup(), None, "nothing to copy");
    assert!(!dir.path().join(BACKUP_DIR).exists(), "no backup folder");
}

#[test]
fn a_failed_copy_does_not_stop_the_migration() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, newest_migration());
    std::fs::write(dir.path().join(BACKUP_DIR), "a file where the folder goes").unwrap();
    let store = Store::open(&path).unwrap();
    assert!(
        matches!(store.backup(), Some(Backup::Failed { .. })),
        "the failure is told: {:?}",
        store.backup()
    );
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(MIGRATIONS.len()).unwrap(),
        "the store is migrated anyway"
    );
}

#[test]
fn migration_9_renames_root_and_child_in_a_store_that_holds_them() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        store_before(&mut conn, "0009_orchestrator");
        conn.execute_batch(
            "INSERT INTO projects (name, main_path, config_hash) VALUES ('me-sim', 'S:/m', 'h');
             INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                 VALUES (1, 'me-sim', 'sand', 'scene', 'working', 'opus', 'b.md', 't', 't');
             INSERT INTO sessions (id, task_id, role, rc_name, runtime, host, state, started_at, host_pane, dir)
                 VALUES ('r', NULL, 'root', 'root', 'pane', 'zellij', 'live', 't', NULL, 'S:/Code'),
                        ('c', 1, 'child', 'me-sim-sand', 'pane', 'zellij', 'live', 't', 'p1', NULL);
             INSERT INTO asks (task_id, session_id, kind, question, options, state, created_at)
                 VALUES (1, 'c', 'question', 'q', '[]', 'open', 't');
             INSERT INTO screen_samples (session_id, hash, at) VALUES ('c', 'x', 't');
             INSERT INTO parks (id, started_at, deadline, root_session) VALUES (1, 't', 't', 'r');
             INSERT INTO events (at, actor, task_id, session_id, type, data) VALUES
                 ('t', 'root', NULL, 'r', 'park-root', '{\"session\": \"r\"}'),
                 ('t', 'hook', 1, 'c', 'would-deny', '{\"rule\": \"child-edit-outside\"}'),
                 ('t', 'user', NULL, NULL, 'rule-test', '{\"role\": \"root\", \"result\": {\"rule\": \"root-git\"}}'),
                 ('t', 'child', 1, 'c', 'note', 'not json');",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    let latest = i64::try_from(MIGRATIONS.len()).unwrap();
    assert_eq!(store.schema_version().unwrap(), latest, "migrated");
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let strings = |sql: &str| -> Vec<String> {
        let mut statement = conn.prepare(sql).unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        strings(
            "SELECT role || ' ' || coalesce(host_pane, '-') || ' ' || coalesce(dir, '-') FROM sessions ORDER BY id"
        ),
        ["worker p1 -", "worker - S:/Code"],
        "roles renamed, other columns kept"
    );
    assert_eq!(
        strings("SELECT actor || ' ' || type || ' ' || data FROM events ORDER BY id"),
        [
            "user park-orchestrator {\"session\": \"r\"}",
            "hook would-deny {\"rule\":\"worker-edit-outside\"}",
            "user rule-test {\"role\":\"worker\",\"result\":{\"rule\":\"orchestrator-git\"}}",
            "worker note not json",
        ],
        "events renamed"
    );
    assert!(
        strings("SELECT \"table\" FROM pragma_foreign_key_check").is_empty(),
        "asks and screen samples still point at their sessions"
    );
}

#[test]
fn migration_10_ends_the_sessions_and_jobs_of_closed_tasks() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        store_before(&mut conn, "0010_closed_task_rows");
        conn.execute_batch(
            "INSERT INTO projects (name, main_path, config_hash) VALUES ('me-sim', 'S:/m', 'h');
             INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                 VALUES (1, 'me-sim', 'old', 'scene', 'closed', 'opus', 'b.md', 't', 't'),
                        (2, 'me-sim', 'new', 'scene', 'working', 'opus', 'b.md', 't', 't');
             INSERT INTO sessions (id, task_id, role, rc_name, runtime, host, state, started_at)
                 VALUES ('a', 1, 'worker', 'me-sim-old', 'pane', 'zellij', 'live', 't'),
                        ('b', 2, 'worker', 'me-sim-new', 'pane', 'zellij', 'live', 't');
             INSERT INTO jobs (id, task_id, project, label, park_policy, argv, cwd, state, log_path, started_at)
                 VALUES (1, 1, 'me-sim', 'old run', 'rerun', '[]', '.', 'parked', 'l', 't'),
                        (2, 2, 'me-sim', 'new run', 'rerun', '[]', '.', 'running', 'l', 't');",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    let latest = i64::try_from(MIGRATIONS.len()).unwrap();
    assert_eq!(store.schema_version().unwrap(), latest, "migrated");
    let state = |id: &str| store.session(id).unwrap().unwrap().0.state;
    assert_eq!(state("a"), SessionState::Ended, "the closed task's session");
    assert_eq!(state("b"), SessionState::Live, "a working task's session");
    assert_eq!(
        store.job(1).unwrap().unwrap().state,
        JobState::Done,
        "the closed task's job"
    );
    assert_eq!(
        store.job(2).unwrap().unwrap().state,
        JobState::Running,
        "a working task's job"
    );
}

#[test]
fn projects_sync_and_disable_when_removed() {
    let (mut store, mut config) = store();
    let names: Vec<_> = store
        .projects()
        .unwrap()
        .into_iter()
        .map(|p| p.name.to_string())
        .collect();
    assert_eq!(names, ["me-sim", "me-studio", "work-service"], "all synced");
    config
        .projects
        .remove(&ProjectName::new("me-studio").unwrap());
    store.sync_projects(&config).unwrap();
    let studio = store
        .projects()
        .unwrap()
        .into_iter()
        .find(|p| p.name.as_str() == "me-studio")
        .unwrap();
    assert!(!studio.enabled, "removed project is disabled");
}

#[test]
fn creating_tasks_checks_admission() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand-cascade");
    assert_eq!(task.state, TaskState::Queued, "new tasks queue");
    assert_eq!(task.model, Model::Sonnet, "default model");
    assert_eq!(task.name.to_string(), "me-sim-sand-cascade", "name");

    let again = store.create_task(
        &config,
        &request("me-sim", "sand-cascade", "scene"),
        Actor::User,
    );
    assert!(
        matches!(
            again,
            Err(StoreError::NotAdmitted(AdmissionRefusal::NameTaken { .. }))
        ),
        "name taken"
    );

    let training = store.create_task(
        &config,
        &request("me-sim", "train", "car-training"),
        Actor::User,
    );
    assert!(
        matches!(
            training,
            Err(StoreError::NotAdmitted(AdmissionRefusal::MainOnlyKind(_)))
        ),
        "main-only"
    );

    let unknown = store.create_task(&config, &request("nope", "x", "fix"), Actor::User);
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotAdmitted(AdmissionRefusal::UnknownProject(_)))
        ),
        "unknown"
    );
}

#[test]
fn a_closed_task_frees_its_name() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    let clean = CleanupFacts {
        pane_gone: true,
        processes_gone: true,
        worktree: WorktreeEnd::Removed,
    };
    for trigger in [Trigger::Drop, Trigger::BeginClosing] {
        store.transition(task.id, &trigger, Actor::User).unwrap();
    }
    let while_closing =
        store.create_task(&config, &request("me-sim", "sand", "scene"), Actor::User);
    assert!(
        while_closing.is_err(),
        "a closing task still holds its name"
    );
    store
        .transition(task.id, &Trigger::Cleaned(clean), Actor::Tick)
        .unwrap();
    let again = create(&mut store, &config, "me-sim", "sand");
    assert_ne!(again.id, task.id, "a new task with the same name");
    assert_eq!(
        store.find_task("me-sim-sand").unwrap().unwrap().id,
        again.id,
        "the live one is found first"
    );
}

#[test]
fn main_only_kinds_run_one_at_a_time() {
    let (mut store, config) = store();
    let mut training = request("me-sim", "train-a", "car-training");
    training.request.in_main = true;
    let first = store.create_task(&config, &training, Actor::User).unwrap();
    training.request.slug = Slug::new("train-b").unwrap();
    let second = store.create_task(&config, &training, Actor::User).unwrap();
    store.start_task(first.id, Actor::Tick).unwrap();
    let refused = store.start_task(second.id, Actor::Tick).unwrap_err();
    assert!(
        matches!(
            refused,
            StoreError::Refused {
                refusal: Refusal::MainOnlyKindBusy,
                ..
            }
        ),
        "{refused}"
    );
}

#[test]
fn dependencies_wait_for_the_merge() {
    let (mut store, config) = store();
    let engine = create(&mut store, &config, "me-sim", "engine");
    let mut scene = request("me-sim", "scene", "scene");
    scene.depends_on = Some(engine.id);
    let scene = store.create_task(&config, &scene, Actor::User).unwrap();
    let refused = store.start_task(scene.id, Actor::Tick).unwrap_err();
    assert!(
        matches!(
            refused,
            StoreError::Refused {
                refusal: Refusal::DependencyNotMerged,
                ..
            }
        ),
        "{refused}"
    );

    store.start_task(engine.id, Actor::Tick).unwrap();
    let merged = Trigger::Merged {
        source: MergeSource::GitHost,
        policy: MergePolicy::Deliver,
    };
    for trigger in [
        Trigger::SessionStarted(LIVE),
        Trigger::ReviewOpened { repo_allowed: true },
        merged,
    ] {
        store.transition(engine.id, &trigger, Actor::Tick).unwrap();
    }
    assert!(
        store.start_task(scene.id, Actor::Tick).is_ok(),
        "starts after the merge"
    );
}

#[test]
fn fable_waits_for_the_users_approval() {
    let (mut store, config) = store();
    let mut fable = request("me-sim", "deep", "scene");
    fable.request.model = Some(Model::Fable);
    let task = store.create_task(&config, &fable, Actor::User).unwrap();
    let ask = task.fable_ask.unwrap();
    let board = store.board(false).unwrap();
    let pending = &board.tasks.first().unwrap().asks;
    assert_eq!(pending.len(), 1, "the approval is on the board");
    assert_eq!(
        pending.first().unwrap().state,
        AskState::Pending,
        "pending until put to the user"
    );

    let refused = store.start_task(task.id, Actor::Tick).unwrap_err();
    assert!(
        matches!(
            refused,
            StoreError::Refused {
                refusal: Refusal::FableNotAllowed,
                ..
            }
        ),
        "{refused}"
    );
    store.answer_ask(ask, FABLE_ALLOW, Actor::Hook).unwrap();
    assert!(
        store.start_task(task.id, Actor::Tick).is_ok(),
        "starts once allowed"
    );
}

#[test]
fn clearing_keep_logs_once_and_leaves_a_plain_task_alone() {
    let (mut store, config) = store();
    let mut kept = request("me-sim", "workshop", "scene");
    kept.request.keep = true;
    let task = store.create_task(&config, &kept, Actor::User).unwrap();
    assert!(store.task(task.id).unwrap().keep, "created standing");
    assert!(
        store.clear_task_keep(task.id, "cli", Actor::User).unwrap(),
        "the first clear reports it was set"
    );
    assert!(!store.task(task.id).unwrap().keep, "keep is cleared");
    assert!(
        !store.clear_task_keep(task.id, "tab", Actor::User).unwrap(),
        "a second clear changes nothing"
    );
    let cleared: Vec<_> = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == headwork_store::EVENT_KEEP_CLEARED)
        .collect();
    assert_eq!(cleared.len(), 1, "one keep-cleared event");
    let event = cleared.first().unwrap();
    assert_eq!(event.actor, Actor::User, "the user cleared it");
    assert_eq!(event.data["via"], "cli", "how it was released");
    assert!(
        matches!(
            store.clear_task_keep(TaskId(9999), "cli", Actor::User),
            Err(StoreError::UnknownTask(9999))
        ),
        "an unknown task is an error"
    );
}

#[test]
fn refusals_and_transitions_are_logged() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    assert!(
        store
            .transition(task.id, &Trigger::AskOpened, Actor::Hook)
            .is_err(),
        "queued cannot ask"
    );
    store.start_task(task.id, Actor::Tick).unwrap();
    let events = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap();
    let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["task-created", "refused", "transition"],
        "the task's history in order"
    );
    let refused = events.get(1).unwrap();
    assert_eq!(refused.actor, Actor::Hook, "actor recorded");
    assert_eq!(refused.data["trigger"], "ask-opened", "trigger recorded");
    assert_eq!(
        refused.task.as_deref(),
        Some("me-sim-sand"),
        "task name joined"
    );
    let last = store
        .events(EventFilter {
            task: None,
            limit: 1,
        })
        .unwrap();
    assert_eq!(last.len(), 1, "limit keeps the newest");
    assert_eq!(
        last.first().unwrap().data["to"],
        "spawning",
        "newest is the start"
    );
}

#[test]
fn board_shows_sessions_asks_and_states() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    create(&mut store, &config, "me-studio", "charts");
    store.start_task(task.id, Actor::Tick).unwrap();
    let session = NewSession {
        id: "0b6c1d2e-0000-4000-8000-000000000001".to_owned(),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: "me-sim-sand".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: Some("ws-1".to_owned()),
        host_surface: Some("surface:7".to_owned()),
    };
    store.record_session(&session, Actor::Tick).unwrap();
    store
        .set_session_state(&session.id, SessionState::Live, Actor::Hook)
        .unwrap();
    store
        .transition(task.id, &Trigger::SessionStarted(LIVE), Actor::Hook)
        .unwrap();
    let ask = NewAsk {
        task_id: Some(task.id),
        session_id: Some(session.id.clone()),
        kind: AskKind::Review,
        question: "Ship the sand render?".to_owned(),
        options: vec!["Good, ship it".to_owned(), "Drop it".to_owned()],
        header: None,
    };
    store.open_ask(&ask, Actor::Hook).unwrap();
    store
        .transition(task.id, &Trigger::AskOpened, Actor::Hook)
        .unwrap();

    let board = store.board(false).unwrap();
    assert_eq!(board.machine, MachineMode::Normal, "mode");
    assert_eq!(board.live_workers, 1, "one session takes a slot");
    assert_eq!(board.tasks.len(), 2, "both tasks");
    let sand = board
        .tasks
        .iter()
        .find(|t| t.task.name.to_string() == "me-sim-sand")
        .unwrap();
    assert_eq!(sand.task.state, TaskState::NeedsUser, "waiting on the user");
    assert_eq!(
        sand.session.as_ref().unwrap().state,
        SessionState::Live,
        "session live"
    );
    assert_eq!(sand.asks.first().unwrap().options.len(), 2, "ask options");
    let json = serde_json::to_value(&board).unwrap();
    assert_eq!(
        json["tasks"][0]["name"], "me-sim-sand",
        "JSON names tasks by their full name"
    );
}

#[test]
fn a_closing_task_whose_session_ended_frees_its_slot() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    store.start_task(task.id, Actor::Tick).unwrap();
    let session = NewSession {
        id: "0b6c1d2e-0000-4000-8000-0000000000f1".to_owned(),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: "me-sim-sand".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: Some("ws-1".to_owned()),
        host_surface: Some("surface:7".to_owned()),
    };
    store.record_session(&session, Actor::Tick).unwrap();
    store
        .set_session_state(&session.id, SessionState::Live, Actor::Hook)
        .unwrap();
    store
        .transition(task.id, &Trigger::SessionStarted(LIVE), Actor::Hook)
        .unwrap();
    store
        .transition(task.id, &Trigger::Drop, Actor::User)
        .unwrap();
    store
        .transition(task.id, &Trigger::BeginClosing, Actor::User)
        .unwrap();
    assert_eq!(
        store.board(false).unwrap().live_workers,
        1,
        "closing with its session live holds the slot"
    );
    store
        .set_session_state(&session.id, SessionState::Ended, Actor::Hook)
        .unwrap();
    assert_eq!(
        store.board(false).unwrap().live_workers,
        0,
        "closing with its session ended frees the slot"
    );
}

#[test]
fn parking_blocks_new_tasks() {
    let (mut store, config) = store();
    store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    let refused = store.create_task(&config, &request("me-sim", "late", "scene"), Actor::User);
    assert!(
        matches!(
            refused,
            Err(StoreError::NotAdmitted(AdmissionRefusal::MachineMode(
                MachineMode::Parking
            )))
        ),
        "parking refuses spawns"
    );
}

#[test]
fn launcher_records_place_pids_exit_and_worktree() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    store.start_task(task.id, Actor::Tick).unwrap();
    let id = "0b6c1d2e-0000-4000-8000-000000000002";
    let session = NewSession {
        id: id.to_owned(),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: "me-sim-sand".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    store.record_session(&session, Actor::User).unwrap();
    store
        .set_session_place(
            id,
            &Place {
                workspace: "ws-1",
                surface: "surf-1",
                pane: Some("pane-1"),
                kind: Some(PlaceKind::Pane),
            },
            Actor::User,
        )
        .unwrap();
    store.session_launched(id, 100, 101, "job").unwrap();
    let (row, owner) = store.session(id).unwrap().unwrap();
    assert_eq!(owner, Some(task.id), "the session's task");
    assert_eq!(row.state, SessionState::Live, "live once launched");
    assert_eq!(
        (row.launcher_pid, row.claude_pid),
        (Some(100), Some(101)),
        "pids"
    );
    assert_eq!(row.host_surface.as_deref(), Some("surf-1"), "surface");
    assert_eq!(
        store.live_sessions_with_event("build").unwrap(),
        vec![("me-sim-sand".to_owned(), None)],
        "a live session without a build event"
    );
    for stamp in ["1:1", "2:2"] {
        store
            .append_event(
                Actor::Worker,
                Some(task.id),
                Some(id),
                "build",
                &serde_json::json!({ "stamp": stamp }),
            )
            .unwrap();
    }
    assert_eq!(
        store.live_sessions_with_event("build").unwrap(),
        vec![(
            "me-sim-sand".to_owned(),
            Some(serde_json::json!({ "stamp": "2:2" }))
        )],
        "the newest build event"
    );

    store.session_ended(id, Some(3)).unwrap();
    assert!(
        store.live_sessions_with_event("build").unwrap().is_empty(),
        "ended sessions are not live"
    );
    let row = store.session_of(task.id).unwrap().unwrap();
    assert_eq!(row.state, SessionState::Ended, "ended");
    assert_eq!(row.exit_code, Some(3), "exit code");

    store
        .record_worktree(task.id, "S:/w/sand", "sand", Actor::User)
        .unwrap();
    store
        .set_worktree_state(task.id, "removed", Actor::User)
        .unwrap();
    let worktree = store.worktree_of(task.id).unwrap().unwrap();
    assert_eq!(
        (worktree.path.as_str(), worktree.state.as_str()),
        ("S:/w/sand", "removed"),
        "worktree"
    );
    let kinds: Vec<String> = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    for kind in [
        "session-placed",
        "launched",
        "exited",
        "worktree-recorded",
        "worktree-state",
    ] {
        assert!(kinds.iter().any(|k| k == kind), "{kind} logged");
    }
}

#[test]
fn an_ended_session_carries_its_tasks_folders() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    store.start_task(task.id, Actor::Tick).unwrap();
    let id = "0b6c1d2e-0000-4000-8000-000000000003";
    let session = NewSession {
        id: id.to_owned(),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: "me-sim-sand".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    store.record_session(&session, Actor::User).unwrap();
    store
        .record_worktree(task.id, "S:/w/sand", "sand", Actor::User)
        .unwrap();
    store.session_launched(id, 100, 101, "job").unwrap();
    store.session_ended(id, Some(0)).unwrap();
    let ended = store.ended_sessions().unwrap();
    assert_eq!(
        ended
            .iter()
            .map(|s| (s.name.as_str(), s.folders.clone()))
            .collect::<Vec<_>>(),
        [("me-sim-sand", vec!["S:/w/sand".to_owned()])],
        "the task's worktree"
    );
}

fn hook_world() -> (Store, Task, String) {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    let session = NewSession {
        id: "0b6c1d2e-0000-4000-8000-0000000000aa".to_owned(),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: "me-sim-sand".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: Some("surf-1".to_owned()),
    };
    store.record_session(&session, Actor::User).unwrap();
    (store, task, session.id)
}

#[test]
fn hooks_see_their_session() {
    let (store, task, id) = hook_world();
    let session = store.hook_session(&id).unwrap().unwrap();
    assert_eq!(session.task_id, Some(task.id), "task");
    assert_eq!(session.role, Role::Worker, "role");
    assert_eq!(session.rules_seen, 0, "no rules yet");
    assert_eq!(session.host_surface.as_deref(), Some("surf-1"), "surface");
    assert!(
        store.hook_session("unknown").unwrap().is_none(),
        "unmanaged"
    );
}

#[test]
fn a_stall_ends_with_a_real_move_and_not_with_headworks_own_line() {
    let (mut store, task, id) = hook_world();
    let log = |store: &Store, kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    assert_eq!(store.last_move(&id).unwrap(), 0, "never moved");
    assert!(!store.stall_unmoved(&id).unwrap(), "no stall on record");
    log(&store, "prompt", serde_json::json!({ "neutral": false }));
    let moved = store.last_move(&id).unwrap();
    assert!(moved > 0, "the user's prompt");
    store
        .raise_finding(
            &headwork_store::stuck_key(&id),
            headwork_core::FindingId::Stuck,
            Some(task.id),
            &serde_json::json!({
                "word": "nothing-pending", "cause": "c", "next_action": "n",
                "stall": { "since_s": 1, "last_move": moved }
            }),
            Actor::Tick,
        )
        .unwrap();
    for (kind, data) in [
        ("prompt", serde_json::json!({ "neutral": true })),
        ("rules-injected", serde_json::json!({})),
        ("turn-stopped", serde_json::json!({})),
    ] {
        log(&store, kind, data);
        assert_eq!(store.last_move(&id).unwrap(), moved, "{kind}");
        assert!(store.stall_unmoved(&id).unwrap(), "{kind}");
    }
    for kind in ["tool-used", "tool-pre", "prompt"] {
        let before = store.last_move(&id).unwrap();
        log(&store, kind, serde_json::json!({}));
        assert!(store.last_move(&id).unwrap() > before, "{kind}");
        assert!(!store.stall_unmoved(&id).unwrap(), "{kind}");
    }
}

#[test]
fn a_typed_line_counts_for_a_new_stall_when_an_older_build_typed_it_or_it_is_the_same_line() {
    let old = serde_json::json!({ "cause": "c", "text": "a", "line": "a", "entered": true });
    let new = serde_json::json!({ "cause": "c", "text": "a", "entered": true, "for_stall": true });
    for (kind, data, line, counts) in [
        ("nudge", &old, Some("a"), true),
        ("nudge", &old, Some("b"), true),
        ("quiet-nudge", &old, None, true),
        ("nudge", &new, Some("a"), true),
        ("nudge", &new, Some("b"), false),
        ("nudge", &new, None, false),
    ] {
        let (store, task, id) = hook_world();
        store
            .append_event(Actor::Tick, Some(task.id), Some(&id), kind, data)
            .unwrap();
        assert_eq!(
            store.line_typed_since(&id, 0, line).unwrap().is_some(),
            counts,
            "{kind} {data} {line:?}"
        );
        store
            .append_event(
                Actor::Hook,
                Some(task.id),
                Some(&id),
                "tool-used",
                &serde_json::json!({}),
            )
            .unwrap();
        let moved = store.last_move(&id).unwrap();
        assert_eq!(
            store.line_typed_since(&id, moved, line).unwrap(),
            None,
            "{kind}: before the last move"
        );
    }
}

#[test]
fn a_changed_rules_hash_bumps_the_version_once() {
    let (mut store, task, id) = hook_world();
    assert_eq!(
        store.observe_rules("aaa", Actor::Hook).unwrap(),
        1,
        "first hash"
    );
    assert_eq!(
        store.observe_rules("aaa", Actor::Hook).unwrap(),
        1,
        "same hash"
    );
    assert_eq!(
        store.observe_rules("bbb", Actor::Hook).unwrap(),
        2,
        "changed"
    );
    let version = store.rules_version().unwrap();
    assert_eq!(version.hash.as_deref(), Some("bbb"), "{version:?}");
    store
        .set_rules_seen(
            &id,
            Some(task.id),
            &headwork_store::Injection {
                version: 2,
                how: headwork_store::RulesSent::Whole,
                strings: &[1234],
                at_start: true,
            },
        )
        .unwrap();
    assert_eq!(
        store.hook_session(&id).unwrap().unwrap().rules_seen,
        2,
        "seen"
    );
    let kinds: Vec<String> = store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(
        kinds.iter().filter(|kind| *kind == "rules-changed").count(),
        2,
        "{kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| kind == "rules-injected"),
        "{kinds:?}"
    );
}

#[test]
fn the_turn_counts_from_the_last_prompt() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event(
        "tool-used",
        serde_json::json!({ "tool": "AskUserQuestion" }),
    );
    event(
        "would-deny",
        serde_json::json!({ "hook": "Stop", "rule": "stop-unfinished" }),
    );
    let before = store.turn_so_far(&id).unwrap();
    assert!(before.asked, "asked before any prompt");
    assert_eq!(before.stops_denied, 1, "one stop");
    event("prompt", serde_json::json!({ "cross_session": false }));
    assert_eq!(
        store.turn_so_far(&id).unwrap(),
        headwork_store::TurnSoFar::default(),
        "a new turn"
    );
    event("tool-used", serde_json::json!({ "tool": "SendMessage" }));
    assert!(
        !store.turn_so_far(&id).unwrap().reported,
        "a session message is no report"
    );
    event(
        "item-output-added",
        serde_json::json!({ "kind": "report", "task": task.id.0 }),
    );
    assert!(
        store.turn_so_far(&id).unwrap().reported,
        "a report output on the ticket is the report"
    );
    event(
        "deny",
        serde_json::json!({ "hook": "Stop", "rule": "stop-unfinished" }),
    );
    event(
        "deny",
        serde_json::json!({ "hook": "PreToolUse", "rule": "root-git" }),
    );
    let turn = store.turn_so_far(&id).unwrap();
    assert!(turn.reported && !turn.asked, "{turn:?}");
    assert_eq!(turn.stops_denied, 1, "only Stop denies count");
}

#[test]
fn background_work_stays_open_until_each_notification_arrives() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event("prompt", serde_json::json!({ "notification": false }));
    let started = serde_json::json!({ "tool": "Agent", "background": true });
    event("tool-used", started.clone());
    event("tool-used", started);
    assert!(store.turn_so_far(&id).unwrap().background, "two running");
    event("prompt", serde_json::json!({ "notification": true }));
    assert!(
        store.turn_so_far(&id).unwrap().background,
        "one notification leaves one running"
    );
    event("prompt", serde_json::json!({ "notification": true }));
    assert!(!store.turn_so_far(&id).unwrap().background, "both reported");
    event("prompt", serde_json::json!({ "notification": false }));
    event(
        "tool-used",
        serde_json::json!({ "tool": "Agent", "background": true }),
    );
    event("prompt", serde_json::json!({ "notification": true }));
    event("prompt", serde_json::json!({ "notification": true }));
    assert!(
        !store.turn_so_far(&id).unwrap().background,
        "a notification of an older turn never reopens work"
    );
}

#[test]
fn a_subagent_reported_twice_closes_one_background_start() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event("prompt", serde_json::json!({ "notification": false }));
    let started = serde_json::json!({ "tool": "Agent", "background": true });
    event("tool-used", started.clone());
    event("tool-used", started);
    event(
        "prompt",
        serde_json::json!({ "notification": true, "neutral": true }),
    );
    event(
        "prompt",
        serde_json::json!({ "notification": true, "agent": "a1" }),
    );
    event(
        "prompt",
        serde_json::json!({ "notification": true, "agent": "a1" }),
    );
    assert!(
        store.turn_so_far(&id).unwrap().background,
        "a report and a notice of one subagent, and a reminder, leave the other running"
    );
    event(
        "prompt",
        serde_json::json!({ "notification": true, "agent": "a2" }),
    );
    assert!(!store.turn_so_far(&id).unwrap().background, "both reported");
}

#[test]
fn a_notification_is_no_user_prompt() {
    let (store, task, id) = hook_world();
    store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&id),
            "prompt",
            &serde_json::json!({ "cross_session": false, "notification": true }),
        )
        .unwrap();
    assert!(!store.user_prompted_within(&id, 120).unwrap());
    store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&id),
            "prompt",
            &serde_json::json!({ "cross_session": false, "notification": false }),
        )
        .unwrap();
    assert!(store.user_prompted_within(&id, 120).unwrap());
}

#[test]
fn recent_tool_calls_and_open_asks() {
    let (mut store, task, id) = hook_world();
    assert!(
        !store
            .used_tool_within(&id, "PushNotification", 120)
            .unwrap(),
        "none yet"
    );
    store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&id),
            "tool-used",
            &serde_json::json!({ "tool": "PushNotification" }),
        )
        .unwrap();
    assert!(
        store
            .used_tool_within(&id, "PushNotification", 120)
            .unwrap(),
        "recent push"
    );
    assert!(
        !store.used_tool_within(&id, "SendUserFile", 120).unwrap(),
        "other tool"
    );
    assert!(store.open_ask_of(&id).unwrap().is_none(), "no ask");
    let ask = store
        .open_ask(
            &NewAsk {
                task_id: Some(task.id),
                session_id: Some(id.clone()),
                kind: AskKind::Question,
                question: "Ship?".to_owned(),
                options: vec!["Ship it".to_owned(), "Drop it".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    assert_eq!(store.open_ask_of(&id).unwrap(), Some(ask), "open ask");
    store.answer_ask(ask, "Ship it", Actor::Hook).unwrap();
    assert!(store.open_ask_of(&id).unwrap().is_none(), "answered");
    assert!(!store.fable_allowed(task.id).unwrap(), "no fable ask");
}

#[test]
fn allow_fable_opens_fable_for_that_task_only() {
    let (mut store, config) = store();
    let opened = create(&mut store, &config, "me-sim", "sand");
    let other = create(&mut store, &config, "me-sim", "other");
    store.allow_fable(opened.id, "s-1", Actor::Hook).unwrap();
    assert!(store.fable_allowed(opened.id).unwrap(), "the asking task");
    assert!(!store.fable_allowed(other.id).unwrap(), "no other task");
}

#[test]
fn a_park_collects_the_recap_a_session_writes_during_it() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    let before = NewRecap {
        task_id: Some(task.id),
        session_id: None,
        kind: RecapKind::Session,
        body: "day to day",
    };
    store.add_recap(&before, Actor::Worker).unwrap();
    let park = store.begin_park(300, Actor::User).unwrap();
    assert_eq!(
        store.machine_mode().unwrap(),
        MachineMode::Parking,
        "parking"
    );
    assert!(
        store
            .session_park_recap(park.id, task.id)
            .unwrap()
            .is_none(),
        "none yet"
    );
    assert!(
        !store.park_deadline_passed(park.id).unwrap(),
        "deadline ahead"
    );
    store
        .add_recap(
            &NewRecap {
                body: "at the park",
                ..before
            },
            Actor::Worker,
        )
        .unwrap();
    let found = store.session_park_recap(park.id, task.id).unwrap().unwrap();
    assert_eq!(found.body, "at the park", "attached to the park");
    assert_eq!(
        store.latest_recap(task.id).unwrap().unwrap().id,
        found.id,
        "newest"
    );
    store.finish_park(park.id, Actor::User).unwrap();
    assert_eq!(store.machine_mode().unwrap(), MachineMode::Parked, "parked");
    store
        .finish_resume(Some(park.id), "recaps/park-1.md", Actor::User)
        .unwrap();
    let done = store.park(park.id).unwrap().unwrap();
    assert!(
        done.finished_at.is_some() && done.resumed_at.is_some(),
        "{done:?}"
    );
    assert_eq!(
        store.machine_mode().unwrap(),
        MachineMode::Normal,
        "normal again"
    );
}

#[test]
fn a_session_records_the_surface_it_runs_in() {
    let (mut store, _) = store();
    store
        .record_session(
            &NewSession {
                id: "orchestrator-1".to_owned(),
                task_id: None,
                role: Role::Worker,
                rc_name: "orchestrator".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    store
        .set_session_surface("orchestrator-1", "surf-1", Actor::User)
        .unwrap();
    let (row, _) = store.session("orchestrator-1").unwrap().unwrap();
    assert_eq!(row.host_surface.as_deref(), Some("surf-1"), "recorded");
    assert_eq!(row.host_workspace, None, "the workspace is left alone");
}

#[test]
fn jobs_keep_their_command_line_and_move_through_states() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    let argv = vec![
        "bash".to_owned(),
        "scripts/rl-run.sh".to_owned(),
        "--stage 2".to_owned(),
    ];
    let id = store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "me-sim",
                label: "car-training",
                park_policy: ParkPolicy::Checkpoint,
                argv: &argv,
                cwd: "S:/Code/me-sim",
                pid: Some(4242),
                identity: Some(&ProcessIdentity {
                    image: "bash.exe".to_owned(),
                    started: 1_700_000_000,
                }),
                checkpoint_path: Some("out/checkpoint.json"),
                gate: Some(headwork_core::gate::GateClass::Cpu),
                restart: true,
                log_path: "jobs/car.log",
            },
            Actor::Worker,
        )
        .unwrap();
    let job = store.job(id).unwrap().unwrap();
    assert_eq!(job.argv, argv, "argv round trip");
    assert_eq!(job.park_policy, ParkPolicy::Checkpoint, "policy");
    assert_eq!(
        job.identity
            .as_ref()
            .map(|id| (id.image.as_str(), id.started)),
        Some(("bash.exe", 1_700_000_000)),
        "identity round trip"
    );
    assert_eq!(store.open_jobs(Some(task.id)).unwrap().len(), 1, "open");
    store
        .set_job_state(
            id,
            JobMove::Parked(ParkCause::Park),
            Some("checkpointed"),
            Actor::User,
        )
        .unwrap();
    assert_eq!(
        store.jobs_in(JobState::Parked, None).unwrap().len(),
        1,
        "parked"
    );
    store.set_job_pid(id, 4343, None, Actor::User).unwrap();
    let job = store.job(id).unwrap().unwrap();
    assert_eq!(
        (job.state, job.pid),
        (JobState::Running, Some(4343)),
        "restarted"
    );
    assert_eq!(job.identity, None, "a restart replaces the identity");
    assert_eq!(
        job.note, None,
        "the note of the stop is cleared by the restart"
    );
    store
        .set_job_state(id, JobMove::Done, None, Actor::User)
        .unwrap();
    assert!(store.open_jobs(None).unwrap().is_empty(), "over");
    let logged: Vec<(String, serde_json::Value, serde_json::Value)> = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .filter(|event| matches!(event.kind.as_str(), "job-state" | "job-started"))
        .map(|event| {
            (
                event.kind,
                event.data["job"].clone(),
                event.data["state"].clone(),
            )
        })
        .collect();
    let step =
        |kind: &str, state: serde_json::Value| (kind.to_owned(), serde_json::json!(id), state);
    assert_eq!(
        logged,
        [
            step("job-state", serde_json::json!("parked")),
            step("job-started", serde_json::Value::Null),
            step("job-state", serde_json::json!("done")),
        ],
        "park, start again, done"
    );
}

#[test]
fn forgetting_a_job_ends_it_once_and_logs_why() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    let argv = vec!["bash".to_owned()];
    let id = store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "me-sim",
                label: "sac32",
                park_policy: ParkPolicy::Checkpoint,
                argv: &argv,
                cwd: "S:/Code/me-sim",
                pid: Some(38260),
                identity: None,
                checkpoint_path: Some("out/checkpoint.json"),
                gate: Some(headwork_core::gate::GateClass::Cpu),
                restart: true,
                log_path: "jobs/car.log",
            },
            Actor::Worker,
        )
        .unwrap();
    assert!(
        store.forget_job(id, "pid reused", Actor::User).unwrap(),
        "forgotten"
    );
    let job = store.job(id).unwrap().unwrap();
    assert_eq!(
        (job.state, job.note.as_deref()),
        (JobState::Done, Some("forgotten: pid reused")),
        "over with the reason"
    );
    assert!(store.open_jobs(None).unwrap().is_empty(), "no longer open");
    assert!(
        !store.forget_job(id, "again", Actor::User).unwrap(),
        "already over"
    );
    let events = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "job-forgotten")
        .count();
    assert_eq!(events, 1, "logged once");
}

#[test]
fn a_task_keeps_its_effort_and_none_shows_a_question_mark() {
    let (mut store, config) = store();
    let plain = create(&mut store, &config, "me-sim", "plain");
    assert_eq!(plain.effort, None, "no effort by default");
    assert_eq!(plain.effort_label(), "?", "label");
    let mut new = request("me-sim", "deep", "scene");
    new.request.effort = Some(Effort::High);
    let deep = store.create_task(&config, &new, Actor::User).unwrap();
    assert_eq!(deep.effort, Some(Effort::High), "stored");
    assert_eq!(deep.effort_label(), "high", "label");
    let loaded = store.find_task("me-sim-deep").unwrap().unwrap();
    assert_eq!(loaded.effort, Some(Effort::High), "reloaded");
    let events = store
        .events(EventFilter {
            task: Some(deep.id),
            limit: 5,
        })
        .unwrap();
    assert_eq!(
        events
            .first()
            .and_then(|e| e.data.get("effort"))
            .and_then(|v| v.as_str()),
        Some("high"),
        "event"
    );
}

#[test]
fn a_placed_session_records_its_pane_and_holds_its_surface_while_live() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    store.start_task(task.id, Actor::Tick).unwrap();
    let id = "0b6c1d2e-0000-4000-8000-000000000003";
    let session = NewSession {
        id: id.to_owned(),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: "me-sim-sand".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    store.record_session(&session, Actor::User).unwrap();
    assert!(
        store.live_session_surfaces().unwrap().is_empty(),
        "not placed yet"
    );
    let place = Place {
        workspace: "ws-1",
        surface: "surf-1",
        pane: Some("pane-1"),
        kind: Some(PlaceKind::Pane),
    };
    store.set_session_place(id, &place, Actor::User).unwrap();
    assert_eq!(
        store.live_session_surfaces().unwrap(),
        ["surf-1"],
        "a starting session holds its surface"
    );
    let row = store.session_of(task.id).unwrap().unwrap();
    assert_eq!(
        (row.host_pane.as_deref(), row.host_place),
        (Some("pane-1"), Some(PlaceKind::Pane)),
        "pane"
    );
    store.session_ended(id, Some(0)).unwrap();
    assert!(
        store.live_session_surfaces().unwrap().is_empty(),
        "an ended session frees its surface"
    );
}

#[test]
fn concurrent_writers_wait_for_each_other_instead_of_failing() {
    const WRITERS: usize = 8;
    const ROUNDS: usize = 40;
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let start = std::sync::Arc::new(std::sync::Barrier::new(WRITERS));
    let writers: Vec<_> = (0..WRITERS)
        .map(|writer| {
            let path = path.clone();
            let start = std::sync::Arc::clone(&start);
            std::thread::spawn(move || -> Result<(), StoreError> {
                start.wait();
                let mut store = Store::open(&path)?;
                for round in 0..ROUNDS {
                    let mode = if (writer + round) % 2 == 0 {
                        MachineMode::Parking
                    } else {
                        MachineMode::Normal
                    };
                    store.set_machine_mode(mode, Actor::User)?;
                }
                Ok(())
            })
        })
        .collect();
    for writer in writers {
        let outcome = writer.join().unwrap();
        assert!(outcome.is_ok(), "a writer failed: {outcome:?}");
    }
    let store = Store::open(&path).unwrap();
    let changes = store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "machine-mode")
        .count();
    assert_eq!(changes, WRITERS * ROUNDS, "every write landed");
}

fn shaped(
    store: &mut Store,
    config: &Config,
    project: &str,
    slug: &str,
    shape: headwork_core::TaskShape<TaskId>,
) -> Result<Task, StoreError> {
    let new = NewTask {
        shape,
        ..request(project, slug, "scene")
    };
    store.create_task(config, &new, Actor::User)
}

fn lead_with_parts(store: &mut Store, config: &Config, parts: &[&str]) -> (Task, Vec<Task>) {
    let lead = shaped(
        store,
        config,
        "me-sim",
        "big",
        headwork_core::TaskShape::Lead,
    )
    .unwrap();
    store.start_task(lead.id, Actor::Tick).unwrap();
    store
        .transition(lead.id, &Trigger::SessionStarted(LIVE), Actor::Hook)
        .unwrap();
    let parts = parts
        .iter()
        .map(|part| {
            shaped(
                store,
                config,
                "me-sim",
                &format!("big-{part}"),
                headwork_core::TaskShape::Part { parent: lead.id },
            )
            .unwrap()
        })
        .collect();
    (lead, parts)
}

#[test]
fn migration_13_leaves_every_existing_task_plain() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        store_before(&mut conn, "0013_leads");
        conn.execute_batch(
            "INSERT INTO projects (name, main_path, config_hash) VALUES ('me-sim', 'S:/m', 'h');
             INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                 VALUES (1, 'me-sim', 'sand', 'scene', 'working', 'opus', 'b.md', 't', 't'),
                        (2, 'me-sim', 'dune', 'scene', 'queued', 'opus', 'b.md', 't', 't');",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(MIGRATIONS.len()).unwrap(),
        "migrated"
    );
    for name in ["me-sim-sand", "me-sim-dune"] {
        let task = store.find_task(name).unwrap().unwrap();
        assert_eq!(task.shape, headwork_core::TaskShape::Plain, "{name}");
        assert_eq!(store.live_parts(task.id).unwrap(), 0, "{name} has no parts");
    }
}

fn on_disk(dir: &tempfile::TempDir) -> (Store, Config, rusqlite::Connection) {
    let config = config();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config).unwrap();
    (store, config, rusqlite::Connection::open(&path).unwrap())
}

#[test]
fn a_part_that_is_also_a_lead_cannot_be_read() {
    let dir = common::tempdir();
    let (mut store, config, raw) = on_disk(&dir);
    let (_, parts) = lead_with_parts(&mut store, &config, &["review"]);
    raw.execute_batch("UPDATE tasks SET lead = 1 WHERE slug = 'big-review'")
        .unwrap();
    let error = store.task(parts[0].id).unwrap_err();
    assert!(matches!(error, StoreError::BadShape(_)), "{error}");
}

#[test]
fn a_part_goes_only_under_a_live_lead_of_its_own_project() {
    let (mut store, config) = store();
    let plain = create(&mut store, &config, "me-sim", "plain");
    let error = shaped(
        &mut store,
        &config,
        "me-sim",
        "plain-review",
        headwork_core::TaskShape::Part { parent: plain.id },
    )
    .unwrap_err();
    assert!(
        matches!(error, StoreError::NotALead { .. }),
        "a plain task: {error}"
    );
    let (lead, parts) = lead_with_parts(&mut store, &config, &["review"]);
    assert_eq!(
        parts[0].shape,
        headwork_core::TaskShape::Part { parent: lead.id },
        "stored as a part"
    );
    let error = shaped(
        &mut store,
        &config,
        "me-studio",
        "big-render",
        headwork_core::TaskShape::Part { parent: lead.id },
    )
    .unwrap_err();
    assert!(
        matches!(error, StoreError::NotALead { .. }),
        "another project: {error}"
    );
    let error = shaped(
        &mut store,
        &config,
        "me-sim",
        "big-review-nested",
        headwork_core::TaskShape::Part {
            parent: parts[0].id,
        },
    )
    .unwrap_err();
    assert!(
        matches!(error, StoreError::NotALead { .. }),
        "parts start no parts: {error}"
    );
    store.drop_task(lead.id, Actor::User).unwrap();
    let error = shaped(
        &mut store,
        &config,
        "me-sim",
        "big-late",
        headwork_core::TaskShape::Part { parent: lead.id },
    )
    .unwrap_err();
    assert!(
        matches!(error, StoreError::NotALead { .. }),
        "a dropped lead: {error}"
    );
}

#[test]
fn a_waiting_part_queues_right_behind_its_lead() {
    let dir = common::tempdir();
    let (mut store, config, raw) = on_disk(&dir);
    let early = create(&mut store, &config, "me-sim", "early");
    let (lead, parts) = lead_with_parts(&mut store, &config, &["a"]);
    let later = create(&mut store, &config, "me-sim", "later");
    raw.execute_batch(&format!(
            "UPDATE tasks SET queued_at = CASE id WHEN {} THEN '2026-01-01T00:00:00Z' WHEN {} THEN '2026-01-02T00:00:00Z'
                 WHEN {} THEN '2026-01-04T00:00:00Z' WHEN {} THEN '2026-01-03T00:00:00Z' END",
            early.id, lead.id, parts[0].id, later.id
        ))
        .unwrap();
    assert_eq!(
        store.queued().unwrap(),
        vec![early.id, parts[0].id, later.id],
        "the part queued after `later`, but waits at its lead's place"
    );
}

#[test]
fn a_lead_counts_its_parts_until_they_are_closed() {
    let (mut store, config) = store();
    let (lead, parts) = lead_with_parts(&mut store, &config, &["a", "b"]);
    assert_eq!(store.live_parts(lead.id).unwrap(), 2, "two queued parts");
    assert_eq!(
        store.parts(lead.id).unwrap(),
        parts.iter().map(|part| part.id).collect::<Vec<_>>(),
        "oldest first"
    );
    for trigger in [Trigger::Drop, Trigger::BeginClosing] {
        store
            .transition(parts[0].id, &trigger, Actor::User)
            .unwrap();
    }
    assert_eq!(
        store.live_parts(lead.id).unwrap(),
        2,
        "closing still counts"
    );
    store
        .transition(
            parts[0].id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        store.live_parts(lead.id).unwrap(),
        1,
        "a closed part no longer counts"
    );
}

#[test]
fn dropping_a_lead_drops_its_live_parts_and_a_part_drops_alone() {
    let (mut store, config) = store();
    let (lead, parts) = lead_with_parts(&mut store, &config, &["a", "b", "c"]);
    let dropped = store.drop_task(parts[2].id, Actor::User).unwrap();
    assert!(dropped.is_empty(), "a part has no parts");
    assert_eq!(
        store.task(lead.id).unwrap().state,
        TaskState::Working,
        "the lead stays"
    );
    store
        .transition(parts[2].id, &Trigger::BeginClosing, Actor::User)
        .unwrap();
    let dropped = store.drop_task(lead.id, Actor::User).unwrap();
    assert_eq!(
        dropped,
        vec![parts[0].id, parts[1].id],
        "the live parts, not the closing one"
    );
    for id in [lead.id, parts[0].id, parts[1].id] {
        assert_eq!(
            store.task(id).unwrap().state,
            TaskState::Dropped,
            "{id} dropped"
        );
    }
    assert_eq!(
        store.task(parts[2].id).unwrap().state,
        TaskState::Closing,
        "left closing"
    );
    let error = store.drop_task(lead.id, Actor::User).unwrap_err();
    assert!(
        matches!(error, StoreError::Refused { .. }),
        "twice: {error}"
    );
}

#[test]
fn every_recorded_process_is_listed_with_its_start_and_one_without_is_not() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let store = Store::open(&path).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO sessions (id, role, rc_name, runtime, host, state, started_at, launcher_pid, launcher_started, claude_pid,
                               claude_started)
         VALUES ('a', 'worker', 'a', 'pane', 'zellij', 'live', datetime('now'), 100, 1000, 101, 1001),
                ('b', 'worker', 'b', 'pane', 'zellij', 'ended', datetime('now'), 102, NULL, NULL, NULL);
         INSERT INTO jobs (project, label, park_policy, argv, cwd, restart, state, log_path, started_at, pid, pid_started)
         VALUES ('p', 'j', 'finish', '[]', '.', 0, 'running', 'x.log', datetime('now'), 103, 1003);",
    )
    .unwrap();
    let listed = |found: Vec<headwork_core::test_guard::Spawned>| -> Vec<(u32, u64)> {
        found.iter().map(|own| (own.pid, own.started)).collect()
    };
    let expected = [(100, 1000), (101, 1001), (103, 1003)];
    let store = Store::open(&path).unwrap();
    assert_eq!(listed(store.recorded_processes().unwrap()), expected);
    drop(store);
    conn.pragma_update(None, "user_version", 1_000_000).unwrap();
    assert_eq!(
        listed(Store::recorded_processes_at(&path).unwrap()),
        expected,
        "also of a store this build does not know"
    );
}

#[test]
fn a_launched_session_records_both_identities_and_a_resume_clears_them() {
    let (mut store, _, id) = hook_world();
    let launcher = ProcessIdentity {
        image: "headwork.exe".to_owned(),
        started: 1_000,
    };
    let claude = ProcessIdentity {
        image: "claude.exe".to_owned(),
        started: 1_001,
    };
    store
        .session_launched_identified(
            &id,
            Launched {
                pid: 100,
                identity: Some(&launcher),
            },
            Launched {
                pid: 101,
                identity: Some(&claude),
            },
            "job",
        )
        .unwrap();
    let (row, _) = store.session(&id).unwrap().unwrap();
    assert_eq!(
        row.launcher().map(|p| (p.pid, p.identity)),
        Some((100, Some(launcher))),
        "launcher"
    );
    assert_eq!(
        row.claude().map(|p| (p.pid, p.identity)),
        Some((101, Some(claude))),
        "claude"
    );
    assert!(row.pids_at.is_some_and(|at| at > 1_700_000_000), "{row:?}");
    assert_eq!(
        row.processes().iter().map(|p| p.pid).collect::<Vec<_>>(),
        [101, 100],
        "claude first"
    );
    store.session_resumed(&id, Actor::User).unwrap();
    let (row, _) = store.session(&id).unwrap().unwrap();
    assert!(row.processes().is_empty(), "no pids after a resume");
    assert_eq!(
        (row.launcher_identity, row.claude_identity, row.pids_at),
        (None, None, None),
        "nor identities"
    );
    store.session_launched(&id, 200, 201, "job").unwrap();
    let (row, _) = store.session(&id).unwrap().unwrap();
    assert_eq!(
        row.claude()
            .map(|p| (p.pid, p.identity, p.recorded_at.is_some())),
        Some((201, None, true)),
        "a launch without identities still records when"
    );
}

#[test]
fn a_session_found_gone_or_ended_records_its_end_once() {
    for state in [SessionState::Gone, SessionState::Ended] {
        let (mut store, _, id) = hook_world();
        store.session_launched(&id, 100, 101, "job").unwrap();
        let ended_at = |store: &Store| {
            store
                .ended_sessions()
                .unwrap()
                .first()
                .and_then(|s| s.ended)
        };
        store.set_session_state(&id, state, Actor::Tick).unwrap();
        let first = ended_at(&store);
        assert!(first.is_some(), "{state}: an end is recorded");
        let seen = store.ended_sessions().unwrap()[0].last_seen;
        assert!(seen.is_some(), "{state}: the last event is read");
        store
            .set_session_state(&id, SessionState::Gone, Actor::Tick)
            .unwrap();
        assert_eq!(ended_at(&store), first, "{state}: the end is kept");
    }
    let (mut store, _, id) = hook_world();
    store.session_launched(&id, 100, 101, "job").unwrap();
    store
        .set_session_state(&id, SessionState::Live, Actor::Tick)
        .unwrap();
    assert!(store.ended_sessions().unwrap().is_empty(), "not ended");
}

#[test]
fn migration_15_dates_recorded_pids_and_backfills_the_end_of_ended_sessions() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0015_session_identity");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, role, rc_name, runtime, host, launcher_pid, claude_pid, state, started_at, last_event_at)
         VALUES ('launched', 'worker', 'me-sim-a', 'pane', 'zellij', 10, 11, 'live', '2026-11-20T10:00:00.000Z',
                 '2026-11-20T11:00:00.000Z'),
                ('imported', 'worker', 'me-sim-b', 'pane', 'zellij', NULL, 12, 'live', '2026-11-20T09:00:00.000Z', NULL),
                ('gone', 'worker', 'me-sim-c', 'pane', 'zellij', 13, 14, 'gone', '2026-11-20T09:00:00.000Z',
                 '2026-11-20T13:00:00.000Z'),
                ('quiet', 'worker', 'me-sim-d', 'pane', 'zellij', NULL, NULL, 'ended', '2026-11-20T09:00:00.000Z', NULL);
         INSERT INTO events (at, actor, session_id, type, data) VALUES
                ('2026-11-20T10:00:05.000Z', 'worker', 'launched', 'launched', '{}'),
                ('2026-11-20T10:30:00.000Z', 'hook', 'launched', 'tool', '{}'),
                ('2026-11-20T12:00:00.000Z', 'tick', 'gone', 'session-state', '{}');",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    let pids_at = |id: &str| store.session(id).unwrap().unwrap().0.pids_at;
    assert_eq!(
        pids_at("launched"),
        Some(1_795_168_805),
        "from the launch event"
    );
    assert_eq!(pids_at("imported"), Some(1_795_165_200), "from the start");
    assert_eq!(pids_at("quiet"), None, "no pids, no date");
    let ended: Vec<(String, Option<u64>)> = store
        .ended_sessions()
        .unwrap()
        .into_iter()
        .map(|s| (s.name, s.ended))
        .collect();
    assert_eq!(
        ended,
        [
            ("me-sim-c".to_owned(), Some(1_795_176_000)),
            ("me-sim-d".to_owned(), Some(1_795_165_200)),
        ],
        "the last event, else the start"
    );
}

fn new_pr(repo: &str, number: i64) -> NewPr {
    NewPr {
        repo: repo.to_owned(),
        number,
        url: format!("https://github.com/{repo}/pull/{number}"),
    }
}

fn seen<'a>(pr: &'a NewPr, state: &'a str) -> PrSeen<'a> {
    PrSeen {
        repo: &pr.repo,
        number: pr.number,
        url: &pr.url,
        state,
    }
}

fn pr_states(store: &Store, task: &Task) -> Vec<(String, String)> {
    store
        .recorded_prs(task.id)
        .unwrap()
        .into_iter()
        .map(|pr| (pr.url, pr.state))
        .collect()
}

#[test]
fn two_tasks_that_name_one_pull_request_each_keep_a_row_of_their_own() {
    let (mut store, config) = store();
    let old = create(&mut store, &config, "me-sim", "old");
    let new = create(&mut store, &config, "me-sim", "new");
    let pr = new_pr("o/r", 71);
    store
        .record_report(old.id, "s1", "review", "first", &[], Some(&pr))
        .unwrap();
    store
        .record_pr(old.id, &seen(&pr, "merged"), Actor::Tick)
        .unwrap();
    store
        .record_report(new.id, "s2", "review", "reused", &[], Some(&pr))
        .unwrap();
    store
        .record_pr(new.id, &seen(&pr, "closed"), Actor::Tick)
        .unwrap();
    assert_eq!(
        pr_states(&store, &old),
        [(pr.url.clone(), "merged".to_owned())],
        "the first task's row is untouched"
    );
    assert_eq!(
        pr_states(&store, &new),
        [(pr.url.clone(), "closed".to_owned())],
        "the second task has its own row"
    );
}

#[test]
fn reporting_a_merged_pull_request_again_keeps_it_merged() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    let pr = new_pr("o/r", 3);
    store
        .record_report(task.id, "s", "review", "opened", &[], Some(&pr))
        .unwrap();
    assert_eq!(
        pr_states(&store, &task),
        [(pr.url.clone(), "open".to_owned())],
        "a new report records the pull request open"
    );
    store
        .record_pr(task.id, &seen(&pr, "merged"), Actor::Tick)
        .unwrap();
    store
        .record_report(task.id, "s", "review", "again", &[], Some(&pr))
        .unwrap();
    assert_eq!(
        pr_states(&store, &task),
        [(pr.url.clone(), "merged".to_owned())],
        "the report does not take it back to open"
    );
    let changes: Vec<serde_json::Value> = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "pr-state")
        .map(|event| serde_json::json!([event.data["from"], event.data["to"], event.data["url"]]))
        .collect();
    assert_eq!(
        changes,
        [serde_json::json!(["open", "merged", pr.url])],
        "the one state change is logged"
    );
}

type PrRowFields = (String, i64, String, String);

fn pr_rows(store: &Store, task: TaskId) -> Vec<PrRowFields> {
    store
        .recorded_prs(task)
        .unwrap()
        .into_iter()
        .map(|pr| (pr.repo, pr.number, pr.url, pr.state))
        .collect()
}

fn pr_row(repo: &str, number: i64, state: &str) -> PrRowFields {
    (
        repo.to_owned(),
        number,
        format!("https://github.com/{repo}/pull/{number}"),
        state.to_owned(),
    )
}

#[test]
fn the_pr_rows_migration_moves_rows_named_before_the_re_creation_to_the_archive() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        store_before(&mut conn, "0017_pr_rows_by_task");
        conn.execute_batch(
            r#"INSERT INTO projects (name, main_path, config_hash) VALUES ('me-sim', 'S:/m', 'h');
             INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                 VALUES (1, 'me-sim', 'old', 'scene', 'closed', 'opus', 'b.md', '2026-11-22T08:11:05.502Z', 't'),
                        (2, 'me-sim', 'new', 'scene', 'working', 'opus', 'b.md', '2026-11-22T09:00:00.000Z', 't'),
                        (3, 'me-sim', 'quiet', 'scene', 'closed', 'opus', 'b.md', '2026-11-20T10:00:00.000Z', 't');
             INSERT INTO prs (id, task_id, repo, number, url, state, checked_at) VALUES
                 (1, 1, 'Ivan091/headwork', 71, 'https://github.com/Ivan091/headwork/pull/71', 'open', NULL),
                 (2, 1, 'Ivan091/headwork', 1, 'https://github.com/Ivan091/headwork/pull/1', 'merged', 't'),
                 (3, 2, 'Ivan091/headwork', 7, 'https://github.com/Ivan091/headwork/pull/7', 'open', NULL),
                 (4, 1, 'o/r', 72, 'https://github.com/o/r/pull/72', 'merged', 't'),
                 (5, 3, 'Ivan091/headwork', 40, 'https://github.com/Ivan091/headwork/pull/40', 'merged', 't');
             INSERT INTO events (at, actor, task_id, session_id, type, data) VALUES
                 ('2026-11-22T08:22:17.160Z', 'worker', 1, 's', 'report', '{"pr":"https://github.com/Ivan091/headwork/pull/71"}'),
                 ('2026-11-22T08:30:00.000Z', 'worker', 1, 's', 'report', '{"pr":"https://github.com/o/r/pull/72"}'),
                 ('2026-11-22T08:52:31.699Z', 'worker', 1, 's', 'report', '{"pr":"https://github.com/Ivan091/headwork/pull/1"}'),
                 ('2026-11-22T09:10:00.000Z', 'worker', 2, 's', 'report', '{"pr":"https://github.com/Ivan091/headwork/pull/7"}');"#,
        )
        .unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    let (old, new, quiet) = (TaskId(1), TaskId(2), TaskId(3));
    assert_eq!(
        pr_rows(&store, old),
        [
            pr_row("Ivan091/headwork-archive", 71, "open"),
            pr_row("Ivan091/headwork", 1, "merged"),
            pr_row("o/r", 72, "merged"),
        ],
        "a row first named before the re-creation moves; one named after and other repositories stay"
    );
    assert_eq!(
        pr_rows(&store, new),
        [pr_row("Ivan091/headwork", 7, "open")],
        "a task of the new repository keeps its row"
    );
    assert_eq!(
        pr_rows(&store, quiet),
        [pr_row("Ivan091/headwork-archive", 40, "merged")],
        "a row no event names moves when its task was queued before the re-creation"
    );
    let moved = store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "pr-moved")
        .count();
    assert_eq!(moved, 2, "each move is logged");
    let reused = new_pr("Ivan091/headwork", 71);
    store
        .record_report(new, "s", "review", "reused number", &[], Some(&reused))
        .unwrap();
    assert_eq!(
        pr_rows(&store, new).len(),
        2,
        "a new pull request with an archived number gets a row of its own"
    );
}

#[test]
fn task_flags_default_set_and_log() {
    use headwork_core::review::Level;
    use headwork_core::{CloseMode, DecidedBy};
    let (mut store, config) = store();
    let mut new = request("me-sim", "flags", "scene");
    new.request.review = Some(Level::Standard);
    let task = store.create_task(&config, &new, Actor::User).unwrap();
    assert_eq!(
        (task.close, task.review_plan),
        (CloseMode::Confirm, Some(Level::Standard))
    );
    store
        .set_task_close(task.id, CloseMode::Silent, DecidedBy::User, Actor::User)
        .unwrap();
    store
        .set_review_plan(task.id, None, DecidedBy::User, Actor::User)
        .unwrap();
    let task = store.task(task.id).unwrap();
    assert_eq!((task.close, task.review_plan), (CloseMode::Silent, None));
    let logged = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 20,
        })
        .unwrap();
    assert_eq!(
        logged
            .iter()
            .filter(|event| event.kind == "flags-set")
            .count(),
        2
    );
}

#[test]
fn migration_22_makes_kind_silent_tasks_silent() {
    use headwork_core::CloseMode;
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0022_task_flags");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                 VALUES (1, 'me-sim', 'quiet', 'silent', 'working', 'opus', 'b.md', 't', 't'),
                        (2, 'me-sim', 'loud', 'scene', 'working', 'opus', 'b.md', 't', 't');",
        )
        .unwrap();
    let store = Store::open(&path).unwrap();
    let quiet = store.task(TaskId(1)).unwrap();
    let loud = store.task(TaskId(2)).unwrap();
    assert_eq!((quiet.close, quiet.review_plan), (CloseMode::Silent, None));
    assert_eq!((loud.close, loud.review_plan), (CloseMode::Confirm, None));
}

#[test]
fn failed_worktree_removals_are_counted_and_forgotten() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    assert_eq!(
        store.removal_attempts(task.id).unwrap(),
        headwork_store::RemovalAttempts::default(),
        "no worktree, no attempts"
    );
    store
        .record_worktree(task.id, "S:/w/sand", "sand", Actor::User)
        .unwrap();
    assert_eq!(
        store.removal_attempts(task.id).unwrap().failures,
        0,
        "none yet"
    );
    store
        .record_removal_failure(task.id, "locked", Actor::User)
        .unwrap();
    store
        .record_removal_failure(task.id, "Permission denied", Actor::User)
        .unwrap();
    let attempts = store.removal_attempts(task.id).unwrap();
    assert_eq!(attempts.failures, 2, "counted");
    assert_eq!(
        attempts.last_error.as_deref(),
        Some("Permission denied"),
        "last error"
    );
    assert!(
        attempts.since_last_s.is_some_and(|s| s < 5),
        "just now: {attempts:?}"
    );
    store.clear_removal_attempts(task.id).unwrap();
    assert_eq!(
        store.removal_attempts(task.id).unwrap().failures,
        0,
        "cleared"
    );
    store
        .record_removal_failure(task.id, "again", Actor::User)
        .unwrap();
    store
        .record_worktree(task.id, "S:/w/sand", "sand", Actor::User)
        .unwrap();
    assert_eq!(
        store.removal_attempts(task.id).unwrap().failures,
        0,
        "a fresh record starts over"
    );
}

#[test]
fn a_refusal_is_logged_and_counted_on_the_newest_worktree_only() {
    let (mut store, config) = store();
    let task = create(&mut store, &config, "me-sim", "sand");
    store
        .record_worktree(task.id, "S:/w/old", "sand", Actor::User)
        .unwrap();
    store
        .record_worktree(task.id, "S:/w/sand", "sand", Actor::User)
        .unwrap();
    store
        .record_removal_failure(task.id, "locked", Actor::User)
        .unwrap();
    let logged = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 20,
        })
        .unwrap()
        .iter()
        .any(|event| event.kind == "worktree-refused");
    assert!(logged, "the refusal is an event of the same call");
    assert_eq!(
        store.removal_attempts(task.id).unwrap().failures,
        1,
        "counted"
    );
    store
        .set_worktree_state(task.id, "kept", Actor::User)
        .unwrap();
    assert_eq!(
        store.removal_attempts(task.id).unwrap().failures,
        0,
        "a kept worktree forgets its failures"
    );
}

#[test]
fn a_dropped_dependency_is_gone_and_its_refusal_is_logged_once() {
    let (mut store, config) = store();
    let engine = create(&mut store, &config, "me-sim", "engine");
    let mut scene = request("me-sim", "scene", "scene");
    scene.depends_on = Some(engine.id);
    let scene = store.create_task(&config, &scene, Actor::User).unwrap();
    assert_eq!(
        store.gone_dependency(&scene).unwrap(),
        None,
        "a live dependency is not gone"
    );
    store.drop_task(engine.id, Actor::User).unwrap();
    for _ in 0..3 {
        let refused = store.start_task(scene.id, Actor::Tick).unwrap_err();
        assert!(
            matches!(
                refused,
                StoreError::Refused {
                    refusal: Refusal::DependencyGone,
                    ..
                }
            ),
            "{refused}"
        );
    }
    let gone = store.gone_dependency(&scene).unwrap().unwrap();
    assert_eq!(gone.id, engine.id, "the gone dependency");
    let refusals = store
        .events(EventFilter {
            task: Some(scene.id),
            limit: 100,
        })
        .unwrap()
        .iter()
        .filter(|event| event.kind == "refused")
        .count();
    assert_eq!(refusals, 1, "logged on change only");
}

fn live_session(store: &mut Store, config: &Config, slug: &str, number: u32) -> (Task, String) {
    let task = create(store, config, "me-sim", slug);
    store.start_task(task.id, Actor::Tick).unwrap();
    let session = NewSession {
        id: format!("0b6c1d2e-0000-4000-8000-0000000000{number:02}"),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: format!("me-sim-{slug}"),
        host: "zellij".to_owned(),
        host_workspace: Some("ws-1".to_owned()),
        host_surface: Some(format!("surface:{number}")),
    };
    store.record_session(&session, Actor::Tick).unwrap();
    store
        .set_session_state(&session.id, SessionState::Live, Actor::Hook)
        .unwrap();
    store
        .transition(task.id, &Trigger::SessionStarted(LIVE), Actor::Hook)
        .unwrap();
    (task, session.id)
}

fn workers(store: &Store) -> (u32, u32) {
    let board = store.board(false).unwrap();
    (board.live_workers, board.waiting_workers)
}

#[test]
fn an_idle_session_in_review_or_merged_frees_its_slot() {
    let (mut store, config) = store();
    let (review, review_session) = live_session(&mut store, &config, "sand", 11);
    let (merged, merged_session) = live_session(&mut store, &config, "snow", 12);
    for task in [&review, &merged] {
        store
            .transition(
                task.id,
                &Trigger::ReviewOpened { repo_allowed: true },
                Actor::Hook,
            )
            .unwrap();
    }
    store
        .transition(
            merged.id,
            &Trigger::Merged {
                source: MergeSource::GitHost,
                policy: MergePolicy::Deliver,
            },
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        store.task(review.id).unwrap().state,
        TaskState::InReview,
        "review"
    );
    assert_eq!(
        store.task(merged.id).unwrap().state,
        TaskState::Merged,
        "merged"
    );
    assert_eq!(workers(&store), (2, 0), "both work as far as the slots go");
    assert!(
        store
            .set_session_idle(&review_session, true, Actor::Tick)
            .unwrap(),
        "set"
    );
    assert_eq!(workers(&store), (1, 1), "the review session waits");
    assert!(
        store
            .set_session_idle(&merged_session, true, Actor::Tick)
            .unwrap(),
        "set"
    );
    assert_eq!(workers(&store), (0, 2), "both wait");
    assert!(
        !store
            .set_session_idle(&merged_session, true, Actor::Tick)
            .unwrap(),
        "idempotent"
    );
    assert!(
        store
            .set_session_idle(&merged_session, false, Actor::Hook)
            .unwrap(),
        "cleared"
    );
    assert!(
        !store
            .set_session_idle(&merged_session, false, Actor::Hook)
            .unwrap(),
        "idempotent"
    );
    assert_eq!(workers(&store), (1, 1), "the merged session works again");
    let logged = store
        .events(EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .iter()
        .filter(|event| event.kind == headwork_store::EVENT_SESSION_IDLE)
        .count();
    assert_eq!(logged, 3, "two sets and one clear");
}

#[test]
fn an_idle_mark_on_a_working_task_frees_its_slot() {
    let (mut store, config) = store();
    let (task, session) = live_session(&mut store, &config, "sand", 13);
    assert_eq!(
        store.task(task.id).unwrap().state,
        TaskState::Working,
        "working"
    );
    store.set_session_idle(&session, true, Actor::Tick).unwrap();
    assert_eq!(workers(&store), (0, 1), "a parked working task waits");
}

#[test]
fn the_backlog_migration_renames_the_tables_and_the_event_types_and_keeps_the_rows() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0027_backlog");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO todos (id, project, text, state, owner, task_id, position, created_at, updated_at)
             VALUES (1, 'demo', 'Keep me', 'open', 'user', 7, 1, 't', 't');
         INSERT INTO todo_files (path, imported_at, export_hash, exported_at)
             VALUES ('S:/x/todo.md', 't', 'abc', '2026-11-26T10:00:00.000Z');
         INSERT INTO todo_files (path, imported_at) VALUES ('S:/x/never.md', 't');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'user', 'todo-added', '{}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'user', 'todo-export-overwrote', '{}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'user', 'todo-export-failed', '{}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'user', 'tick-error', '{}')",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        i64::try_from(MIGRATIONS.len()).unwrap()
    );
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let (text, task, status): (String, Option<i64>, String) = conn
        .query_row(
            "SELECT text, task_id, status FROM backlog_items WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (text.as_str(), task, status.as_str()),
        ("Keep me", None, "backlog"),
        "the item stays; 0031 drops a link to a task the store never had"
    );
    let mut statement = conn.prepare("SELECT type FROM events ORDER BY id").unwrap();
    let kinds: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        kinds,
        [
            "backlog-added",
            "backlog-export-overwrote",
            "backlog-export-failed",
            "tick-error"
        ]
    );
    let old_tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('todos', 'todo_files', 'todos_by_task')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_tables, 0);
    let index: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'backlog_items_by_task'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);
}

#[test]
fn the_status_migration_maps_each_old_state_and_keeps_ids_and_links() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0031_backlog_statuses");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
             VALUES (1, 'me-sim', 'live', 'scene', 'working', 'opus', 'b.md', 't', 't'),
                    (2, 'me-sim', 'over', 'scene', 'closed', 'opus', 'b.md', 't', 't'),
                    (3, 'me-sim', 'gone', 'scene', 'dropped', 'opus', 'b.md', 't', 't'),
                    (4, 'me-sim', 'broke', 'scene', 'failed', 'opus', 'b.md', 't', 't'),
                    (5, 'me-sim', 'wait', 'scene', 'queued', 'opus', 'b.md', 't', 't');
         INSERT INTO backlog_items (id, project, text, state, owner, task_id, position, done_on, done_note, created_at, updated_at)
             VALUES (10, 'me-sim', 'open alone', 'open', 'agent', NULL, 1, NULL, NULL, 't', 't'),
                    (11, 'me-sim', 'open working', 'open', 'agent', 1, 2, NULL, NULL, 't', 't'),
                    (12, 'me-sim', 'open closed', 'open', 'agent', 2, 3, NULL, NULL, 't', 't'),
                    (13, 'me-sim', 'open dropped', 'open', 'agent', 3, 4, NULL, NULL, 't', 't'),
                    (14, 'me-sim', 'open failed', 'open', 'agent', 4, 5, NULL, NULL, 't', 't'),
                    (15, 'me-sim', 'open queued', 'open', 'user', 5, 6, NULL, NULL, 't', 't'),
                    (16, 'me-sim', 'was done', 'done', 'agent', NULL, 7, '2026-11-20', 'PR #1', 't', 't'),
                    (17, 'me-sim', 'was dropped', 'dropped', 'agent', NULL, 8, '2026-11-21', 'no', 't', 't');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'user', 'backlog-dropped', '{\"id\": 17}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'user', 'backlog-moved', '{\"from\": \"a.md\"}');",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    let items = store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap();
    let found: Vec<(i64, &str, Option<i64>)> = items
        .iter()
        .map(|item| {
            (
                item.id,
                item.draft.status.kind().as_str(),
                item.task.as_ref().map(|task| task.id),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (10, "backlog", None),
            (11, "in_progress", Some(1)),
            (12, "backlog", Some(2)),
            (13, "backlog", Some(3)),
            (14, "backlog", Some(4)),
            (15, "in_progress", Some(5)),
            (16, "done", None),
            (17, "cancelled", None),
        ]
    );
    let done = items.iter().find(|item| item.id == 16).unwrap();
    assert_eq!(
        (
            done.draft
                .done_on
                .as_ref()
                .map(headwork_core::backlog::BacklogDate::as_str),
            done.draft.done_note.as_deref()
        ),
        (Some("2026-11-20"), Some("PR #1")),
        "the other columns come along"
    );
    assert_eq!(
        items[5].draft.owner,
        headwork_core::backlog::BacklogOwner::User
    );
    let kinds: Vec<String> = store
        .events(EventFilter {
            task: None,
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(
        kinds.contains(&"backlog-dropped".to_owned()),
        "old events stay as written: {kinds:?}"
    );
    assert!(
        kinds.contains(&"backlog-file-moved".to_owned())
            && !kinds.contains(&"backlog-moved".to_owned()),
        "an old file move is renamed so it never reads as an item move: {kinds:?}"
    );
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let index: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'backlog_items_by_task'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(index, 1, "the index is made again");
    let refused = conn.execute("UPDATE backlog_items SET status = 'open' WHERE id = 10", []);
    assert!(refused.is_err(), "the old word is refused by the CHECK");
}

#[test]
fn a_backlog_block_is_all_or_nothing_and_a_bad_row_names_its_item() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0031_backlog_statuses");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO backlog_items (id, project, text, state, owner, position, created_at, updated_at)
             VALUES (10, 'me-sim', 'one', 'open', 'agent', 1, 't', 't');",
    )
    .unwrap();
    drop(conn);
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    for bad in [
        "UPDATE backlog_items SET status = 'blocked' WHERE id = 10",
        "UPDATE backlog_items SET status = 'blocked', blocked_reason = 'event' WHERE id = 10",
        "UPDATE backlog_items SET blocked_reason = 'event', status_before_block = 'backlog' WHERE id = 10",
        "UPDATE backlog_items SET status_before_block = 'backlog' WHERE id = 10",
    ] {
        assert!(
            conn.execute(bad, []).is_err(),
            "a block is all or nothing: {bad}"
        );
    }
    conn.execute(
        "UPDATE backlog_items SET status = 'blocked', blocked_reason = 'event', status_before_block = 'backlog' WHERE id = 10",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE backlog_items SET done_on = 'someday' WHERE id = 10",
        [],
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    let error = store.backlog_item(10).unwrap_err().to_string();
    assert!(error.starts_with("backlog item 10: "), "{error}");
}

#[test]
fn migration_32_reads_existing_items_as_plain_items_with_no_dependencies() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0032_backlog_deps_epics");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at)
             VALUES (1, 'me-sim', 'old one', 'backlog', 'agent', 1, 't', 't'),
                    (2, 'me-sim', 'old two', 'done', 'agent', 2, 't', 't');",
        )
        .unwrap();
    let store = Store::open(&path).unwrap();
    for id in [1, 2] {
        let item = store.backlog_item(id).unwrap();
        assert_eq!(item.kind, headwork_core::backlog::ItemKind::Item, "#{id}");
        assert_eq!(item.parent, None, "#{id}");
        assert!(item.deps.is_empty(), "#{id}");
    }
    let json = serde_json::to_value(store.backlog_item(1).unwrap()).unwrap();
    assert_eq!(json["kind"], "item");
    assert_eq!(json["deps"], serde_json::json!([]));
}

#[test]
fn migration_38_lets_findings_be_reviewer_kept_and_cited_accepted_and_keeps_old_rows() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0038_review_decided");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
             VALUES (1, 'me-sim', 'sand', 'scene', 'working', 'opus', 'b.md', 't', 't');
             INSERT INTO reviews (id, task_id, flow, level, state, requested_at) VALUES (1, 1, 'code', 2, 'asking', 't');
             INSERT INTO review_findings (id, review_id, round, node, severity, summary, scenario, resolution, note, argued)
             VALUES (1, 1, 1, 'n', 'important', 's', 'x', 'asked', NULL, 1),
                    (2, 1, 1, 'n', 'nit', 's', 'x', 'user-kept', 'kept', 0);",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let rows: Vec<(i64, String, i64)> = conn
        .prepare("SELECT id, resolution, argued FROM review_findings ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![(1, "asked".to_owned(), 1), (2, "user-kept".to_owned(), 0)],
        "old rows survive"
    );
    for (id, word) in [(3, "reviewer-kept"), (4, "cited-accepted")] {
        conn.execute(
            "INSERT INTO review_findings (id, review_id, round, node, severity, summary, scenario, resolution)
             VALUES (?1, 1, 1, 'n', 'nit', 's', 'x', ?2)",
            rusqlite::params![id, word],
        )
        .unwrap();
    }
    assert!(
        conn.execute(
            "INSERT INTO review_findings (review_id, round, node, severity, summary, scenario, resolution)
             VALUES (1, 1, 'n', 'nit', 's', 'x', 'bogus')",
            [],
        )
        .is_err(),
        "the check still refuses unknown words"
    );
}

#[test]
fn every_migration_file_is_listed_once_under_its_name() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with('.'))
        .collect();
    files.sort();
    let listed: Vec<String> = MIGRATIONS
        .iter()
        .map(|migration| format!("{}.sql", migration.name))
        .collect();
    assert_eq!(listed, files, "numbered names sort before timed ones");
    for migration in MIGRATIONS {
        let text = std::fs::read_to_string(dir.join(format!("{}.sql", migration.name))).unwrap();
        assert_eq!(migration.sql, text, "{}", migration.name);
    }
}

#[test]
fn a_review_ask_superseded_unanswered_is_lost_with_its_reason_but_a_close_or_an_answer_is_not() {
    let (mut store, task, session) = hook_world();
    let review = |question: &str| NewAsk {
        task_id: Some(task.id),
        session_id: Some(session.clone()),
        kind: AskKind::Review,
        question: question.to_owned(),
        options: vec!["Good, merge".to_owned(), "Drop".to_owned()],
        header: None,
    };
    let answered = store.open_ask(&review("Answered?"), Actor::Hook).unwrap();
    store.answer_ask(answered, "Drop", Actor::User).unwrap();
    store.open_ask(&review("Typed past?"), Actor::Hook).unwrap();
    store
        .supersede_session_asks(&session, Actor::Hook, SupersedeReason::UserTypedPast)
        .unwrap();
    store.open_ask(&review("Closed?"), Actor::Hook).unwrap();
    store
        .supersede_asks(task.id, Actor::Hook, SupersedeReason::TaskClosed)
        .unwrap();
    let lost = store.digest_lost(72).unwrap();
    assert_eq!(lost.len(), 1, "only the ask the user typed past");
    assert_eq!(lost[0].question, "Typed past?", "which ask");
    assert_eq!(lost[0].reason, "the user typed past it", "why");
}

#[test]
fn a_started_wait_is_live_until_it_ends() {
    let (mut store, config) = store();
    let one = create(&mut store, &config, "me-sim", "alpha").id;
    let other = create(&mut store, &config, "me-sim", "beta").id;
    let identity = ProcessIdentity {
        image: "headwork.exe".to_owned(),
        started: 1000,
    };
    let pids = |store: &Store, task| -> Vec<u32> {
        store
            .live_wait_records(task)
            .unwrap()
            .iter()
            .map(|record| record.pid.pid)
            .collect()
    };
    let pr_by_number = WaitedOn::Pr(PrRef::Number(7));
    store
        .wait_started(
            one,
            None,
            41,
            Some(&identity),
            &pr_by_number,
            "--pr 7 --merged",
        )
        .unwrap();
    store
        .wait_started(one, None, 42, None, &WaitedOn::Job(3), "--job 3")
        .unwrap();
    store
        .wait_started(
            other,
            None,
            43,
            Some(&identity),
            &WaitedOn::Review(1),
            "--review 1",
        )
        .unwrap();
    assert_eq!(pids(&store, one), [41, 42], "both started");
    let live = store.live_wait_records(one).unwrap();
    assert_eq!(live[0].pid.identity, Some(identity), "identity kept");
    assert_eq!(live[1].pid.identity, None, "none when it could not be read");
    assert_eq!(live[0].waits_on, Some(pr_by_number), "the target is kept");
    assert_eq!(live[1].waits_on, Some(WaitedOn::Job(3)));
    store.wait_ended(one, None, 41, 0).unwrap();
    assert_eq!(pids(&store, one), [42], "the ended one is gone");
    assert_eq!(pids(&store, other), [43], "per task");
    store
        .wait_started(
            one,
            None,
            41,
            None,
            &WaitedOn::Pr(PrRef::Url("https://github.com/o/r/pull/8".to_owned())),
            "--pr https://github.com/o/r/pull/8 --merged",
        )
        .unwrap();
    let url_wait = store.live_wait_records(one).unwrap().pop().unwrap();
    assert_eq!(
        url_wait.waits_on,
        Some(WaitedOn::Pr(PrRef::Url(
            "https://github.com/o/r/pull/8".to_owned()
        ))),
        "a URL target round-trips"
    );
    store
        .wait_started(one, None, 44, None, &WaitedOn::Task, "--task t --merged")
        .unwrap();
    assert_eq!(
        store
            .live_wait_records(one)
            .unwrap()
            .pop()
            .unwrap()
            .waits_on,
        Some(WaitedOn::Task)
    );
    store.wait_ended(one, None, 44, 0).unwrap();
    assert_eq!(
        pids(&store, one),
        [42, 41],
        "a later wait with a reused pid counts"
    );
}

#[test]
fn a_park_begins_only_from_normal() {
    let (mut store, _) = store();
    let first = store.begin_park(300, Actor::User).unwrap();
    let again = store.begin_park(300, Actor::User);
    assert!(
        matches!(&again, Err(StoreError::ParkRefused(mode)) if mode == "parking"),
        "{again:?}"
    );
    assert_eq!(
        store.current_park().unwrap().unwrap().id,
        first.id,
        "the refused begin left no second park row and kept the machine's"
    );
    assert_eq!(store.machine_mode().unwrap(), MachineMode::Parking);
    store.finish_park(first.id, Actor::User).unwrap();
    assert!(
        matches!(
            store.begin_park(300, Actor::User),
            Err(StoreError::ParkRefused(_))
        ),
        "parked is refused too"
    );
    assert!(
        store.park(first.id + 1).unwrap().is_none(),
        "no refused begin left a row"
    );
}

#[test]
fn an_ask_superseded_because_its_session_was_lost_is_no_loss_and_returns_what_it_asked() {
    let (mut store, task, session) = hook_world();
    store
        .open_ask(
            &NewAsk {
                task_id: Some(task.id),
                session_id: Some(session.clone()),
                kind: AskKind::Review,
                question: "Review it now?".to_owned(),
                options: vec!["Yes".to_owned(), "No".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    let asked = store
        .supersede_session_asks_listed(&session, Actor::Tick, SupersedeReason::SessionLost)
        .unwrap();
    assert_eq!(asked.len(), 1, "one ask");
    assert_eq!(asked[0].0, "Review it now?", "its question");
    assert_eq!(
        SupersedeReason::SessionLost.as_str(),
        "session-lost",
        "word"
    );
    assert!(store.digest_lost(72).unwrap().is_empty(), "no loss");
    assert!(!store.has_waiting_ask(task.id).unwrap(), "no longer waits");
}

fn user_version(path: &Path) -> i64 {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn refusing_to_migrate_leaves_a_store_behind_untouched_and_takes_no_backup() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let from = old_store(&path, newest_migration());
    let before = std::fs::read(&path).unwrap();
    let error = Store::open_with(&path, Migrate::Refuse).unwrap_err();
    assert!(
        matches!(&error, StoreError::MigrationRefused { found, known }
            if *found == from && *known == MIGRATIONS.len()),
        "{error}"
    );
    assert_eq!(user_version(&path), from, "the schema is unchanged");
    assert!(
        !dir.path().join(BACKUP_DIR).exists(),
        "no backup was written"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "the file is byte for byte as it was"
    );
    assert!(
        !dir.path().join("state.db-wal").exists(),
        "WAL was not entered"
    );
}

#[test]
fn refusing_to_migrate_still_opens_a_current_store_and_creates_a_new_one() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let created = Store::open_with(&path, Migrate::Refuse).unwrap();
    assert_eq!(
        created.schema_version().unwrap(),
        i64::try_from(MIGRATIONS.len()).unwrap(),
        "a missing file is created"
    );
    drop(created);
    let reopened = Store::open_with(&path, Migrate::Refuse).unwrap();
    assert_eq!(reopened.backup(), None, "a current store is opened as is");
}

#[test]
fn refusing_to_migrate_still_reports_a_store_that_is_ahead() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);
    let error = Store::open_with(&path, Migrate::Refuse).unwrap_err();
    assert!(
        matches!(error, StoreError::SchemaTooNew { found: 99, .. }),
        "{error}"
    );
}

#[test]
fn a_store_with_an_unknown_migration_is_refused_by_every_open_before_anything_is_written() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    drop(Store::open(&path).unwrap());
    let newest = newest_migration();
    let other = "29990101t0000_of_another_branch";
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE schema_migrations SET name = ?1 WHERE name = ?2",
        [other, newest],
    )
    .unwrap();
    drop(conn);
    for behind in [false, true] {
        if behind {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute(
                "DELETE FROM schema_migrations WHERE name = ?1",
                [MIGRATIONS[MIGRATIONS.len() - 2].name],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", user_version(&path) - 1)
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let refusals = [
            Store::open(&path).map(drop),
            Store::open_with(&path, Migrate::Refuse).map(drop),
            Store::open_read_only(&path).map(drop),
            Store::schema_of(&path).map(drop),
        ];
        for refusal in refusals {
            assert!(
                matches!(&refusal, Err(StoreError::SchemaTooNew { cause: TooNew::Unknown(name), .. }) if name == other),
                "behind {behind}: {refusal:?}"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), before, "behind {behind}");
        assert!(
            !dir.path().join(BACKUP_DIR).exists(),
            "no copy pushes out an older one"
        );
    }
}

#[test]
fn a_store_with_only_the_count_opens_everywhere_and_only_its_own_build_records_the_names() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let mut conn = rusqlite::Connection::open(&path).unwrap();
    let version = count_only_store(&mut conn);
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    drop(conn);
    let current = usize::try_from(version) == Ok(MIGRATIONS.len());
    let names = || -> i64 {
        let conn = rusqlite::Connection::open(&path).unwrap();
        let kept: bool = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'schema_migrations'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if !kept {
            return 0;
        }
        conn.query_row("SELECT count(*) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    let before = std::fs::read(&path).unwrap();
    assert_eq!(Store::schema_of(&path).unwrap(), version);
    match Store::open_read_only(&path) {
        Ok(store) => assert!(current && store.schema_version().unwrap() == version),
        Err(error) => assert!(
            !current && matches!(error, StoreError::SchemaBehind { .. }),
            "{error}"
        ),
    }
    match Store::open_with(&path, Migrate::Refuse) {
        Ok(store) => assert!(current && store.schema_version().unwrap() == version),
        Err(error) => assert!(
            !current && matches!(error, StoreError::MigrationRefused { .. }),
            "{error}"
        ),
    }
    assert_eq!(names(), 0, "another build records nothing");
    assert_eq!(std::fs::read(&path).unwrap(), before, "nor writes anything");

    let store = Store::open(&path).unwrap();
    assert_eq!(store.backup().is_some(), !current, "a copy only to migrate");
    drop(store);
    assert_eq!(usize::try_from(user_version(&path)), Ok(MIGRATIONS.len()));
    assert_eq!(usize::try_from(names()), Ok(MIGRATIONS.len()));
}

#[test]
fn processes_that_open_an_older_store_at_once_name_and_migrate_it_once() {
    const OPENERS: usize = 6;
    let dir = common::tempdir();
    for (before, projects) in [("0001_initial", 0), ("0060_pr_comments", 1)] {
        let path = dir.path().join(format!("{before}.db"));
        if projects == 1 {
            old_store(&path, before);
        }
        let start = std::sync::Barrier::new(OPENERS);
        std::thread::scope(|scope| {
            let openers: Vec<_> = (0..OPENERS)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        Store::open(&path).map(|store| store.schema_version().unwrap())
                    })
                })
                .collect();
            for opener in openers {
                let version = opener.join().unwrap();
                assert!(
                    matches!(version, Ok(found) if usize::try_from(found) == Ok(MIGRATIONS.len())),
                    "{before}: {version:?}"
                );
            }
        });
        let conn = rusqlite::Connection::open(&path).unwrap();
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        };
        assert_eq!(
            usize::try_from(count("schema_migrations")).unwrap(),
            MIGRATIONS.len()
        );
        assert_eq!(count("projects"), projects, "{before}: the data is kept");
    }
}

fn ask_for(store: &mut Store, task: &Task, session: Option<&str>) -> headwork_store::AskId {
    store
        .open_ask(
            &NewAsk {
                task_id: Some(task.id),
                session_id: session.map(str::to_owned),
                kind: AskKind::Question,
                question: "Ship?".to_owned(),
                options: vec!["Ship it".to_owned(), "Drop it".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap()
}

#[test]
fn an_ask_is_open_for_the_session_or_the_task() {
    let (mut store, task, id) = hook_world();
    assert!(!store.ask_open(&id, Some(task.id)).unwrap(), "no ask");
    let own = ask_for(&mut store, &task, Some(&id));
    assert!(
        store.ask_open(&id, Some(task.id)).unwrap(),
        "an ask of the session"
    );
    assert!(
        store.ask_open(&id, None).unwrap(),
        "an ask of the session, no task given"
    );
    store.answer_ask(own, "Ship it", Actor::Hook).unwrap();
    assert!(!store.ask_open(&id, Some(task.id)).unwrap(), "answered");
    ask_for(&mut store, &task, None);
    assert!(
        store.ask_open(&id, Some(task.id)).unwrap(),
        "an ask of the task raised with no session"
    );
    assert!(
        !store.ask_open(&id, None).unwrap(),
        "without the task only the session's asks count"
    );
}

fn keyed_start(key: &str) -> serde_json::Value {
    serde_json::json!({ "tool": "Bash", "background": true, "key": key })
}

fn notice(agent: &str, is_final: bool) -> serde_json::Value {
    serde_json::json!({ "notification": true, "agent": agent, "final": is_final })
}

#[test]
fn a_keyed_background_start_stays_live_until_its_own_final_notice_or_stop() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    assert!(!store.background_live(&id).unwrap(), "nothing started");
    event("prompt", serde_json::json!({ "notification": false }));
    event("tool-used", keyed_start("b1"));
    assert!(store.background_live(&id).unwrap(), "a keyed start is live");
    event("prompt", serde_json::json!({ "notification": false }));
    assert!(
        store.background_live(&id).unwrap(),
        "live across a user prompt"
    );
    event("prompt", notice("b2", true));
    assert!(
        store.background_live(&id).unwrap(),
        "a notice for another id"
    );
    event("prompt", notice("b1", false));
    assert!(
        store.background_live(&id).unwrap(),
        "a Monitor event is no end"
    );
    event("prompt", notice("b1", true));
    assert!(
        !store.background_live(&id).unwrap(),
        "a final notice of the same id closes it"
    );
    event("tool-used", keyed_start("m1"));
    assert!(store.background_live(&id).unwrap(), "another start");
    event(
        "tool-used",
        serde_json::json!({ "tool": "TaskStop", "stopped": "m1" }),
    );
    assert!(!store.background_live(&id).unwrap(), "a stop closes it");
}

#[test]
fn an_unkeyed_background_start_lasts_for_the_turn() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event("prompt", serde_json::json!({ "notification": false }));
    event(
        "tool-used",
        serde_json::json!({ "tool": "Bash", "background": true }),
    );
    assert!(store.background_live(&id).unwrap(), "unkeyed start is live");
    event(
        "prompt",
        serde_json::json!({ "notification": true, "final": true }),
    );
    assert!(
        !store.background_live(&id).unwrap(),
        "a final notice closes it"
    );
    event(
        "tool-used",
        serde_json::json!({ "tool": "Bash", "background": true }),
    );
    assert!(store.background_live(&id).unwrap(), "a second start");
    event("prompt", serde_json::json!({ "notification": false }));
    assert!(
        !store.background_live(&id).unwrap(),
        "forgotten after a user prompt"
    );
}

#[test]
fn an_unkeyed_start_past_the_age_still_takes_its_own_final_notice() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    let config = config();
    store.sync_projects(&config).unwrap();
    let task = create(&mut store, &config, "me-sim", "sand");
    let id = "0b6c1d2e-0000-4000-8000-0000000000cc";
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(id), kind, &data)
            .unwrap();
    };
    let start =
        |label: &str| serde_json::json!({ "tool": "Bash", "background": true, "label": label });
    event("prompt", serde_json::json!({ "notification": false }));
    event("tool-used", start("old"));
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-120 seconds') WHERE type = 'tool-used'",
            [],
        )
        .unwrap();
    event("tool-used", start("new"));
    let labels = || -> Vec<Option<String>> {
        store
            .background_open(id, 60)
            .unwrap()
            .into_iter()
            .map(|work| work.label)
            .collect()
    };
    assert_eq!(labels(), [Some("new".to_owned())], "the old one is too old");
    event(
        "prompt",
        serde_json::json!({ "notification": true, "final": true }),
    );
    assert_eq!(
        labels(),
        [Some("new".to_owned())],
        "the notice was the old one's"
    );
}

#[test]
fn a_final_notice_closes_the_keyed_start_and_then_the_unkeyed_one() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event("prompt", serde_json::json!({ "notification": false }));
    event("tool-used", keyed_start("b1"));
    event(
        "tool-used",
        serde_json::json!({ "tool": "Bash", "background": true }),
    );
    event("prompt", notice("b1", true));
    assert!(
        store.background_live(&id).unwrap(),
        "the keyed start is closed, the unkeyed one still runs"
    );
    event("prompt", notice("unknown", true));
    assert!(
        !store.background_live(&id).unwrap(),
        "a notice of an unknown id closes the unkeyed start"
    );
}

#[test]
fn neutral_and_non_final_notices_do_not_close_an_unkeyed_start() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event("prompt", serde_json::json!({ "notification": false }));
    event(
        "tool-used",
        serde_json::json!({ "tool": "Bash", "background": true }),
    );
    event(
        "prompt",
        serde_json::json!({ "notification": true, "agent": "x", "final": true, "neutral": true }),
    );
    assert!(store.background_live(&id).unwrap(), "a neutral notice");
    event(
        "prompt",
        serde_json::json!({ "notification": true, "agent": "y", "final": false }),
    );
    assert!(store.background_live(&id).unwrap(), "a non-final notice");
}

#[test]
fn a_notice_lists_every_keyed_start_it_ends() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event("tool-used", keyed_start("b1"));
    event("tool-used", keyed_start("b2"));
    event(
        "prompt",
        serde_json::json!({ "notification": true, "agent": "b9", "final": true, "ended": ["b1"] }),
    );
    assert!(store.background_live(&id).unwrap(), "b2 still runs");
    event(
        "prompt",
        serde_json::json!({ "notification": true, "agent": "b9", "final": true, "ended": ["b2"] }),
    );
    assert!(!store.background_live(&id).unwrap(), "both ended");
}

#[test]
fn a_keyed_start_older_than_the_age_limit_is_over() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    let config = config();
    store.sync_projects(&config).unwrap();
    let task = create(&mut store, &config, "me-sim", "sand");
    let id = "0b6c1d2e-0000-4000-8000-0000000000bb";
    store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: "me-sim-sand".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: Some("surf-1".to_owned()),
            },
            Actor::User,
        )
        .unwrap();
    store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(id),
            "tool-used",
            &keyed_start("b1"),
        )
        .unwrap();
    assert!(store.background_live(id).unwrap(), "fresh");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?1) WHERE type = 'tool-used'",
        [format!(
            "-{} seconds",
            headwork_store::BACKGROUND_MAX_AGE + 60
        )],
    )
    .unwrap();
    assert!(!store.background_live(id).unwrap(), "past the age limit");
}

#[test]
fn a_session_end_closes_the_keyed_starts_before_it() {
    let (store, task, id) = hook_world();
    let event = |kind: &str, data: serde_json::Value| {
        store
            .append_event(Actor::Hook, Some(task.id), Some(&id), kind, &data)
            .unwrap();
    };
    event("tool-used", keyed_start("b1"));
    assert!(store.background_live(&id).unwrap(), "live");
    event(
        headwork_store::EVENT_SESSION_END,
        serde_json::json!({ "reason": "clear" }),
    );
    assert!(!store.background_live(&id).unwrap(), "closed by the end");
    event("tool-used", keyed_start("b2"));
    assert!(
        store.background_live(&id).unwrap(),
        "a start after the end counts"
    );
}

#[test]
fn the_events_session_index_is_created_and_its_migration_runs_over_an_existing_one() {
    let dir = common::tempdir();
    for exists in [false, true] {
        let path = dir.path().join(format!("state-{exists}.db"));
        old_store(&path, "0067_events_session");
        let conn = rusqlite::Connection::open(&path).unwrap();
        if exists {
            conn.execute_batch("CREATE INDEX events_session ON events (session_id)")
                .unwrap();
        }
        drop(Store::open(&path).unwrap());
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'events_session' AND tbl_name = 'events'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "existed before: {exists}");
    }
}

#[test]
fn an_ask_of_an_ended_session_that_is_not_the_newest_does_not_count() {
    let (mut store, task, id) = hook_world();
    ask_for(&mut store, &task, Some(&id));
    assert!(store.ask_open(&id, None).unwrap(), "live session");
    store.session_ended(&id, Some(0)).unwrap();
    assert!(
        store.ask_open(&id, None).unwrap(),
        "an ended newest session still counts"
    );
    store
        .record_session(
            &NewSession {
                id: "0b6c1d2e-0000-4000-8000-0000000000cc".to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: "me-sim-sand".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: Some("surf-2".to_owned()),
            },
            Actor::User,
        )
        .unwrap();
    assert!(
        !store.ask_open(&id, None).unwrap(),
        "ended and no longer the newest"
    );
}

fn file_store(dir: &tempfile::TempDir) -> (Store, Config, std::path::PathBuf) {
    let path = dir.path().join("state.db");
    let config = config();
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config).unwrap();
    (store, config, path)
}

fn set_state(path: &Path, task: &Task, state: &str) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE tasks SET state = ?1 WHERE id = ?2",
            rusqlite::params![state, task.id.0],
        )
        .unwrap();
}

#[test]
fn find_task_takes_a_bare_slug_when_one_live_task_has_it() {
    let (mut store, config) = store();
    let made = create(&mut store, &config, "me-sim", "i878-short-names");
    create(&mut store, &config, "me-sim", "other");
    assert_eq!(
        store.find_task("i878-short-names").unwrap().unwrap().id,
        made.id,
        "bare slug"
    );
    assert_eq!(
        store
            .find_task("me-sim-i878-short-names")
            .unwrap()
            .unwrap()
            .id,
        made.id,
        "full name"
    );
    assert_eq!(
        store
            .find_task("me-sim/i878-short-names")
            .unwrap()
            .unwrap()
            .id,
        made.id,
        "slash form"
    );
    assert!(
        store.find_task("nothing-here").unwrap().is_none(),
        "unknown"
    );
}

#[test]
fn find_task_refuses_a_bare_slug_of_two_projects_and_names_them() {
    let (mut store, config) = store();
    create(&mut store, &config, "me-sim", "shared");
    create(&mut store, &config, "me-studio", "shared");
    let error = store.find_task("shared").unwrap_err();
    assert!(
        matches!(
            &error,
            StoreError::AmbiguousSlug { slug, candidates }
                if slug == "shared" && candidates == "me-sim-shared, me-studio-shared"
        ),
        "{error:?}"
    );
    assert!(
        store.find_task("me-sim-shared").unwrap().is_some(),
        "the full name still works"
    );
}

#[test]
fn find_task_falls_back_to_the_closed_task_of_the_one_project_that_has_the_slug() {
    let dir = common::tempdir();
    let (mut store, config, path) = file_store(&dir);
    let old = create(&mut store, &config, "me-sim", "done-work");
    set_state(&path, &old, "closed");
    assert_eq!(
        store.find_task("done-work").unwrap().unwrap().id,
        old.id,
        "one closed task"
    );
    let live = create(&mut store, &config, "me-studio", "done-work");
    assert_eq!(
        store.find_task("done-work").unwrap().unwrap().id,
        live.id,
        "the live one wins over a closed one elsewhere"
    );
    set_state(&path, &live, "closed");
    assert!(
        matches!(
            store.find_task("done-work"),
            Err(StoreError::AmbiguousSlug { .. })
        ),
        "closed in two projects"
    );
}

#[test]
fn the_installed_commit_is_read_from_the_newest_update_event() {
    let (store, _) = store();
    let tell = |data: serde_json::Value| {
        store
            .append_event(Actor::Tick, None, None, "update-installed", &data)
            .unwrap();
        store.installed_commit().unwrap()
    };
    assert_eq!(store.installed_commit().unwrap(), None, "no event");
    assert_eq!(
        tell(serde_json::json!({ "to": "2026.12.1 (abc123, schema 9)" })).as_deref(),
        Some("abc123"),
        "the to line of an older event"
    );
    assert_eq!(
        tell(serde_json::json!({ "to": "x (abc123, schema 9)", "commit": "def456" })).as_deref(),
        Some("def456"),
        "the commit field wins"
    );
    assert_eq!(
        tell(serde_json::json!({ "to": "0.1.0 (dev, schema 9)", "commit": null })),
        None,
        "a dev build"
    );
    assert_eq!(
        tell(serde_json::json!({ "commit": "not hex!" })),
        None,
        "not a commit"
    );
}

#[test]
fn the_runaway_and_reap_migration_resolves_their_open_findings_only() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0083_retire_runaway_and_reap");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO findings (key, rule, detail, first_at) VALUES
             ('runaway:a', 'runaway', '{}', 'now'), ('reap-stray:1', 'reap-stray', '{}', 'now'),
             ('disk-warn:c', 'disk-warn', '{}', 'now');",
    )
    .unwrap();
    drop(conn);
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let texts = |sql: &str| -> Vec<String> {
        let mut statement = conn.prepare(sql).unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert_eq!(
        texts("SELECT key FROM findings WHERE resolved_at IS NULL"),
        ["disk-warn:c"]
    );
    assert_eq!(
        texts(
            "SELECT json_extract(data, '$.key') FROM events WHERE type = 'finding-cleared' ORDER BY id"
        ),
        ["runaway:a", "reap-stray:1"]
    );
}

#[test]
fn the_ask_kind_migration_keeps_every_ask_and_allows_input() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0074_ask_kind_input");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO asks (kind, question, options, state, created_at, header)
         VALUES ('question', 'Which?', '[\"A\"]', 'open', 'now', 'H');",
    )
    .unwrap();
    drop(conn);
    drop(Store::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let kept: (String, String, Option<String>) = conn
        .query_row("SELECT kind, question, header FROM asks", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert_eq!(
        kept,
        (
            "question".to_owned(),
            "Which?".to_owned(),
            Some("H".to_owned())
        ),
        "kept"
    );
    conn.execute(
        "INSERT INTO asks (kind, question, options, state, created_at) VALUES ('input', 'Text?', '[]', 'open', 'now')",
        [],
    )
    .unwrap();
}

#[test]
fn a_store_holding_events_of_the_deleted_restart_ladder_still_opens_and_reads() {
    let config = config();
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let would = concat!("would-", "ladder");
    let task = {
        let mut store = Store::open(&path).unwrap();
        store.sync_projects(&config).unwrap();
        let task = create(&mut store, &config, "me-sim", "sand");
        for (kind, data) in [
            ("ladder", serde_json::json!({ "rung": "opus-retry" })),
            (would, serde_json::json!({ "rung": "failed" })),
            ("finding", serde_json::json!({ "rule": "ladder-step" })),
            ("finding", serde_json::json!({ "rule": "task-failed" })),
        ] {
            store
                .append_event(Actor::Tick, Some(task.id), None, kind, &data)
                .unwrap();
        }
        task
    };
    let store = Store::open(&path).unwrap();
    let events = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 4,
        })
        .unwrap();
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, ["ladder", would, "finding", "finding"]);
    assert_eq!(events.last().unwrap().data["rule"], "task-failed");
}

#[test]
fn the_park_cause_migration_reads_the_old_notes_of_parked_jobs() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    old_store(&path, "0082_job_park_cause");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO jobs (id, project, label, park_policy, argv, cwd, state, log_path, started_at, note)
             VALUES (1, 'me-sim', 'a', 'rerun', '[]', '.', 'parked', 'l', 't', 'lost: the process ended'),
                    (2, 'me-sim', 'b', 'rerun', '[]', '.', 'parked', 'l', 't', 'stopped by its session'),
                    (3, 'me-sim', 'c', 'rerun', '[]', '.', 'parked', 'l', 't', 'stopped for the park'),
                    (4, 'me-sim', 'd', 'rerun', '[]', '.', 'parked', 'l', 't', NULL),
                    (5, 'me-sim', 'e', 'rerun', '[]', '.', 'done', 'l', 't', 'stopped by its session');",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    let cause = |id| store.job(id).unwrap().unwrap().park_cause;
    assert_eq!(cause(1), Some(ParkCause::Lost));
    assert_eq!(cause(2), Some(ParkCause::Stopped));
    assert_eq!(cause(3), Some(ParkCause::Park));
    assert_eq!(cause(4), Some(ParkCause::Park));
    assert_eq!(cause(5), None, "a job that is not parked has no cause");
    let conn = rusqlite::Connection::open(&path).unwrap();
    let stored: Option<String> = conn
        .query_row("SELECT park_cause FROM jobs WHERE id = 5", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(stored, None);
}

#[test]
fn the_newest_placement_of_a_surface_wins_over_an_older_live_session() {
    let (mut store, _) = store();
    let record = |store: &mut Store, id: &str| {
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role: Role::Console,
                    rc_name: id.to_owned(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
    };
    let held = |store: &Store, id: &str| {
        let (row, _) = store.session(id).unwrap().unwrap();
        (row.host_workspace, row.host_surface)
    };
    let place = Place {
        workspace: "ws-1",
        surface: "surf-1",
        pane: None,
        kind: None,
    };
    record(&mut store, "older");
    record(&mut store, "newer");
    store
        .set_session_place("older", &place, Actor::User)
        .unwrap();
    store
        .set_session_place("newer", &place, Actor::User)
        .unwrap();
    assert_eq!(held(&store, "older"), (None, None), "the older lost it");
    let taken: Vec<_> = store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == headwork_store::EVENT_PLACE_TAKEN)
        .collect();
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0].session_id.as_deref(), Some("older"), "whose");
    assert_eq!(
        taken[0].data,
        serde_json::json!({ "surface": "surf-1", "by": "newer" })
    );
    store
        .set_session_surface("older", "surf-1", Actor::User)
        .unwrap();
    assert_eq!(held(&store, "older"), (None, None), "not taken back");
    assert_eq!(held(&store, "newer").1.as_deref(), Some("surf-1"), "kept");
    record(&mut store, "newest");
    store
        .set_session_surface("newest", "surf-1", Actor::User)
        .unwrap();
    assert_eq!(held(&store, "newest").1.as_deref(), Some("surf-1"), "taken");
    assert_eq!(held(&store, "newer"), (None, None), "the newer lost it");
}

#[test]
fn a_resumed_console_takes_its_surface_back_from_a_later_recorded_row() {
    let (mut store, _) = store();
    for id in ["resumed", "later"] {
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role: Role::Console,
                    rc_name: id.to_owned(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
    }
    let surface = |store: &Store, id: &str| store.session(id).unwrap().unwrap().0.host_surface;
    store
        .set_session_surface("later", "surf-1", Actor::User)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    store.session_resumed("resumed", Actor::User).unwrap();
    store
        .set_session_surface("resumed", "surf-1", Actor::User)
        .unwrap();
    assert_eq!(
        surface(&store, "resumed").as_deref(),
        Some("surf-1"),
        "taken back"
    );
    assert_eq!(surface(&store, "later"), None, "the later row lost it");
}

#[test]
fn a_read_only_open_reads_and_never_writes() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    drop(Store::open(&path).unwrap());
    let store = Store::open_read_only(&path).unwrap();
    assert_eq!(store.last_event_id().unwrap(), 0, "reads");
    assert!(
        store
            .append_event(Actor::User, None, None, "probe", &serde_json::json!({}))
            .is_err(),
        "writes are refused"
    );
}

#[test]
fn a_read_only_open_refuses_an_older_schema() {
    let dir = common::tempdir();
    let path = dir.path().join("old.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 3).unwrap();
    drop(conn);
    assert!(
        matches!(
            Store::open_read_only(&path),
            Err(StoreError::SchemaBehind { found: 3, .. })
        ),
        "older schema"
    );
}

fn show_as(store: &mut Store, task: &Task, id: &str, rc_name: &str) {
    let session = NewSession {
        id: id.to_owned(),
        task_id: Some(task.id),
        role: Role::Worker,
        rc_name: rc_name.to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    store.record_session(&session, Actor::Tick).unwrap();
}

#[test]
fn find_task_takes_the_name_a_session_shows_and_prefers_the_live_one() {
    let dir = common::tempdir();
    let (mut store, config, path) = file_store(&dir);
    let old = create(&mut store, &config, "me-sim", "i7-old");
    show_as(&mut store, &old, "s-old", "7 Enforce six ready guard rules");
    set_state(&path, &old, "closed");
    let found = |store: &Store| {
        store
            .find_task("7 Enforce six ready guard rules")
            .unwrap()
            .map(|task| task.id)
    };
    assert_eq!(found(&store), Some(old.id), "the one task that showed it");
    let live = create(&mut store, &config, "me-sim", "i7-new");
    show_as(
        &mut store,
        &live,
        "s-live",
        "7 Enforce six ready guard rules",
    );
    assert_eq!(found(&store), Some(live.id), "the live one");
    let twin = create(&mut store, &config, "me-studio", "i7-twin");
    show_as(
        &mut store,
        &twin,
        "s-twin",
        "7 Enforce six ready guard rules",
    );
    let error = store
        .find_task("7 Enforce six ready guard rules")
        .unwrap_err();
    assert!(
        matches!(&error, StoreError::AmbiguousSlug { .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().starts_with("`7 Enforce"),
        "no slug claimed: {error}"
    );
}

#[test]
fn find_task_takes_the_newest_closed_task_of_a_shown_name_and_no_dropped_or_failed_one() {
    let dir = common::tempdir();
    let (mut store, config, path) = file_store(&dir);
    let name = "7 Enforce six ready guard rules";
    let mut shown = Vec::new();
    for (project, slug) in [
        ("me-sim", "i7-first"),
        ("me-studio", "i7-second"),
        ("me-sim", "i7-third"),
        ("me-sim", "i7-fourth"),
    ] {
        let task = create(&mut store, &config, project, slug);
        show_as(&mut store, &task, &format!("s-{slug}"), name);
        show_as(&mut store, &task, &format!("s-{slug}-resumed"), name);
        set_state(&path, &task, "closed");
        shown.push(task.id);
    }
    let found = |store: &Store| store.find_task(name).unwrap().map(|task| task.id);
    assert_eq!(found(&store), Some(shown[3]), "the newest closed one");
    let tasks: Vec<Task> = shown.iter().map(|id| store.task(*id).unwrap()).collect();
    set_state(&path, &tasks[3], "failed");
    set_state(&path, &tasks[2], "dropped");
    assert_eq!(found(&store), Some(shown[1]), "the newest closed one");
    set_state(&path, &tasks[1], "failed");
    set_state(&path, &tasks[0], "dropped");
    assert_eq!(found(&store), None, "as by its slug");
}
