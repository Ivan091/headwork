//! Late answers: Zellij gives up on an action after one second, says its outcome is unknown and carries it out later.

use std::path::Path;
use std::time::Duration;

use headwork_adapters::host::zellij::{LATE_WAIT, Zellij};
use headwork_adapters::host::{HostError, Key, Pane, Target, TerminalHost, WorkspaceId};

use crate::common;
use crate::support::{
    CLIENTS_HEADER, CLIENTS_ONE, Recorder, TIMED_OUT, TestClock, host, json_pane, listing, live,
    projects, ready, surface, tabs, ws,
};

const LATE_RUN: &str = "Action NewTiledPane did not complete within 1s, its outcome is unknown";
const LATE_TAB: &str = "Action NewTab did not complete within 1s, its outcome is unknown";
const LATE_CLIENTS: &str = "Action ListClients did not complete within 1s, its outcome is unknown";

fn pane(id: u32, session: &str) -> String {
    json_pane(
        id,
        "demo/sand",
        Some(&format!(
            "C:/bin/headwork.exe launch --task 7 --session {session}"
        )),
        (0, 24, 80, 24),
        "Idle",
    )
}

fn spawn(zellij: &Zellij<&Recorder>) -> Result<Pane, HostError> {
    let argv = ["headwork", "launch", "--task", "7", "--session", "second"].map(str::to_owned);
    zellij.spawn(
        &ws(),
        Path::new("C:/Code"),
        "demo/sand",
        &argv,
        &Target::Tab,
    )
}

fn open_tab(zellij: &Zellij<&Recorder>) -> Result<(WorkspaceId, bool), HostError> {
    zellij.ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
}

/// The host in each mode that keeps tabs, with the name `alpha` of `proj` gets there.
fn tabbed_hosts<'a>(
    recorder: &'a Recorder,
    labels: &Path,
) -> [(&'static str, Zellij<&'a Recorder>); 2] {
    [
        ("alpha", projects(recorder, labels)),
        ("proj/alpha", host(recorder, labels).with_one_session()),
    ]
}

const BOTH: &str = "proj\nheadwork-all\n";

#[test]
fn a_late_run_uses_the_pane_that_came_up() {
    let labels = common::tempdir();
    let before = listing(&[pane(3, "first")]);
    let after = listing(&[pane(3, "first"), pane(9, "second")]);
    let recorder = Recorder::default()
        .then_failing(LATE_RUN)
        .then_answering(&before)
        .then_failing("Timeout listing panes")
        .then_answering(&after);
    let pane = spawn(&host(&recorder, labels.path())).unwrap();
    assert_eq!(pane.surface, surface(9), "the pane of this start");
    assert_eq!(recorder.asked("-s hw run "), 1, "{:?}", recorder.calls());
}

#[test]
fn a_late_run_whose_pane_does_not_come_up_stays_a_late_answer_and_is_not_sent_again() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("hw")).unwrap();
    std::fs::write(labels.path().join("hw/4.label"), "demo/sand").unwrap();
    let recorder = Recorder::default()
        .then_failing(LATE_RUN)
        .always_answering(&listing(&[pane(3, "first"), pane(4, "second")]));
    let clock = TestClock::default();
    let zellij = host(&recorder, labels.path()).with_clock(Box::new(clock.clone()));
    let error = spawn(&zellij).unwrap_err();
    assert!(error.is_timeout() && !error.cannot_run(), "{error:?}");
    assert_eq!(recorder.asked("-s hw run "), 1, "{:?}", recorder.calls());
    assert_eq!(
        headwork_adapters::host::zellij::Clock::now(&clock),
        LATE_WAIT,
        "looked for all the time"
    );
}

