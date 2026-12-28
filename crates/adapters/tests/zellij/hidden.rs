use std::path::Path;

use headwork_adapters::elevation::hides_sessions;
use headwork_adapters::host::zellij::{ALL_SESSION, Sidebar, parse_metadata_name};
use headwork_adapters::host::{
    HostError, SidebarState, SidebarStatus, SurfaceId, TerminalHost, UnreachableSession,
    WorkspaceId,
};

use crate::common;
use crate::support::{Recorder, host, live, pane_in_tab, projects, ready, tabs};

const HIDDEN_ID: &str = "8d1cc1bf1b9b";

const DENIED: &str = "cannot connect to the session: Access is denied. (os error 5)\n\
                      A session started from an administrator console can only be reached from another administrator console.";

const GONE: &str = "There is no session named 'headwork-control'";

fn cached_as(recorder: Recorder, name: &str) -> Recorder {
    Recorder {
        cached: vec![(HIDDEN_ID.to_owned(), name.to_owned())],
        ..recorder
    }
}

fn elevated(recorder: Recorder) -> Recorder {
    Recorder {
        would_hide: true,
        ..recorder
    }
}

fn assert_unreachable<T: std::fmt::Debug>(result: &Result<T, HostError>, id: Option<&str>) {
    assert!(
        matches!(result, Err(HostError::Unreachable { id: found, .. }) if found.as_deref() == id),
        "{result:?}"
    );
}

#[test]
fn an_elevated_process_creates_no_session_and_deletes_no_exited_one() {
    for listing in [
        live(&["other"]).text(),
        live(&["other"]).exited(&["hw"]).text(),
    ] {
        let labels = common::tempdir();
        let recorder = elevated(Recorder::answering(&[&listing]));
        let refused = host(&recorder, labels.path()).ensure_workspace("hw", Path::new("."));
        assert!(
            matches!(&refused, Err(HostError::Elevated { session }) if session == "hw"),
            "{refused:?}"
        );
        assert!(recorder.attached.borrow().is_empty(), "nothing is attached");
        assert_eq!(recorder.calls(), ["list-sessions -n"], "nothing is deleted");
    }
}

#[test]
fn an_elevated_process_opens_no_fallback_session() {
    let labels = common::tempdir();
    let listing = live(&[]).text();
    let recorder = elevated(Recorder::answering(&[&listing]));
    let refused =
        projects(&recorder, labels.path()).ensure_control_tab("desk", "desk", Path::new("."));
    assert!(
        matches!(refused, Err(HostError::Elevated { .. })),
        "{refused:?}"
    );
    assert!(recorder.attached.borrow().is_empty(), "nothing is attached");
    assert_eq!(recorder.calls(), ["list-sessions -n"], "one lookup");
}

#[test]
fn an_elevated_process_uses_a_session_it_can_reach() {
    let labels = common::tempdir();
    let recorder = elevated(Recorder::answering(&[&live(&["hw"]).text(), &ready()]));
    let (workspace, created) = host(&recorder, labels.path())
        .ensure_workspace("hw", Path::new("."))
        .unwrap();
    assert_eq!((workspace.as_str(), created), ("hw", false), "reused");
}

#[test]
fn a_session_listed_by_its_id_is_not_made_twice() {
    let labels = common::tempdir();
    let listing = live(&["other", HIDDEN_ID]).text();
    let recorder = cached_as(
        Recorder::answering(&[&listing]).then_failing(DENIED),
        "headwork-control",
    );
    let refused =
        projects(&recorder, labels.path()).ensure_control_tab("desk", "desk", Path::new("."));
    assert_unreachable(&refused, Some(HIDDEN_ID));
    assert!(recorder.attached.borrow().is_empty(), "no duplicate");
    let text = HostError::Unreachable {
        session: "headwork-control".to_owned(),
        id: Some(HIDDEN_ID.to_owned()),
        command: "zellij delete-session --force 8d1cc1bf1b9b".to_owned(),
    }
    .to_string();
    for part in [
        "`headwork-control`",
        "administrator console",
        "zellij delete-session --force 8d1cc1bf1b9b",
    ] {
        assert!(text.contains(part), "{text}");
    }
}

