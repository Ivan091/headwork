use std::path::Path;
use std::time::Duration;

use crate::common;
use crate::support::{
    CLIENTS_HEADER, CLIENTS_ONE, Recorder, TIMED_OUT, host, json_pane, listing, pane_in_tab,
    plugin, projects, ready, surface, tabbed, tabs, ws,
};
use headwork_adapters::host::zellij::{EVENT_SESSION_CLOSED, EVENT_SHARED_SESSION_KEPT, Zellij};
use headwork_adapters::host::{PaneId, Target, TerminalHost, WorkspaceId};

#[test]
fn a_group_is_ignored_while_project_sessions_are_off() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["other\n", &ready(), &ready()]);
    let (id, created) = host(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        (id.as_str(), created),
        ("alpha", true),
        "a session of its own"
    );
    assert_eq!(
        recorder.attached.borrow().as_slice(),
        ["alpha in C:/Code"],
        "attached under the title"
    );
}

#[test]
fn a_tab_with_the_title_in_the_project_session_is_found_even_when_marked() {
    let labels = common::tempdir();
    let listed = tabs(&[(0, 0, "other"), (6, 1, "alpha \u{b7} needs you")]);
    let recorder = Recorder::answering(&["proj\n", &ready(), &listed, &pane_in_tab(6)]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#6", false), "found");
    assert!(
        !recorder.calls().iter().any(|call| call.contains("new-tab")),
        "no tab made: {:?}",
        recorder.calls()
    );
}

#[test]
fn a_project_tab_of_an_entered_session_is_not_touched() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("proj")).unwrap();
    std::fs::write(labels.path().join("proj/.entered"), b"").unwrap();
    let listed = tabs(&[(0, 0, "other"), (6, 1, "alpha")]);
    let recorder = Recorder::answering(&["proj\n", &ready(), &listed, &pane_in_tab(6)]);
    projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert!(
        !recorder
            .calls
            .borrow()
            .iter()
            .any(|call| call.starts_with("[touch]")),
        "no touch: {:?}",
        recorder.calls.borrow()
    );
}

#[test]
fn the_control_tab_is_a_session_of_its_own_while_project_sessions_are_off() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["other\n", &ready(), &ready()]);
    let (id, created) = host(&recorder, labels.path())
        .ensure_control_tab("headwork desk", "desk", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        (id.as_str(), created),
        ("headwork-desk", true),
        "the role's own session"
    );
    assert_eq!(
        recorder.attached.borrow().as_slice(),
        ["headwork-desk in C:/Code"],
        "attached under the workspace name"
    );
}

#[test]
fn control_tabs_share_one_session_with_a_tab_each() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "desk")]);
    let after = tabs(&[(0, 0, "desk"), (3, 1, "console")]);
    let recorder = Recorder::answering(&[
        "headwork-control\n",
        &ready(),
        &before,
        CLIENTS_ONE,
        "3\n",
        &after,
    ]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_control_tab("headwork console", "console", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        (id.as_str(), created),
        ("headwork-control#3", true),
        "new tab"
    );
    assert!(
        recorder.calls().contains(
            &"-s headwork-control action new-tab --name console --cwd C:/Code --no-focus"
                .to_owned()
        ),
        "new-tab line: {:?}",
        recorder.calls()
    );
}

#[test]
fn a_control_tab_opened_with_no_client_goes_through_a_hidden_client_and_stays_a_tab() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "desk")]);
    let after = tabs(&[(0, 0, "desk"), (3, 1, "console")]);
    let recorder = Recorder::answering(&[
        "headwork-control\n",
        &ready(),
        &before,
        CLIENTS_HEADER,
        CLIENTS_ONE,
        "3\n",
        &after,
    ]);
    let zellij = projects(&recorder, labels.path());
    let (id, created) = zellij
        .ensure_control_tab("headwork console", "console", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        (id.as_str(), created),
        ("headwork-control#3", true),
        "a tab of the control session"
    );
    assert!(
        recorder
            .calls()
            .contains(&"[hidden client] headwork-control".to_owned()),
        "hidden client: {:?}",
        recorder.calls()
    );
    assert!(zellij.take_notes().is_empty(), "no fallback note");
}

