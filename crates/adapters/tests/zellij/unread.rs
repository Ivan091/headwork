use headwork_adapters::host::{HostError, SurfaceId, TerminalHost, WorkspaceId};

use crate::common;
use crate::support::{
    CLIENTS_HEADER, CLIENTS_ONE, Recorder, TIMED_OUT, host, json_pane, listing, live, ready,
};

fn program() -> String {
    listing(&[json_pane(
        0,
        "claude",
        Some("claude"),
        (0, 1, 50, 48),
        "Idle",
    )])
}

/// The listing of the sessions, then the panes of `alpha`, a failure or an answer for `broken`, the panes of `last`.
fn with_broken(broken: Result<&str, &str>) -> Recorder {
    let listing = live(&["alpha", "broken", "last"]).text();
    let recorder = Recorder::answering(&[&listing, &program()]);
    let recorder = match broken {
        Ok(text) => recorder.then_answering(text).then_answering(&listing),
        Err(message) => recorder.then_failing(message),
    };
    recorder.then_answering(&program())
}

const FAILURES: [(&str, Result<&str, &str>); 3] = [
    ("timeout", Err("the command timed out")),
    ("failure", Err("boom")),
    ("unparsable", Ok("not json")),
];

#[test]
fn the_listings_leave_out_a_session_that_cannot_be_read_and_keep_the_rest() {
    for (what, broken) in FAILURES {
        let labels = common::tempdir();
        let recorder = with_broken(broken);
        let surfaces: Vec<String> = host(&recorder, labels.path())
            .panes()
            .unwrap()
            .into_iter()
            .map(|pane| pane.surface.0)
            .collect();
        assert_eq!(surfaces, ["alpha:0", "last:0"], "{what}");

        let recorder = with_broken(broken);
        let states: Vec<String> = host(&recorder, labels.path())
            .surface_states()
            .unwrap()
            .into_iter()
            .map(|state| state.surface.0)
            .collect();
        assert_eq!(states, ["alpha:0", "last:0"], "{what}");
    }
}

#[test]
fn a_session_that_cannot_be_read_is_named_with_its_reason() {
    for (what, broken) in FAILURES {
        let labels = common::tempdir();
        let recorder = with_broken(broken);
        let unread = host(&recorder, labels.path()).unread_sessions().unwrap();
        let names: Vec<&str> = unread.iter().map(|one| one.session.as_str()).collect();
        assert_eq!(names, ["broken"], "{what}");
        assert!(!unread[0].reason.is_empty(), "{what}");

        let recorder = with_broken(broken);
        assert!(
            host(&recorder, labels.path())
                .unreachable_sessions()
                .unwrap()
                .is_empty(),
            "{what}: it is not refused"
        );
    }
}

#[test]
fn a_surface_of_a_session_that_cannot_be_read_is_unknown_not_gone() {
    for (what, broken) in FAILURES {
        let labels = common::tempdir();
        let listing = live(&["broken"]).text();
        let recorder = Recorder::answering(&[&listing]);
        let recorder = match broken {
            Ok(text) => recorder.then_answering(text).then_answering(&listing),
            Err(message) => recorder.then_failing(message),
        };
        let asked =
            host(&recorder, labels.path()).ensure_reachable(&SurfaceId("broken:0".to_owned()));
        assert!(
            matches!(&asked, Err(error @ HostError::Unreadable { session, .. })
                if session == "broken" && error.is_unknown() && error.forbids_fallback()),
            "{what}: {asked:?}"
        );
    }
}

#[test]
fn a_pass_asks_a_session_that_cannot_be_read_once() {
    let labels = common::tempdir();
    let listing = live(&["broken"]).text();
    let recorder = Recorder::answering(&[&listing]).then_failing("boom");
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    let panes = zellij.panes().unwrap();
    assert!(panes.is_empty(), "{panes:?}");
    assert_eq!(zellij.unread_sessions().unwrap().len(), 1);
    zellij.end_pass();
    let asked = recorder
        .calls()
        .iter()
        .filter(|call| call.contains("list-panes"))
        .count();
    assert_eq!(asked, 1, "{:?}", recorder.calls());
}

fn asked(recorder: &Recorder, what: &str) -> usize {
    recorder
        .calls()
        .iter()
        .filter(|call| call.contains(what))
        .count()
}

#[test]
fn a_write_in_a_pass_does_not_make_a_session_that_cannot_be_read_asked_again() {
    let labels = common::tempdir();
    let listing = live(&["broken", "other"]).text();
    let recorder = Recorder::answering(&[&listing])
        .then_failing("boom")
        .then_answering(&program())
        .then_answering("")
        .then_answering(&listing)
        .then_answering(&program());
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    zellij.panes().unwrap();
    zellij
        .close_surface(&SurfaceId("other:0".to_owned()))
        .unwrap();
    let panes = zellij.panes().unwrap();
    zellij.end_pass();
    assert_eq!(panes.len(), 1, "{panes:?}");
    assert_eq!(
        asked(&recorder, "-s broken action list-panes"),
        1,
        "{:?}",
        recorder.calls()
    );
}