#[test]
fn a_listed_session_that_refuses_access_is_not_replaced() {
    let labels = common::tempdir();
    let listing = live(&["headwork-control"]).text();
    let recorder = Recorder::answering(&[&listing])
        .then_failing(DENIED)
        .then_failing(DENIED);
    let refused =
        projects(&recorder, labels.path()).ensure_control_tab("desk", "desk", Path::new("."));
    assert_unreachable(&refused, None);
    assert!(recorder.attached.borrow().is_empty(), "no fallback session");
}

#[test]
fn a_hidden_session_of_another_or_unknown_name_is_noted_and_the_session_is_made() {
    for cached in [None, Some("headwork")] {
        let labels = common::tempdir();
        let listing = live(&[HIDDEN_ID]).text();
        let mut recorder = Recorder::answering(&[&listing])
            .then_failing(DENIED)
            .then_answering(&ready())
            .then_answering(&ready());
        if let Some(name) = cached {
            recorder = cached_as(recorder, name);
        }
        let zellij = host(&recorder, labels.path());
        let (_, created) = zellij.ensure_workspace("hw", Path::new(".")).unwrap();
        assert!(created, "made");
        let notes = zellij.take_notes();
        assert!(
            notes.iter().any(|note| note.contains(HIDDEN_ID)),
            "{notes:?}"
        );
    }
}

#[test]
fn the_listings_leave_out_a_hidden_session_and_keep_the_rest() {
    let listing = live(&["first", "hidden", "last"]).text();
    let answers = || {
        Recorder::answering(&[&listing, &ready()])
            .then_failing(DENIED)
            .then_answering(&ready())
    };
    let labels = common::tempdir();
    let recorder = answers();
    let surfaces: Vec<String> = host(&recorder, labels.path())
        .panes()
        .unwrap()
        .into_iter()
        .map(|pane| pane.surface.0)
        .collect();
    assert!(
        surfaces
            .iter()
            .all(|surface| !surface.starts_with("hidden")),
        "{surfaces:?}"
    );
    assert_eq!(recorder.calls().len(), 4, "every session is asked");
    let recorder = answers();
    assert!(
        host(&recorder, labels.path()).surface_states().is_ok(),
        "states"
    );
    assert_eq!(recorder.calls().len(), 4, "every session is asked");
}

#[test]
fn a_question_about_a_hidden_session_says_it_cannot_be_reached() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("headwork-control")).unwrap();
    let listing = live(&[HIDDEN_ID]).text();
    let workspace = WorkspaceId("headwork-control#1".to_owned());
    let surface = SurfaceId("headwork-control:0".to_owned());
    let asked = |answers: Recorder| cached_as(answers, "headwork-control");

    let recorder = asked(Recorder::answering(&[&listing]).then_failing(DENIED));
    assert_unreachable(
        &host(&recorder, labels.path()).workspace_exists(&workspace),
        Some(HIDDEN_ID),
    );

    let recorder = asked(
        Recorder::answering(&[])
            .then_failing(GONE)
            .then_answering(&listing)
            .then_failing(DENIED),
    );
    assert_unreachable(
        &host(&recorder, labels.path()).surfaces(&workspace),
        Some(HIDDEN_ID),
    );

    let recorder = asked(
        Recorder::answering(&[])
            .then_failing(GONE)
            .then_answering(&listing)
            .then_failing(DENIED),
    );
    assert_unreachable(
        &host(&recorder, labels.path()).close_surface(&surface),
        Some(HIDDEN_ID),
    );

    let recorder = asked(Recorder::answering(&[&listing]).then_failing(DENIED));
    assert!(
        !host(&recorder, labels.path()).session_deleted(&surface),
        "hidden is not deleted"
    );

    let recorder = asked(Recorder::answering(&[&listing]).then_failing(DENIED));
    assert_unreachable(
        &host(&recorder, labels.path()).ensure_reachable(&surface),
        Some(HIDDEN_ID),
    );
}