#[test]
fn an_open_control_tab_is_found_again() {
    let labels = common::tempdir();
    let listed = tabs(&[(0, 0, "desk"), (3, 1, "console \u{b7} needs you")]);
    let recorder = Recorder::answering(&["headwork-control\n", &ready(), &listed, &pane_in_tab(3)]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_control_tab("headwork console", "console", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        (id.as_str(), created),
        ("headwork-control#3", false),
        "found"
    );
}

#[test]
fn a_fresh_project_session_renames_its_first_tab() {
    let labels = common::tempdir();
    let first = tabs(&[(0, 0, "Tab #1")]);
    let recorder = Recorder::answering(&["other\n", &ready(), &ready(), &first]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#0", true), "first tab");
    assert_eq!(
        recorder.attached.borrow().as_slice(),
        ["proj in C:/Code"],
        "attached"
    );
    assert_eq!(
        recorder.calls().last().unwrap(),
        "-s proj action rename-tab-by-id 0 alpha",
        "renamed"
    );
}

#[test]
fn a_new_tab_is_made_through_the_attached_client() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "other")]);
    let after = tabs(&[(0, 0, "other"), (4, 1, "alpha")]);
    let recorder = Recorder::answering(&["proj\n", &ready(), &before, CLIENTS_ONE, "4\n", &after]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#4", true), "new tab");
    let calls = recorder.calls();
    assert!(
        calls.contains(&"-s proj action new-tab --name alpha --cwd C:/Code --no-focus".to_owned()),
        "new-tab line: {calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call.starts_with("[hidden client]")),
        "no hidden client: {calls:?}"
    );
}

#[test]
fn a_hidden_client_is_started_when_none_is_attached() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "other")]);
    let after = tabs(&[(0, 0, "other"), (4, 1, "alpha")]);
    let recorder = Recorder::answering(&[
        "proj\n",
        &ready(),
        &before,
        CLIENTS_HEADER,
        CLIENTS_ONE,
        "4\n",
        &after,
    ]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#4", true), "new tab");
    let calls = recorder.calls();
    let hidden = calls
        .iter()
        .position(|call| call == "[hidden client] proj")
        .unwrap();
    assert!(
        calls
            .get(hidden + 2)
            .unwrap()
            .ends_with("new-tab --name alpha --cwd C:/Code --no-focus"),
        "new-tab after the client attached: {calls:?}"
    );
}

#[test]
fn a_new_tab_that_never_appears_falls_back_to_a_session_of_its_own() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "other")]);
    let recorder = Recorder::answering(&[
        "proj\n",
        &ready(),
        &before,
        CLIENTS_ONE,
        "4\n",
        &before,
        &before,
        CLIENTS_ONE,
        "4\n",
        &before,
        &before,
        "proj\n",
        &ready(),
        &ready(),
    ]);
    let zellij = projects(&recorder, labels.path());
    let (id, created) = zellij
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("alpha", true), "own session");
    let notes = zellij.take_notes();
    assert!(
        notes.len() == 1 && notes.first().unwrap().contains("proj"),
        "one note naming the project session: {notes:?}"
    );

    let blind = Recorder {
        no_hidden_client: true,
        ..Recorder::answering(&[
            "proj\n",
            &ready(),
            &before,
            CLIENTS_HEADER,
            "proj\n",
            &ready(),
            &ready(),
        ])
    };
    let zellij = projects(&blind, labels.path());
    let (id, created) = zellij
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("alpha", true), "own session");
    assert_eq!(zellij.take_notes().len(), 1, "one note");
}