#[test]
fn a_late_new_tab_uses_the_tab_that_came_up_and_makes_no_second() {
    for (hidden, clients) in [(false, CLIENTS_ONE), (true, CLIENTS_HEADER)] {
        for mode in 0..2 {
            let labels = common::tempdir();
            let recorder = Recorder::default();
            let hosts = tabbed_hosts(&recorder, labels.path());
            let (title, zellij) = &hosts[mode];
            let before = tabs(&[(0, 0, "other")]);
            let after = tabs(&[(0, 0, "other"), (4, 1, title)]);
            let mut answers = recorder.answers.borrow_mut();
            answers.extend([Ok(BOTH.to_owned()), Ok(ready()), Ok(before.clone())]);
            answers.push_back(Ok(clients.to_owned()));
            if hidden {
                answers.push_back(Ok(CLIENTS_ONE.to_owned()));
            }
            answers.extend([Err(LATE_TAB.to_owned()), Ok(before), Ok(after)]);
            drop(answers);
            let (id, created) = open_tab(zellij).unwrap();
            assert!(id.as_str().ends_with("#4") && created, "{title}: {id}");
            assert_eq!(recorder.asked("action new-tab"), 1, "{title}");
            assert!(recorder.attached.borrow().is_empty(), "{title}");
            let calls = recorder.calls.borrow();
            let left = calls
                .iter()
                .position(|call| call.starts_with("[client left]"));
            let found = calls.iter().rposition(|call| call.contains("list-tabs"));
            assert_eq!(left.is_some(), hidden, "{calls:?}");
            assert!(
                left.is_none() || left > found,
                "the client stays until the tab is there: {calls:?}"
            );
        }
    }
}

#[test]
fn a_late_new_tab_that_never_comes_up_opens_nothing_else() {
    for mode in 0..2 {
        let labels = common::tempdir();
        let other = tabs(&[(0, 0, "other")]);
        let recorder = Recorder::answering(&[BOTH, &ready(), &other, CLIENTS_ONE])
            .then_failing(LATE_TAB)
            .always_answering(&other);
        let hosts = tabbed_hosts(&recorder, labels.path());
        let (title, zellij) = &hosts[mode];
        let error = open_tab(zellij).unwrap_err();
        assert!(error.is_timeout() && error.forbids_fallback(), "{error:?}");
        assert_eq!(recorder.asked("action new-tab"), 1, "{title}");
        assert!(recorder.attached.borrow().is_empty(), "{title}");
        assert!(zellij.take_notes().is_empty(), "{title}: no fallback note");
    }
}

#[test]
fn late_clients_never_lead_to_a_session_of_its_own() {
    for mode in 0..2 {
        for waiting_for_hidden in [false, true] {
            let labels = common::tempdir();
            let recorder = Recorder::answering(&[BOTH, &ready(), &tabs(&[(0, 0, "other")])]);
            let recorder = if waiting_for_hidden {
                recorder.then_answering(CLIENTS_HEADER)
            } else {
                recorder
            }
            .always_failing(LATE_CLIENTS);
            let hosts = tabbed_hosts(&recorder, labels.path());
            let (title, zellij) = &hosts[mode];
            let error = open_tab(zellij).unwrap_err();
            assert!(error.is_timeout(), "{title}: {error:?}");
            assert!(recorder.attached.borrow().is_empty(), "{title}");
            assert_eq!(recorder.asked("action new-tab"), 0, "{title}");
        }
    }
}

#[test]
fn a_late_rename_of_the_first_tab_is_waited_for() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[
        "",
        &listing(&[json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]),
        &listing(&[json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]),
        &tabs(&[(0, 0, "Tab #1")]),
    ])
    .then_failing("Action RenameTab did not complete within 1s, its outcome is unknown")
    .then_answering(&tabs(&[(0, 0, "Tab #1")]))
    .then_answering(&tabs(&[(0, 0, "alpha")]));
    let (id, created) = open_tab(&projects(&recorder, labels.path())).unwrap();
    assert_eq!((id.as_str(), created), ("proj#0", true), "the first tab");
    assert_eq!(recorder.asked("close-tab-by-id"), 0, "kept");
}

#[test]
fn an_empty_listing_of_a_listed_session_is_asked_again() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["", &live(&["hw"]).text(), &listing(&[pane(3, "first")])]);
    let found = host(&recorder, labels.path()).surfaces(&ws()).unwrap();
    assert_eq!(found, [surface(3)], "the second answer");
    assert_eq!(recorder.asked("list-panes"), 2, "{:?}", recorder.calls());
}

