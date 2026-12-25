use headwork_adapters::host::{HostError, SurfaceId, TerminalHost};

use crate::common;
use crate::support::{Recorder, host, json_pane, listing, live};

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