#[test]
fn workspaces_list_tabs_only_with_project_sessions() {
    let labels = common::tempdir();
    let listed = tabs(&[(0, 0, "alpha"), (1, 1, "beta \u{b7} needs you")]);
    let on = Recorder::answering(&["hw\n", &listed]);
    let found = projects(&on, labels.path()).workspaces().unwrap();
    let shown: Vec<(&str, &str)> = found
        .iter()
        .map(|workspace| (workspace.id.as_str(), workspace.title.as_str()))
        .collect();
    assert_eq!(
        shown,
        [("hw", "hw"), ("hw#0", "alpha"), ("hw#1", "beta")],
        "session and tabs"
    );

    let off = Recorder::answering(&["hw\n", &ready()]);
    let found = host(&off, labels.path()).workspaces().unwrap();
    assert_eq!(found.len(), 1, "only the session");
    assert_eq!(
        off.calls(),
        ["list-sessions -n", "-s hw action list-panes --json --all"],
        "asked only whether it can be reached: no list-tabs call"
    );
}

#[test]
fn surfaces_and_the_layout_of_a_tab_hold_only_its_panes() {
    let labels = common::tempdir();
    let both = listing(&[
        plugin(),
        tabbed(&json_pane(0, "a", None, (0, 1, 50, 48), "Idle"), 0),
        tabbed(&json_pane(1, "b", Some("x"), (0, 1, 25, 48), "Idle"), 1),
        tabbed(&json_pane(2, "c", Some("x"), (25, 1, 25, 48), "Idle"), 1),
    ]);
    let recorder = Recorder::answering(&[&both, &both]);
    let zellij = projects(&recorder, labels.path());
    let tab = WorkspaceId("hw#1".to_owned());
    assert_eq!(
        zellij.surfaces(&tab).unwrap(),
        [surface(1), surface(2)],
        "surfaces"
    );
    let cells = zellij.layout(&tab).unwrap().cells();
    let panes: Vec<&str> = cells.iter().map(|cell| cell.pane.as_str()).collect();
    assert_eq!(panes, ["hw:1", "hw:2"], "layout cells");
}

#[test]
fn spawn_into_a_tab_names_the_tab_and_keeps_the_pane_flags() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["terminal_5\n", "terminal_6\n"]);
    let zellij = projects(&recorder, labels.path());
    let tab = WorkspaceId("hw#1".to_owned());
    let argv = vec!["x".to_owned()];
    let pane = zellij
        .spawn(&tab, Path::new("C:/c"), "a", &argv, &Target::Tab)
        .unwrap();
    assert_eq!(pane.surface, surface(5), "surface in the session");
    zellij
        .spawn(
            &tab,
            Path::new("C:/c"),
            "b",
            &argv,
            &Target::Pane {
                pane: PaneId("hw:5".to_owned()),
                replace_tab: true,
            },
        )
        .unwrap();
    assert_eq!(
        recorder.calls(),
        [
            "-s hw run --close-on-exit --no-focus --cwd C:/c --name a --tab-id 1 -- x",
            "[pane 5] -s hw run --close-on-exit --no-focus --cwd C:/c --name b --in-place --close-replaced-pane -- x",
        ],
        "tab run, then in place"
    );
}

#[test]
fn closing_a_tab_leaves_the_session_and_its_labels() {
    let labels = common::tempdir();
    let dir = labels.path().join("hw");
    std::fs::create_dir_all(&dir).unwrap();
    let recorder = Recorder::default();
    projects(&recorder, labels.path())
        .close_workspace(&WorkspaceId("hw#2".to_owned()))
        .unwrap();
    assert_eq!(
        recorder.calls(),
        ["-s hw action close-tab-by-id 2"],
        "only the tab goes"
    );
    assert!(dir.exists(), "labels stay");
}