#[test]
fn a_question_is_asked_again_while_the_answer_is_late_and_other_failures_are_not() {
    for (message, asked) in [
        ("Timeout listing panes", 2),
        (LATE_RUN, 2),
        (TIMED_OUT, 2),
        ("boom", 1),
    ] {
        let labels = common::tempdir();
        let recorder = Recorder::default()
            .then_failing(message)
            .then_answering(&listing(&[pane(3, "first")]));
        let found = host(&recorder, labels.path()).surfaces(&ws());
        assert_eq!(found.is_ok(), asked == 2, "{message}: {found:?}");
        assert_eq!(recorder.asked("list-panes"), asked, "{message}");
    }
}

#[test]
fn a_question_is_given_up_after_the_whole_wait() {
    let labels = common::tempdir();
    let recorder = Recorder::default().always_failing("Timeout listing panes");
    let clock = TestClock::default();
    let zellij = host(&recorder, labels.path()).with_clock(Box::new(clock.clone()));
    let error = zellij.surfaces(&ws()).unwrap_err();
    assert!(error.is_timeout() && error.is_unknown(), "{error:?}");
    assert_eq!(
        headwork_adapters::host::zellij::Clock::now(&clock),
        LATE_WAIT,
        "15 s in all"
    );
    assert_eq!(recorder.asked("list-panes"), 11, "growing pauses");
}

#[test]
fn keys_and_a_host_that_may_not_wait_ask_once() {
    let labels = common::tempdir();
    let recorder = Recorder::default().always_failing(LATE_RUN);
    let zellij = host(&recorder, labels.path());
    assert!(zellij.send_key(&surface(3), Key::Enter).is_err(), "late");
    assert_eq!(recorder.asked("send-keys"), 1, "a key is typed once");

    let hook = host(&recorder, labels.path()).with_late_wait(Duration::ZERO);
    assert!(hook.surfaces(&ws()).is_err(), "late");
    assert_eq!(recorder.asked("list-panes"), 1, "a hook asks once");
}

#[test]
fn a_hidden_client_listed_after_a_late_answer_is_used() {
    let labels = common::tempdir();
    let recorder =
        Recorder::answering(&[BOTH, &ready(), &tabs(&[(0, 0, "other")]), CLIENTS_HEADER])
            .then_failing(LATE_CLIENTS)
            .then_answering(CLIENTS_ONE)
            .then_answering("4\n")
            .then_answering(&tabs(&[(0, 0, "other"), (4, 1, "alpha")]));
    let (id, created) = open_tab(&projects(&recorder, labels.path())).unwrap();
    assert_eq!((id.as_str(), created), ("proj#4", true), "the new tab");
}

#[test]
fn a_session_whose_tabs_are_answered_late_is_kept() {
    let labels = common::tempdir();
    let recorder = Recorder::default().always_failing("Timeout listing tabs");
    projects(&recorder, labels.path())
        .close_workspace(&WorkspaceId("unlisted".to_owned()))
        .unwrap();
    assert_eq!(recorder.asked("kill-session"), 0, "it may hold more tabs");
    assert_eq!(recorder.asked("delete-session"), 0, "it may hold more tabs");
}

#[test]
fn a_late_run_is_sent_once_whatever_words_its_program_gets() {
    for word in ["--version", "list-panes", "list-sessions"] {
        let labels = common::tempdir();
        let recorder = Recorder::default()
            .then_failing(LATE_RUN)
            .always_answering("[]");
        let argv = ["tool".to_owned(), word.to_owned()];
        let answer = host(&recorder, labels.path()).spawn(
            &ws(),
            Path::new("C:/Code"),
            word,
            &argv,
            &Target::Tab,
        );
        assert!(answer.is_err(), "{word}: no pane came up");
        assert_eq!(recorder.asked("-s hw run "), 1, "{word}");
    }
}
