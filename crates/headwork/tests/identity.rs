//! `Identity::at_session` and `Identity::of_session`: who acts, read from the store without writing it.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork::home::Home;
use headwork::ops::identity::Identity;
use headwork_core::{Actor, Role};
use headwork_store::{NewSession, Store};

fn home(root: &Path) -> Home {
    Home::at(Some(root.to_path_buf())).unwrap()
}

fn record(root: &Path, id: &str, role: Role) {
    let mut store = Store::open(&root.join("state.db")).unwrap();
    store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: None,
                role,
                rc_name: id.to_owned(),
                host: "fake".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
}

fn actor(root: &Path, session: Option<&str>) -> Actor {
    Identity::at_session(&home(root), session.map(str::to_owned)).actor()
}

#[test]
fn a_named_session_without_a_store_acts_as_a_worker() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(actor(root.path(), Some("s-1")), Actor::Worker);
    assert!(!root.path().join("state.db").exists());
}

#[test]
fn no_session_acts_as_the_user_and_creates_no_store() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(actor(root.path(), None), Actor::User);
    assert!(
        !root.path().join("state.db").exists(),
        "no store is created"
    );
}

#[test]
fn an_empty_session_acts_as_the_user() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(actor(root.path(), Some("")), Actor::User);
    record(root.path(), "s-1", Role::Worker);
    assert_eq!(actor(root.path(), Some("")), Actor::User);
}

#[test]
fn a_recorded_worker_acts_as_a_worker() {
    let root = tempfile::tempdir().unwrap();
    record(root.path(), "s-1", Role::Worker);
    assert_eq!(actor(root.path(), Some("s-1")), Actor::Worker);
}

#[test]
fn a_recorded_orchestrator_acts_as_the_orchestrator() {
    let root = tempfile::tempdir().unwrap();
    record(root.path(), "s-1", Role::Orchestrator);
    let identity = Identity::at_session(&home(root.path()), Some("s-1".to_owned()));
    assert_eq!(identity.actor(), Actor::Orchestrator);
    assert_eq!(identity.session(), Some("s-1"));
    assert_eq!(identity.role(), Some(Role::Orchestrator));
}

#[test]
fn an_unknown_session_acts_as_a_worker_with_no_role() {
    let root = tempfile::tempdir().unwrap();
    record(root.path(), "s-1", Role::Orchestrator);
    let identity = Identity::at_session(&home(root.path()), Some("nobody".to_owned()));
    assert_eq!(identity.actor(), Actor::Worker);
    assert_eq!(identity.role(), None);
    assert!(identity.is_unknown());
    assert!(!identity.is_unreadable());
    assert_eq!(identity.managed(), None);
}

#[test]
fn an_unreadable_store_is_told_apart_from_an_unknown_session() {
    let garbage = tempfile::tempdir().unwrap();
    std::fs::write(
        garbage.path().join("state.db"),
        b"not a database at all, just bytes",
    )
    .unwrap();
    let identity = Identity::at_session(&home(garbage.path()), Some("s-1".to_owned()));
    assert_eq!(identity.actor(), Actor::Worker);
    assert!(identity.is_unreadable());
    assert!(!identity.is_unknown());
    assert_eq!(identity.role(), None);
}

#[test]
fn an_unreadable_store_makes_a_named_session_a_worker() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir(directory.path().join("state.db")).unwrap();
    assert_eq!(actor(directory.path(), Some("s-1")), Actor::Worker);

    let garbage = tempfile::tempdir().unwrap();
    std::fs::write(
        garbage.path().join("state.db"),
        b"not a database at all, just bytes",
    )
    .unwrap();
    assert_eq!(actor(garbage.path(), Some("s-1")), Actor::Worker);
}

#[test]
fn of_session_reads_an_ended_sessions_role_and_treats_empty_as_no_session() {
    let root = tempfile::tempdir().unwrap();
    record(root.path(), "s-1", Role::Orchestrator);
    let mut store = Store::open(&root.path().join("state.db")).unwrap();
    store.session_ended("s-1", Some(0)).unwrap();
    assert_eq!(
        Identity::of_session(&store, Some("s-1".to_owned())).unwrap(),
        Identity::recorded("s-1", Role::Orchestrator)
    );
    assert_eq!(
        Identity::of_session(&store, Some(String::new())).unwrap(),
        Identity::user()
    );
    assert_eq!(
        Identity::of_session(&store, None).unwrap().actor(),
        Actor::User
    );
}