#[test]
fn the_hidden_sessions_are_listed_with_their_names() {
    let labels = common::tempdir();
    let listing = live(&["headwork-control", HIDDEN_ID]).text();
    let recorder = cached_as(
        Recorder::answering(&[&listing, &ready()]).then_failing(DENIED),
        "headwork-control",
    );
    assert_eq!(
        host(&recorder, labels.path())
            .unreachable_sessions()
            .unwrap(),
        [UnreachableSession {
            listed: HIDDEN_ID.to_owned(),
            cached_name: Some("headwork-control".to_owned()),
            shares_name: true,
            command: "zellij delete-session --force 8d1cc1bf1b9b".to_owned(),
        }]
    );
}

#[test]
fn only_an_elevated_process_under_uac_hides_its_sessions() {
    let high = "\"Mandatory Label\\High Mandatory Level\",\"Label\",\"S-1-16-12288\",\"\"\r\n";
    let system = "\"Mandatory Label\\System Mandatory Level\",\"Label\",\"S-1-16-16384\",\"\"";
    let medium = "\"Mandatory Label\\Medium Mandatory Level\",\"Label\",\"S-1-16-8192\",\"\"";
    let on = "HKEY_LOCAL_MACHINE\\...\\System\r\n    EnableLUA    REG_DWORD    0x1\r\n";
    let off = "    EnableLUA    REG_DWORD    0x0\r\n";
    assert!(hides_sessions(Some(high), Some(on)), "elevated");
    assert!(hides_sessions(Some(system), None), "UAC unknown");
    assert!(!hides_sessions(Some(high), Some(off)), "UAC off");
    assert!(!hides_sessions(Some(medium), Some(on)), "ordinary");
    assert!(!hides_sessions(None, Some(on)), "elevation unknown");
}

#[test]
fn the_cached_name_is_read_from_the_metadata_file() {
    assert_eq!(
        parse_metadata_name("name \"headwork-control\"\ntabs {\n}\n").as_deref(),
        Some("headwork-control")
    );
    assert_eq!(parse_metadata_name("tabs {\n}\n"), None, "no name");
}

#[test]
fn a_listed_session_refuses_the_reachability_check_only_when_it_denies_access() {
    let labels = common::tempdir();
    let surface = SurfaceId("hw:0".to_owned());
    let listing = live(&["hw"]).text();

    let recorder = Recorder::answering(&[&listing]).then_failing(DENIED);
    assert_unreachable(
        &host(&recorder, labels.path()).ensure_reachable(&surface),
        None,
    );

    let recorder = Recorder::answering(&[&listing, &ready()]);
    let reachable = host(&recorder, labels.path()).ensure_reachable(&surface);
    assert!(reachable.is_ok(), "{reachable:?}");

    let recorder = Recorder::answering(&[&live(&["other"]).text()]);
    let absent = host(&recorder, labels.path()).ensure_reachable(&surface);
    assert!(absent.is_ok(), "{absent:?}");
    assert_eq!(
        recorder.calls(),
        ["list-sessions -n"],
        "nothing else to ask"
    );
}

#[test]
fn the_workspaces_leave_out_a_hidden_session_in_both_modes() {
    let listing = live(&["first", "hidden", "last"]).text();
    for per_project in [true, false] {
        let answered = if per_project {
            "[]".to_owned()
        } else {
            ready()
        };
        let labels = common::tempdir();
        let recorder = Recorder::answering(&[&listing, &answered])
            .then_failing(DENIED)
            .then_answering(&answered);
        let found: Vec<String> = host(&recorder, labels.path())
            .with_project_sessions(per_project)
            .workspaces()
            .unwrap()
            .into_iter()
            .map(|workspace| workspace.title)
            .collect();
        assert_eq!(found, ["first", "last"], "project sessions: {per_project}");
    }
}