#[test]
fn a_bare_shared_session_is_never_ended_with_project_sessions() {
    let labels = common::tempdir();
    for session in ["headwork", "me-sim", "headwork-control"] {
        let recorder = Recorder::default();
        let zellij =
            projects(&recorder, labels.path()).with_shared_sessions(["headwork", "me-sim"]);
        zellij
            .close_workspace(&WorkspaceId(session.to_owned()))
            .unwrap();
        assert!(
            recorder.calls().is_empty(),
            "{session}: nothing closed: {:?}",
            recorder.calls()
        );
        assert!(
            zellij
                .take_notes()
                .iter()
                .any(|note| note.contains(session)),
            "{session}: a note says why"
        );
        assert!(
            zellij
                .take_events()
                .iter()
                .any(|event| event.kind == EVENT_SHARED_SESSION_KEPT),
            "{session}: an event records it"
        );
    }
}

#[test]
fn a_bare_task_session_is_still_ended_with_project_sessions() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[&tabs(&[(0, 0, "headwork-item-816-fix")])]);
    let zellij = projects(&recorder, labels.path()).with_shared_sessions(["headwork"]);
    zellij
        .close_workspace(&WorkspaceId("headwork-item-816-fix".to_owned()))
        .unwrap();
    let texts: Vec<String> = zellij
        .take_events()
        .into_iter()
        .filter(|event| event.kind == EVENT_SESSION_CLOSED)
        .map(|event| event.text)
        .collect();
    assert_eq!(
        texts,
        [
            "headwork-item-816-fix: kill-session",
            "headwork-item-816-fix: delete-session"
        ],
        "each close is an event"
    );
    assert_eq!(
        recorder.calls(),
        [
            "-s headwork-item-816-fix action list-tabs -j",
            "kill-session headwork-item-816-fix",
            "delete-session headwork-item-816-fix"
        ],
        "the task's own fallback session goes"
    );
}

#[test]
fn a_bare_session_with_several_tabs_is_kept_though_no_project_names_it() {
    let labels = common::tempdir();
    let listed = tabs(&[(0, 0, "alpha"), (3, 1, "beta")]);
    let recorder = Recorder::answering(&[&listed]);
    let zellij = projects(&recorder, labels.path());
    zellij
        .close_workspace(&WorkspaceId("renamed-project".to_owned()))
        .unwrap();
    assert_eq!(
        recorder.calls(),
        ["-s renamed-project action list-tabs -j"],
        "only the tabs were read"
    );
    assert!(
        zellij
            .take_events()
            .iter()
            .any(|event| event.kind == EVENT_SHARED_SESSION_KEPT),
        "an event records it"
    );
}

#[test]
fn a_project_session_is_ended_when_sessions_are_per_workspace() {
    let labels = common::tempdir();
    let recorder = Recorder::default();
    host(&recorder, labels.path())
        .with_shared_sessions(["headwork"])
        .close_workspace(&WorkspaceId("headwork".to_owned()))
        .unwrap();
    assert_eq!(
        recorder.calls(),
        ["kill-session headwork", "delete-session headwork"],
        "one session per workspace: the session is the workspace"
    );
}

fn new_tabs(recorder: &Recorder) -> usize {
    recorder
        .calls()
        .iter()
        .filter(|call| call.contains("action new-tab"))
        .count()
}

fn falls_back(recorder: &Recorder, zellij: &Zellij<&Recorder>) {
    let (id, created) = zellij
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("alpha", true), "own session");
    let notes = zellij.take_notes();
    assert!(
        notes.len() == 1 && notes.first().unwrap().contains("proj"),
        "one note naming the project session: {notes:?}"
    );
    assert_eq!(
        recorder.attached.borrow().last().unwrap(),
        "alpha in C:/Code",
        "attached under the title"
    );
}

