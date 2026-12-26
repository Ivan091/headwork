//! The queries behind the tick's nudges: a job that ended, or a dependency that merged, while the session sat quiet.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::time::Duration;

use headwork_core::config::ParkPolicy;
use headwork_core::{Actor, Config, JobMove, PermissionMode, ProjectName, Role, Slug, TaskRequest};
use headwork_store::{NewJob, NewSession, NewTask, Store, Task, TaskId};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    task_after(store, config, slug, None)
}

fn task_after(store: &mut Store, config: &Config, slug: &str, after: Option<TaskId>) -> Task {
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
                depends_on: after,
                permission_mode: PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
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

fn pause() {
    std::thread::sleep(Duration::from_millis(30));
}

fn job(store: &mut Store, task: &Task) -> i64 {
    let argv = vec!["train".to_owned()];
    store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "me-sim",
                label: "training",
                park_policy: ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap()
}

fn merged_event(store: &Store, task: &Task) {
    store
        .append_event(
            Actor::Tick,
            Some(task.id),
            None,
            "transition",
            &serde_json::json!({ "from": "in_review", "to": "merged" }),
        )
        .unwrap();
}

#[test]
fn a_job_that_ended_after_the_last_event_of_the_session_is_found() {
    for (state, failed) in [(JobMove::Done, false), (JobMove::Failed, true)] {
        let (mut store, config) = store();
        let lead = task(&mut store, &config, "lead");
        session(&mut store, "s1", &lead);
        store.touch_session("s1").unwrap();
        let id = job(&mut store, &lead);
        pause();
        store.set_job_state(id, state, None, Actor::Worker).unwrap();
        assert_eq!(
            store.job_ended_while_quiet(lead.id, "s1").unwrap(),
            Some((id, failed)),
            "{state:?}"
        );
    }
}

#[test]
fn a_job_that_ended_before_the_last_event_of_the_session_is_not_found() {
    let (mut store, config) = store();
    let lead = task(&mut store, &config, "lead");
    session(&mut store, "s1", &lead);
    let id = job(&mut store, &lead);
    store
        .set_job_state(id, JobMove::Done, None, Actor::Worker)
        .unwrap();
    pause();
    store.touch_session("s1").unwrap();
    assert_eq!(
        store.job_ended_while_quiet(lead.id, "s1").unwrap(),
        None,
        "the session moved on after the job ended"
    );
}

#[test]
fn a_running_job_and_a_session_without_events_have_no_ended_job() {
    let (mut store, config) = store();
    let lead = task(&mut store, &config, "lead");
    session(&mut store, "s1", &lead);
    let id = job(&mut store, &lead);
    store
        .set_job_state(id, JobMove::Done, None, Actor::Worker)
        .unwrap();
    assert_eq!(
        store.job_ended_while_quiet(lead.id, "s1").unwrap(),
        None,
        "a session that never logged an event has none"
    );
    pause();
    store.touch_session("s1").unwrap();
    pause();
    job(&mut store, &lead);
    assert_eq!(
        store.job_ended_while_quiet(lead.id, "s1").unwrap(),
        None,
        "a job that still runs has not ended"
    );
}

#[test]
fn a_dependency_that_merged_after_the_last_event_of_the_session_is_found() {
    let (mut store, config) = store();
    let first = task(&mut store, &config, "first");
    let second = task_after(&mut store, &config, "second", Some(first.id));
    session(&mut store, "s2", &second);
    store.touch_session("s2").unwrap();
    assert_eq!(
        store
            .dependency_merged_while_quiet(second.id, "s2")
            .unwrap(),
        None,
        "not merged yet"
    );
    pause();
    merged_event(&store, &first);
    assert_eq!(
        store
            .dependency_merged_while_quiet(second.id, "s2")
            .unwrap(),
        Some(first.id),
        "merged while the session sat quiet"
    );
}

#[test]
fn a_dependency_that_merged_before_the_last_event_of_the_session_is_not_found() {
    let (mut store, config) = store();
    let first = task(&mut store, &config, "first");
    let second = task_after(&mut store, &config, "second", Some(first.id));
    session(&mut store, "s2", &second);
    merged_event(&store, &first);
    pause();
    store.touch_session("s2").unwrap();
    assert_eq!(
        store
            .dependency_merged_while_quiet(second.id, "s2")
            .unwrap(),
        None,
        "the session moved on after the merge"
    );
}

#[test]
fn a_task_without_a_dependency_has_no_merged_dependency() {
    let (mut store, config) = store();
    let lone = task(&mut store, &config, "lone");
    session(&mut store, "s3", &lone);
    store.touch_session("s3").unwrap();
    merged_event(&store, &lone);
    assert_eq!(
        store.dependency_merged_while_quiet(lone.id, "s3").unwrap(),
        None,
        "nothing to wait on"
    );
}

fn note(store: &Store, task: &Task, kind: &str) {
    store
        .append_event(
            Actor::Tick,
            Some(task.id),
            None,
            kind,
            &serde_json::json!({}),
        )
        .unwrap();
}

#[test]
fn the_last_event_of_a_kind_is_the_newest_one_of_that_task() {
    let (mut store, config) = store();
    let worker = task(&mut store, &config, "failing");
    let other = task(&mut store, &config, "other");
    let last =
        |store: &Store, task: &Task, kind: &str| store.last_task_event_id(task.id, kind).unwrap();
    assert_eq!(last(&store, &worker, "launch-error"), None, "none yet");
    note(&store, &worker, "launch-error");
    let first = last(&store, &worker, "launch-error").unwrap();
    note(&store, &worker, "launch-retry");
    let retry = last(&store, &worker, "launch-retry").unwrap();
    assert!(retry > first, "{retry} after {first}");
    assert_eq!(
        last(&store, &worker, "launch-error"),
        Some(first),
        "another kind does not count"
    );
    note(&store, &other, "launch-error");
    assert_eq!(
        last(&store, &worker, "launch-error"),
        Some(first),
        "another task's event does not count"
    );
    note(&store, &worker, "launch-error");
    let newest = last(&store, &worker, "launch-error").unwrap();
    assert!(newest > retry, "{newest} after {retry}");
}
