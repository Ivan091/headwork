use crate::common;
use crate::support::{Recorder, host, json_pane, listing, live, surface, ws};
use headwork_adapters::host::{Target, TerminalHost};
use std::path::Path;

fn reads(recorder: &Recorder, verb: &str) -> usize {
    recorder
        .calls()
        .iter()
        .filter(|call| call.contains(verb))
        .count()
}

fn one_session() -> Recorder {
    let panes = listing(&[json_pane(0, "bash", Some("claude"), (0, 1, 50, 48), "Idle")]);
    let sessions = live(&["hw"]).text();
    Recorder::answering(&[
        &sessions, &panes, &sessions, &panes, &sessions, &panes, &sessions, &panes,
    ])
}

#[test]
fn without_a_pass_every_listing_asks_zellij_again() {
    let labels = common::tempdir();
    let recorder = one_session();
    let zellij = host(&recorder, labels.path());
    zellij.panes().unwrap();
    zellij.panes().unwrap();
    assert_eq!(
        reads(&recorder, "list-sessions"),
        2,
        "{:?}",
        recorder.calls()
    );
    assert_eq!(reads(&recorder, "list-panes"), 2, "{:?}", recorder.calls());
}

#[test]
fn within_a_pass_the_sessions_and_the_panes_of_each_session_are_read_once() {
    let labels = common::tempdir();
    let recorder = one_session();
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    zellij.panes().unwrap();
    zellij.panes().unwrap();
    zellij.surfaces(&ws()).unwrap();
    assert!(zellij.workspace_exists(&ws()).unwrap());
    assert_eq!(
        reads(&recorder, "list-sessions"),
        1,
        "{:?}",
        recorder.calls()
    );
    assert_eq!(reads(&recorder, "list-panes"), 1, "{:?}", recorder.calls());
}

#[test]
fn a_pane_changing_call_drops_the_snapshot() {
    let labels = common::tempdir();
    let panes = listing(&[json_pane(0, "bash", Some("claude"), (0, 1, 50, 48), "Idle")]);
    let sessions = live(&["hw"]).text();
    let recorder = Recorder::answering(&[&sessions, &panes, "", &sessions, &panes]);
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    zellij.panes().unwrap();
    zellij.close_surface(&surface(0)).unwrap();
    zellij.panes().unwrap();
    zellij.panes().unwrap();
    let calls = recorder.calls();
    assert!(
        calls.iter().any(|call| call.contains("close-pane")),
        "the pane was closed: {calls:?}"
    );
    assert_eq!(
        reads(&recorder, "list-sessions"),
        2,
        "read before and after the close only: {calls:?}"
    );
}

#[test]
fn ending_the_pass_forgets_the_snapshot() {
    let labels = common::tempdir();
    let recorder = one_session();
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    zellij.panes().unwrap();
    zellij.end_pass();
    zellij.panes().unwrap();
    assert_eq!(
        reads(&recorder, "list-sessions"),
        2,
        "{:?}",
        recorder.calls()
    );
}

fn starts_a_session_whose_first_pane_listing_is_empty(recorder: &Recorder) {
    let labels = common::tempdir();
    let zellij = host(recorder, labels.path());
    zellij.begin_pass();
    let (workspace, created) = zellij.ensure_workspace("hw", Path::new("work")).unwrap();
    assert_eq!(workspace, ws(), "{:?}", recorder.calls());
    assert!(created, "{:?}", recorder.calls());
    assert_eq!(reads(recorder, "list-panes"), 2, "{:?}", recorder.calls());
}

#[test]
fn within_a_pass_the_wait_for_a_new_session_asks_zellij_again() {
    let empty = listing(&[]);
    let panes = listing(&[json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]);
    let sessions = live(&["other"]).text();
    starts_a_session_whose_first_pane_listing_is_empty(&Recorder::answering(&[
        &sessions, &empty, &panes,
    ]));
}

#[test]
fn within_a_pass_the_wait_for_a_recreated_exited_session_asks_zellij_again() {
    let empty = listing(&[]);
    let panes = listing(&[json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]);
    let sessions = live(&[]).exited(&["hw"]).text();
    let recorder = Recorder::answering(&[&sessions, "", &empty, &panes]);
    starts_a_session_whose_first_pane_listing_is_empty(&recorder);
    let calls = recorder.calls();
    assert!(
        calls.iter().any(|call| call == "delete-session hw"),
        "{calls:?}"
    );
}

#[test]
fn within_a_pass_the_look_for_a_run_pane_asks_zellij_again() {
    let labels = common::tempdir();
    let empty = listing(&[]);
    let panes = listing(&[json_pane(3, "task", Some("claude"), (0, 1, 50, 48), "Idle")]);
    let recorder = Recorder::answering(&["", &empty, &panes]);
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    let pane = zellij
        .spawn(
            &ws(),
            Path::new("work"),
            "task",
            &["claude".to_owned()],
            &Target::Tab,
        )
        .unwrap();
    assert_eq!(pane.surface, surface(3), "{:?}", recorder.calls());
    assert_eq!(reads(&recorder, "list-panes"), 2, "{:?}", recorder.calls());
}

#[test]
fn within_a_pass_a_session_that_ended_while_listed_is_judged_by_a_fresh_session_list() {
    let labels = common::tempdir();
    let before = live(&["hw"]).text();
    let after = live(&["other"]).text();
    let recorder = Recorder::answering(&[&before, "not json", &after]);
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    assert!(zellij.workspace_exists(&ws()).unwrap());
    assert_eq!(
        zellij.surfaces(&ws()).unwrap(),
        Vec::new(),
        "{:?}",
        recorder.calls()
    );
}