#[test]
fn panes_of_a_project_session_belong_to_their_tab() {
    let labels = common::tempdir();
    let shown = listing(&[
        plugin(),
        tabbed(
            &json_pane(3, "x", Some("claude"), (0, 1, 50, 48), "Idle"),
            1,
        ),
    ]);
    let recorder = Recorder::answering(&["hw\n", &shown]);
    let found = projects(&recorder, labels.path()).panes().unwrap();
    assert_eq!(found.len(), 1, "one program");
    assert_eq!(
        found.first().unwrap().workspace,
        Some(WorkspaceId("hw#1".to_owned())),
        "workspace is the tab"
    );
}

#[test]
fn workspaces_skip_a_session_whose_tabs_cannot_be_listed() {
    let labels = common::tempdir();
    let listed = tabs(&[(0, 0, "alpha")]);
    let recorder = Recorder::answering(&["a\nb\nc\n"])
        .then_failing("No session named \"a\" found.")
        .then_failing("boom")
        .then_answering(&listed);
    let found = projects(&recorder, labels.path()).workspaces().unwrap();
    let ids: Vec<&str> = found
        .iter()
        .map(|workspace| workspace.id.as_str())
        .collect();
    assert_eq!(ids, ["a", "b", "c", "c#0"], "the others are still listed");
}

#[test]
fn no_attached_user_in_list_clients_means_no_client() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "other")]);
    let after = tabs(&[(0, 0, "other"), (4, 1, "alpha")]);
    let recorder = Recorder::answering(&["proj\n", &ready(), &before])
        .then_failing("No user is attached to this session")
        .then_answering(CLIENTS_ONE)
        .then_answering("4\n")
        .then_answering(&after);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#4", true), "new tab");
    assert!(
        recorder
            .calls()
            .contains(&"[hidden client] proj".to_owned()),
        "hidden client: {:?}",
        recorder.calls()
    );
}

#[test]
fn a_hidden_client_that_never_attaches_falls_back_to_a_session_of_its_own() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "other")]);
    let recorder = Recorder::answering(&[
        "proj\n",
        &ready(),
        &before,
        CLIENTS_HEADER,
        CLIENTS_HEADER,
        "proj\n",
        &ready(),
        &ready(),
    ]);
    let zellij = projects(&recorder, labels.path()).with_client_wait(Duration::ZERO);
    falls_back(&recorder, &zellij);
    assert!(
        recorder
            .calls()
            .contains(&"[hidden client] proj".to_owned()),
        "hidden client started: {:?}",
        recorder.calls()
    );
}

#[test]
fn unparseable_new_tab_output_counts_as_no_tab() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "other")]);
    let recorder = Recorder::answering(&[
        "proj\n",
        &ready(),
        &before,
        CLIENTS_ONE,
        "oops\n",
        &before,
        CLIENTS_ONE,
        "oops\n",
        &before,
        "proj\n",
        &ready(),
        &ready(),
    ]);
    let zellij = projects(&recorder, labels.path());
    falls_back(&recorder, &zellij);
    assert_eq!(new_tabs(&recorder), 2, "tried twice");
}