fn assert_unread_for_boom<T: std::fmt::Debug>(result: &Result<T, HostError>) {
    assert!(
        matches!(result, Err(HostError::Unreadable { session, reason, .. }) if session == "hw" && reason.contains("boom")),
        "{result:?}"
    );
}

#[test]
fn a_probe_that_fails_otherwise_is_returned_not_read_as_reachable() {
    let labels = common::tempdir();
    let listing = live(&[HIDDEN_ID]).text();

    let recorder = Recorder::answering(&[&listing])
        .then_failing("boom")
        .then_answering(&ready())
        .then_answering(&ready());
    let zellij = host(&recorder, labels.path());
    let (_, created) = zellij.ensure_workspace("hw", Path::new(".")).unwrap();
    assert!(created, "an unreadable id of unknown name does not block");
    let notes = zellij.take_notes();
    assert!(
        notes.iter().any(|note| note.contains(HIDDEN_ID)
            && note.contains("cannot be read")
            && note.contains("boom")
            && !note.contains("reached")),
        "{notes:?}"
    );

    let recorder = cached_as(Recorder::answering(&[&listing]).then_failing("boom"), "hw");
    let refused = host(&recorder, labels.path()).ensure_workspace("hw", Path::new("."));
    assert_unread_for_boom(&refused);
    assert!(recorder.attached.borrow().is_empty(), "no duplicate");

    let surface = SurfaceId("hw:0".to_owned());
    for name in [Some("hw"), None] {
        let asked = || {
            let recorder = Recorder::answering(&[&listing]).then_failing("boom");
            match name {
                Some(name) => cached_as(recorder, name),
                None => recorder,
            }
        };
        assert_unread_for_boom(&host(&asked(), labels.path()).ensure_reachable(&surface));
        assert_unread_for_boom(&host(&asked(), labels.path()).ensure_not_lost(&surface));
    }
    let recorder = cached_as(Recorder::answering(&[&listing]).then_failing("boom"), "hw");
    assert_unread_for_boom(
        &host(&recorder, labels.path()).workspace_exists(&WorkspaceId("hw".to_owned())),
    );
    let recorder = cached_as(
        Recorder::answering(&[])
            .then_failing(GONE)
            .then_answering(&listing)
            .then_failing("boom"),
        "hw",
    );
    assert_unread_for_boom(&host(&recorder, labels.path()).surfaces(&WorkspaceId("hw".to_owned())));

    let recorder = Recorder::answering(&[&listing]).then_failing("boom");
    let asked = host(&recorder, labels.path()).workspace_exists(&WorkspaceId("hw".to_owned()));
    assert!(
        matches!(&asked, Ok(false)),
        "another id's failure: {asked:?}"
    );

    let recorder = Recorder::answering(&[&live(&["hw"]).text()]).then_failing("boom");
    let asked = host(&recorder, labels.path()).workspace_exists(&WorkspaceId("hw".to_owned()));
    assert_unread_for_boom(&asked);
}

#[test]
fn an_unreachable_session_of_unknown_name_may_hold_a_pane_but_is_no_named_workspace() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("hw")).unwrap();
    let listing = live(&[HIDDEN_ID]).text();
    let surface = SurfaceId("hw:0".to_owned());
    let asked = || Recorder::answering(&[&listing]).then_failing(DENIED);

    let recorder = asked();
    let exists = host(&recorder, labels.path()).workspace_exists(&WorkspaceId("hw".to_owned()));
    assert!(matches!(exists, Ok(false)), "{exists:?}");

    let recorder = asked();
    assert_unreachable(
        &host(&recorder, labels.path()).ensure_reachable(&surface),
        Some(HIDDEN_ID),
    );

    let recorder = asked();
    assert!(
        !host(&recorder, labels.path()).session_deleted(&surface),
        "it may be the hidden one"
    );

    let recorder = Recorder::answering(&[])
        .then_failing(GONE)
        .then_answering(&listing)
        .then_failing(DENIED);
    let surfaces = host(&recorder, labels.path()).surfaces(&WorkspaceId("hw".to_owned()));
    assert!(
        matches!(&surfaces, Ok(found) if found.is_empty()),
        "{surfaces:?}"
    );
}