#[test]
fn a_killed_session_is_no_longer_remembered_as_unreadable() {
    let labels = common::tempdir();
    let listing = live(&["broken"]).text();
    let recorder = Recorder::answering(&[&listing])
        .then_failing("boom")
        .then_answering("")
        .then_answering("")
        .then_answering(&listing)
        .then_answering(&program());
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    assert_eq!(zellij.panes().unwrap().len(), 0);
    zellij
        .close_workspace(&WorkspaceId("broken".to_owned()))
        .unwrap();
    let panes = zellij.panes().unwrap();
    zellij.end_pass();
    assert_eq!(panes.len(), 1, "{:?}", recorder.calls());
}

#[test]
fn a_tab_of_a_session_that_cannot_be_read_is_unknown_and_asked_once_a_pass() {
    for one in [false, true] {
        for (what, broken) in FAILURES {
            let labels = common::tempdir();
            let listing = live(&["hw"]).text();
            let recorder = Recorder::answering(&[&listing]);
            let recorder = match broken {
                Ok(text) => recorder.then_answering(text).then_answering(&listing),
                Err(message) => recorder.then_failing(message),
            };
            let zellij = host(&recorder, labels.path());
            let zellij = if one {
                zellij.with_one_session()
            } else {
                zellij.with_project_sessions(true)
            };
            let tab = WorkspaceId("hw#3".to_owned());
            zellij.begin_pass();
            for _ in 0..2 {
                let exists = zellij.workspace_exists(&tab);
                assert!(
                    matches!(&exists, Err(HostError::Unreadable { session, .. }) if session == "hw"),
                    "{what}: {exists:?}"
                );
            }
            zellij.end_pass();
            assert_eq!(asked(&recorder, "list-tabs"), 1, "{what}");
        }
    }
}

#[test]
fn a_tab_of_a_session_that_is_gone_does_not_exist() {
    let labels = common::tempdir();
    let recorder =
        Recorder::answering(&[&live(&["hw"]).text()]).then_failing("Session 'hw' not found");
    let exists = host(&recorder, labels.path())
        .with_project_sessions(true)
        .workspace_exists(&WorkspaceId("hw#3".to_owned()));
    assert!(matches!(exists, Ok(false)), "{exists:?}");
}

#[test]
fn a_listing_that_times_out_stays_a_timeout() {
    let labels = common::tempdir();
    let recorder = Recorder::default().always_failing(TIMED_OUT);
    let zellij = host(&recorder, labels.path());
    zellij.begin_pass();
    for _ in 0..2 {
        let surfaces = zellij.surfaces(&WorkspaceId("hw".to_owned()));
        assert!(
            matches!(&surfaces, Err(error @ HostError::Unreadable { .. }) if error.is_timeout()),
            "{surfaces:?}"
        );
    }
    zellij.end_pass();

    let recorder = Recorder::default().then_failing("boom");
    let surfaces = host(&recorder, labels.path()).surfaces(&WorkspaceId("hw".to_owned()));
    assert!(
        matches!(&surfaces, Err(error) if !error.is_timeout()),
        "{surfaces:?}"
    );
}

#[test]
fn a_notice_reaches_the_sessions_after_one_that_fails() {
    for panes_fail in [false, true] {
        let labels = common::tempdir();
        let recorder = Recorder::answering(&["broken\nok\n"]);
        let recorder = if panes_fail {
            recorder.then_answering(CLIENTS_ONE).then_failing("boom")
        } else {
            recorder.then_failing("boom")
        };
        let recorder = recorder
            .then_answering(CLIENTS_ONE)
            .then_answering(&ready());
        host(&recorder, labels.path()).notify("hi").unwrap();
        assert_eq!(
            asked(&recorder, "-s ok prompt notify"),
            1,
            "{:?}",
            recorder.calls()
        );
    }
}

#[test]
fn a_notice_that_reaches_nobody_returns_the_failure_of_a_session() {
    for panes_fail in [false, true] {
        let labels = common::tempdir();
        let recorder = Recorder::answering(&["broken\nquiet\n"]);
        let recorder = if panes_fail {
            recorder.then_answering(CLIENTS_ONE).then_failing("boom")
        } else {
            recorder.then_failing("boom")
        };
        let recorder = recorder.then_answering(CLIENTS_HEADER);
        let error = host(&recorder, labels.path()).notify("hi").unwrap_err();
        let shown = error.to_string();
        assert!(
            shown.contains("boom") && !shown.contains("No user is attached"),
            "{shown}"
        );
    }
}