#[test]
fn a_tab_is_found_by_title_after_a_lying_id_without_a_second_new_tab() {
    let labels = common::tempdir();
    let before = tabs(&[(0, 0, "other")]);
    let titled = tabs(&[(0, 0, "other"), (7, 1, "alpha")]);
    let recorder = Recorder::answering(&[
        "proj\n",
        &ready(),
        &before,
        CLIENTS_ONE,
        "4\n",
        &before,
        &titled,
    ]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#7", true), "found by title");
    assert_eq!(new_tabs(&recorder), 1, "one new-tab call");
}

#[test]
fn a_fresh_session_whose_first_tab_cannot_be_renamed_closes_only_that_tab_before_the_fallback() {
    let labels = common::tempdir();
    let first = tabs(&[(0, 0, "Tab #1")]);
    let recorder = Recorder::answering(&["other\n", &ready(), &ready(), &first])
        .then_failing("boom")
        .then_answering("")
        .then_answering("other\n")
        .then_answering(&ready())
        .then_answering(&ready())
        .then_answering("");
    let zellij = projects(&recorder, labels.path());
    falls_back(&recorder, &zellij);
    let calls = recorder.calls();
    assert!(
        calls.contains(&"-s proj action close-tab-by-id 0".to_owned()),
        "the tab it made is closed: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.starts_with("kill-session") || call.starts_with("delete-session")),
        "no session is ended, a listing may have missed a live one: {calls:?}"
    );
}

#[test]
fn a_workspace_exists_when_its_session_and_tab_do() {
    let labels = common::tempdir();
    let listed = tabs(&[(1, 0, "alpha")]);
    let tab = |id: &str| WorkspaceId(id.to_owned());

    let session = Recorder::answering(&["hw\n"]);
    assert!(
        host(&session, labels.path())
            .workspace_exists(&ws())
            .unwrap(),
        "session present"
    );
    let present = Recorder::answering(&["hw\n", &listed]);
    assert!(
        host(&present, labels.path())
            .workspace_exists(&tab("hw#1"))
            .unwrap(),
        "tab present with project sessions off"
    );
    let absent = Recorder::answering(&["hw\n", &listed]);
    assert!(
        !host(&absent, labels.path())
            .workspace_exists(&tab("hw#2"))
            .unwrap(),
        "tab absent"
    );
    let missing = Recorder::answering(&["other\n"]);
    assert!(
        !host(&missing, labels.path())
            .workspace_exists(&tab("hw#1"))
            .unwrap(),
        "session missing"
    );
    assert_eq!(
        missing.calls(),
        ["list-sessions -n"],
        "no list-tabs for a missing session"
    );
}

#[test]
fn the_control_session_and_the_role_workspace_sessions_are_ended_and_nothing_else() {
    let labels = common::tempdir();
    let listed = "headwork-control [Created 1h ago]\nheadwork-desk [Created 1h ago] (EXITED - attach to resurrect)\n\
                  headwork-item-1-fix [Created 1h ago]\nheadwork [Created 1h ago]\n";
    let recorder = Recorder::answering(&[listed]);
    let ended = projects(&recorder, labels.path())
        .end_control_sessions(&["headwork desk", "headwork console"])
        .unwrap();
    assert_eq!(
        ended,
        ["headwork-control", "headwork-desk"],
        "only those that exist"
    );
    assert_eq!(
        recorder.calls(),
        [
            "list-sessions -n",
            "kill-session headwork-control",
            "delete-session headwork-control",
            "kill-session headwork-desk",
            "delete-session headwork-desk",
        ],
        "task and project sessions are left alone"
    );
}

#[test]
fn without_project_sessions_only_the_role_workspace_sessions_are_ended() {
    let labels = common::tempdir();
    let listed = "headwork-control [Created 1h ago]\nheadwork-console [Created 1h ago]\n";
    let recorder = Recorder::answering(&[listed]);
    let ended = host(&recorder, labels.path())
        .end_control_sessions(&["headwork desk", "headwork console"])
        .unwrap();
    assert_eq!(ended, ["headwork-console"]);
}

#[test]
fn a_session_that_will_not_end_does_not_stop_the_others_and_the_ended_ones_are_named() {
    let labels = common::tempdir();
    let listed = "headwork-control [Created 1h ago]\nheadwork-desk [Created 1h ago]\n";
    let recorder = Recorder::answering(&[listed]).then_failing("boom");
    let error = projects(&recorder, labels.path())
        .end_control_sessions(&["headwork desk"])
        .unwrap_err()
        .to_string();
    assert!(error.contains("ended headwork-desk"), "{error}");
    assert!(
        recorder
            .calls()
            .contains(&"delete-session headwork-desk".to_owned()),
        "{:?}",
        recorder.calls()
    );
}

#[test]
fn no_control_session_means_nothing_to_end() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["headwork-item-1-fix [Created 1h ago]\n"]);
    let ended = projects(&recorder, labels.path())
        .end_control_sessions(&["headwork desk"])
        .unwrap();
    assert_eq!(ended, Vec::<String>::new());
    assert_eq!(recorder.calls(), ["list-sessions -n"]);
}