#[test]
fn a_session_made_next_to_an_unknown_hidden_one_does_not_prove_an_absent_pane_lost() {
    let labels = common::tempdir();
    let listing = live(&["hw", HIDDEN_ID]).text();
    let surface = SurfaceId("hw:7".to_owned());
    let asked = || Recorder::answering(&[&listing, &ready(), &listing]).then_failing(DENIED);

    let recorder = asked();
    assert_unreachable(
        &host(&recorder, labels.path()).ensure_not_lost(&surface),
        Some(HIDDEN_ID),
    );

    let recorder = asked();
    let closable = host(&recorder, labels.path()).ensure_reachable(&surface);
    assert!(closable.is_ok(), "{closable:?}");
}

#[test]
fn a_hidden_session_sharing_a_live_name_may_hold_a_pane_but_one_of_another_name_may_not() {
    let labels = common::tempdir();
    let listing = live(&["hw", HIDDEN_ID]).text();
    let surface = SurfaceId("hw:7".to_owned());
    let asked = |name: &str| {
        cached_as(
            Recorder::answering(&[&listing, &ready(), &listing]).then_failing(DENIED),
            name,
        )
    };

    let recorder = asked("hw");
    assert_unreachable(
        &host(&recorder, labels.path()).ensure_not_lost(&surface),
        Some(HIDDEN_ID),
    );

    let recorder = asked("other");
    let reachable = host(&recorder, labels.path()).ensure_not_lost(&surface);
    assert!(reachable.is_ok(), "{reachable:?}");
}

#[test]
fn asking_whether_a_session_can_open_changes_nothing() {
    let labels = common::tempdir();
    let recorder = elevated(Recorder::answering(&[&live(&["other"])
        .exited(&["hw"])
        .text()]));
    let refused = host(&recorder, labels.path()).check_can_open(None, "hw");
    assert!(
        matches!(&refused, Err(HostError::Elevated { session }) if session == "hw"),
        "{refused:?}"
    );
    assert_eq!(recorder.calls(), ["list-sessions -n"], "nothing is deleted");
    assert!(recorder.attached.borrow().is_empty(), "nothing is attached");

    let recorder = elevated(Recorder::answering(&[&live(&["hw"]).text(), &ready()]));
    let open = host(&recorder, labels.path()).check_can_open(None, "hw");
    assert!(open.is_ok(), "{open:?}");
    assert!(recorder.attached.borrow().is_empty(), "nothing is attached");
}

type Opening = fn(&dyn TerminalHost) -> Result<(), HostError>;

const ONE_SESSION_OPENINGS: [(&str, Opening); 4] = [
    ("task", |host| {
        host.ensure_workspace_in(Some("proj"), "sand", Path::new("."))
            .map(drop)
    }),
    ("desk", |host| {
        host.ensure_control_tab("headwork desk", "desk", Path::new("."))
            .map(drop)
    }),
    ("task check", |host| {
        host.check_can_open(Some("proj"), "sand")
    }),
    ("control check", |host| {
        host.check_can_open(None, ALL_SESSION)
    }),
];

#[test]
fn an_elevated_process_never_creates_the_one_session_nor_a_fallback() {
    let files = common::tempdir();
    let layout = files.path().join("sidebar.kdl");
    std::fs::write(&layout, "layout {}").unwrap();
    std::fs::write(files.path().join("zj_radar.wasm"), b"wasm").unwrap();
    for sidebar in [None, Some(Sidebar::new(layout))] {
        for (what, open) in ONE_SESSION_OPENINGS {
            let labels = common::tempdir();
            let listing = live(&["sand", "proj"]).exited(&[ALL_SESSION]).text();
            let recorder = elevated(Recorder::answering(&[&listing]));
            let zellij = host(&recorder, labels.path())
                .with_one_session()
                .with_sidebar(sidebar.clone());
            let refused = open(&zellij);
            assert!(
                matches!(&refused, Err(HostError::Elevated { session }) if session == ALL_SESSION),
                "{what}: {refused:?}"
            );
            assert!(recorder.attached.borrow().is_empty(), "{what}: created");
            assert_eq!(recorder.calls(), ["list-sessions -n"], "{what}");
        }
    }
}

#[test]
fn a_hidden_one_session_is_never_made_twice() {
    for (what, open) in ONE_SESSION_OPENINGS {
        for (listed, id) in [(HIDDEN_ID, Some(HIDDEN_ID)), (ALL_SESSION, None)] {
            let labels = common::tempdir();
            let recorder = cached_as(
                Recorder::answering(&[&live(&[listed]).text()])
                    .then_failing(DENIED)
                    .then_failing(DENIED),
                ALL_SESSION,
            );
            let refused = open(&host(&recorder, labels.path()).with_one_session());
            assert_unreachable(&refused, id);
            assert!(recorder.attached.borrow().is_empty(), "{what}: created");
        }
    }
}

#[test]
fn an_elevated_process_opens_a_tab_of_the_one_session_it_can_reach() {
    let labels = common::tempdir();
    let recorder = elevated(Recorder::answering(&[
        &live(&[ALL_SESSION]).text(),
        &ready(),
    ]));
    let open = host(&recorder, labels.path())
        .with_one_session()
        .check_can_open(Some("proj"), "sand");
    assert!(open.is_ok(), "{open:?}");

    let recorder = elevated(Recorder::answering(&[
        &live(&[ALL_SESSION]).text(),
        &ready(),
        &tabs(&[(3, 0, "proj/sand")]),
        &pane_in_tab(3),
    ]));
    let (workspace, created) = host(&recorder, labels.path())
        .with_one_session()
        .ensure_workspace_in(Some("proj"), "sand", Path::new("."))
        .unwrap();
    assert_eq!((workspace.as_str(), created), ("headwork-all#3", false));
}

#[test]
fn the_workspaces_of_the_one_session_mode_leave_out_a_hidden_session() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[&live(&["hidden", ALL_SESSION]).text()])
        .then_failing(DENIED)
        .then_answering(&tabs(&[(3, 0, "proj/sand")]));
    let found: Vec<String> = host(&recorder, labels.path())
        .with_one_session()
        .workspaces()
        .unwrap()
        .into_iter()
        .map(|workspace| workspace.title)
        .collect();
    assert_eq!(found, [ALL_SESSION, "sand"]);
}

#[test]
fn a_state_for_a_hidden_session_is_skipped_and_its_clients_are_unknown() {
    let labels = common::tempdir();
    let state = SidebarState {
        status: SidebarStatus::Running,
        message: String::new(),
        task: "sand".to_owned(),
        project: "proj".to_owned(),
    };
    let surface = SurfaceId(format!("{ALL_SESSION}:3"));
    let shown = |message: &str| {
        let recorder = Recorder::default().then_failing(message);
        host(&recorder, labels.path())
            .with_one_session()
            .with_sidebar(Some(Sidebar::new("sidebar.kdl".into())))
            .show_state(&surface, &state)
    };
    assert!(shown(DENIED).is_ok(), "skipped");
    assert!(shown("boom").is_err(), "another failure is told");
    let recorder = Recorder::default().then_failing(DENIED);
    assert_unreachable(
        &host(&recorder, labels.path()).session_clients(ALL_SESSION),
        None,
    );
}

#[test]
fn an_elevated_terminal_attaches_to_no_session_that_is_not_live() {
    let labels = common::tempdir();
    let recorder = elevated(Recorder::answering(&[&live(&[])
        .exited(&[ALL_SESSION])
        .text()]));
    let refused = host(&recorder, labels.path()).attach_terminal(ALL_SESSION);
    assert!(
        matches!(&refused, Err(HostError::Elevated { session }) if session == ALL_SESSION),
        "an attach would resurrect it: {refused:?}"
    );
}