fn tab_pane(tab: u32) -> String {
    tabbed(&json_pane(tab, "bash", None, (0, 1, 50, 48), "Idle"), tab)
}

fn answering(answers: &[String]) -> Recorder {
    Recorder::answering(&answers.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn a_tab_with_no_terminal_beside_a_live_one_is_closed_and_replaced() {
    let labels = common::tempdir();
    let panes = listing(&[tabbed(&plugin(), 6), tab_pane(0)]);
    let mut answers = vec![
        "proj\n".to_owned(),
        panes.clone(),
        tabs(&[(0, 0, "other"), (6, 1, "alpha")]),
    ];
    answers.extend(vec![panes; 26]);
    answers.extend([
        String::new(),
        "proj\n".to_owned(),
        CLIENTS_ONE.to_owned(),
        "7\n".to_owned(),
        tabs(&[(0, 0, "other"), (7, 1, "alpha")]),
    ]);
    let recorder = answering(&answers);
    let zellij = projects(&recorder, labels.path());
    let (id, created) = zellij
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#7", true), "a new tab");
    assert_eq!(
        recorder.asked("action close-tab-by-id 6"),
        1,
        "the dead one"
    );
    assert_eq!(recorder.asked("close-tab-by-id"), 1, "only it");
    assert_eq!(recorder.asked("kill-session"), 0, "the session stays");
    assert!(zellij.take_reset_sessions().is_empty(), "numbers go on");
    let notes = zellij.take_notes();
    assert_eq!(notes.len(), 1, "one note: {notes:?}");
    assert!(notes[0].contains("alpha"), "names the tab: {notes:?}");
}

#[test]
fn closing_a_dead_tab_that_ends_its_session_makes_the_session_again() {
    let labels = common::tempdir();
    let panes = listing(&[tabbed(&plugin(), 6), tab_pane(0)]);
    let mut answers = vec!["proj\n".to_owned(), panes.clone(), tabs(&[(6, 0, "alpha")])];
    answers.extend(vec![panes; 26]);
    answers.extend([
        String::new(),
        "other\n".to_owned(),
        "other\n".to_owned(),
        ready(),
        ready(),
        tabs(&[(0, 0, "Tab #1")]),
    ]);
    let recorder = answering(&answers);
    let zellij = projects(&recorder, labels.path());
    let (id, created) = zellij
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#0", true), "made again");
    assert_eq!(recorder.attached.borrow().as_slice(), ["proj in C:/Code"]);
    assert_eq!(zellij.take_reset_sessions(), ["proj"], "numbers start over");
}

#[test]
fn a_tab_is_reused_when_its_terminal_appears_or_its_panes_cannot_be_listed() {
    let labels = common::tempdir();
    let empty = pane_in_tab(0);
    let healthy = listing(&[tab_pane(0), tab_pane(6)]);
    let listed = tabs(&[(0, 0, "other"), (6, 1, "alpha")]);
    let appearing = Recorder::answering(&["proj\n", &healthy, &listed, &empty, &healthy]);
    let failing = Recorder::answering(&["proj\n", &healthy, &listed]).then_failing("no such luck");
    let late = Recorder::answering(&["proj\n", &healthy, &listed]).then_failing(TIMED_OUT);
    for recorder in [&appearing, &failing, &late] {
        let (id, created) = projects(recorder, labels.path())
            .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
            .unwrap();
        assert_eq!((id.as_str(), created), ("proj#6", false), "reused");
        assert_eq!(recorder.asked("close-tab-by-id"), 0, "nothing closed");
        assert_eq!(recorder.asked("new-tab"), 0, "nothing made");
    }
}
