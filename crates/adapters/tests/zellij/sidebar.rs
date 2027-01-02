use std::path::{Path, PathBuf};

use crate::common;
use crate::support::{
    CLIENTS_ONE, Recorder, host, json_pane, listing, pane_in_tab, projects, ready, surface, tabbed,
    tabs,
};
use headwork_adapters::host::zellij::{ALL_SESSION, Sidebar, Zellij, has_sidebar_pane};
use headwork_adapters::host::{
    PaneId, PaneTree, SidebarState, SidebarStatus, SidebarTask, SurfaceId, TerminalHost,
    WorkspaceId,
};

fn one<'a>(recorder: &'a Recorder, labels: &Path) -> Zellij<&'a Recorder> {
    host(recorder, labels).with_one_session()
}

fn installed(dir: &Path) -> Sidebar {
    let layout = dir.join("sidebar.kdl");
    std::fs::write(&layout, "layout {}").unwrap();
    std::fs::write(dir.join("zj_radar.wasm"), b"wasm").unwrap();
    Sidebar::new(layout)
}

fn rail(id: u32, tab: u32) -> String {
    format!(
        r#"{{"id":{id},"is_plugin":true,"is_floating":false,"exited":false,"title":"zj_radar","tab_id":{tab},"pane_x":0,
        "pane_y":0,"pane_columns":32,"pane_rows":48,"terminal_command":null}}"#
    )
}

fn state(message: &str, task: &str) -> SidebarState {
    SidebarState {
        status: SidebarStatus::Pending,
        message: message.to_owned(),
        task: task.to_owned(),
        project: "proj".to_owned(),
    }
}

#[test]
fn one_session_names_the_tab_of_an_items_session_without_its_group() {
    let labels = common::tempdir();
    let name = "a1184 Let workers set after #N\u{2026}";
    let both = tabs(&[(0, 0, "a/x"), (5, 1, name)]);
    let first = tabs(&[(0, 0, "a/x")]);
    let recorder = Recorder::answering(&[
        "headwork-all\n",
        &ready(),
        &first,
        CLIENTS_ONE,
        "5\n",
        &both,
    ]);
    let found = one(&recorder, labels.path())
        .ensure_workspace_in(Some("b"), name, Path::new("C:/Code"))
        .unwrap();
    assert_eq!(found, (WorkspaceId("headwork-all#5".to_owned()), true));
    assert!(
        recorder.calls().contains(&format!(
            "-s headwork-all action new-tab --name {name} --cwd C:/Code --no-focus"
        )),
        "{:?}",
        recorder.calls()
    );
}

#[test]
fn one_session_opens_a_tab_named_after_its_group_and_title() {
    let labels = common::tempdir();
    let both = tabs(&[(0, 0, "a/x"), (5, 1, "b/x")]);
    let first = tabs(&[(0, 0, "a/x")]);
    let recorder = Recorder::answering(&[
        "headwork-all\n",
        &ready(),
        &first,
        CLIENTS_ONE,
        "5\n",
        &both,
    ]);
    let found = one(&recorder, labels.path())
        .ensure_workspace_in(Some("b"), "x", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(found, (WorkspaceId("headwork-all#5".to_owned()), true));
    assert!(
        recorder.calls().contains(
            &"-s headwork-all action new-tab --name b/x --cwd C:/Code --no-focus".to_owned()
        ),
        "{:?}",
        recorder.calls()
    );

    let again = Recorder::answering(&["headwork-all\n", &ready(), &both, &pane_in_tab(0)]);
    let found = one(&again, labels.path())
        .ensure_workspace_in(Some("a"), "x", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(found, (WorkspaceId("headwork-all#0".to_owned()), false));

    let project = tabs(&[(2, 0, "proj")]);
    let unprefixed = Recorder::answering(&["headwork-all\n", &ready(), &project, &pane_in_tab(2)]);
    let found = one(&unprefixed, labels.path())
        .ensure_workspace_in(Some("proj"), "proj", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(found, (WorkspaceId("headwork-all#2".to_owned()), false));
}

#[test]
fn the_desk_tab_is_unprefixed_and_the_tab_of_an_ended_desk_is_reused() {
    let labels = common::tempdir();
    let listed = tabs(&[(0, 0, "a/x"), (4, 1, "desk")]);
    let recorder = Recorder::answering(&["headwork-all\n", &ready(), &listed, &pane_in_tab(4)]);
    let zellij = one(&recorder, labels.path());
    assert_eq!(zellij.control_session().as_deref(), Some(ALL_SESSION));
    let found = zellij
        .ensure_control_tab("headwork-desk", "desk", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(found, (WorkspaceId("headwork-all#4".to_owned()), false));
    assert!(
        !recorder.calls().iter().any(|call| call.contains("new-tab")),
        "{:?}",
        recorder.calls()
    );
}

#[test]
fn workspaces_strip_the_group_prefix_of_the_one_session() {
    let labels = common::tempdir();
    let all = tabs(&[(0, 0, "a/x"), (1, 1, "desk \u{b7} needs you")]);
    let recorder = Recorder::answering(&["headwork-all\n", &all]);
    let titles: Vec<String> = one(&recorder, labels.path())
        .workspaces()
        .unwrap()
        .into_iter()
        .map(|workspace| workspace.title)
        .collect();
    assert_eq!(titles, ["headwork-all", "x", "desk"]);
}

#[test]
fn restarting_control_never_ends_the_one_session() {
    let labels = common::tempdir();
    for listed in [
        "headwork-all\nheadwork-control\nheadwork-desk [Created 1h ago] (EXITED - attach to resurrect)\n",
        "headwork-all [Created 1h ago] (EXITED - attach to resurrect)\nheadwork-control\nheadwork-desk\n",
    ] {
        let recorder = Recorder::answering(&[listed]);
        let ended = one(&recorder, labels.path())
            .end_control_sessions(&["headwork-desk", "headwork-console", ALL_SESSION])
            .unwrap();
        assert_eq!(ended, ["headwork-control", "headwork-desk"]);
        assert!(
            !recorder
                .calls()
                .iter()
                .any(|call| call.contains(ALL_SESSION)),
            "{:?}",
            recorder.calls()
        );
    }
}

#[test]
fn a_bare_close_never_ends_the_one_session_under_any_setting() {
    let labels = common::tempdir();
    let recorder = Recorder::default();
    for zellij in [
        one(&recorder, labels.path()),
        projects(&recorder, labels.path()),
        host(&recorder, labels.path()),
    ] {
        zellij
            .close_workspace(&WorkspaceId(ALL_SESSION.to_owned()))
            .unwrap();
    }
    assert!(recorder.calls().is_empty(), "{:?}", recorder.calls());
}

#[test]
fn a_session_with_the_sidebar_is_created_by_a_client_with_its_layout() {
    let labels = common::tempdir();
    let files = common::tempdir();
    let sidebar = installed(files.path());
    let layout = sidebar.layout().display().to_string();
    let recorder = Recorder::answering(&["", &ready(), &ready()]);
    let zellij = host(&recorder, labels.path()).with_sidebar(Some(sidebar));
    zellij.ensure_workspace("hw", Path::new("C:/Code")).unwrap();
    assert_eq!(
        *recorder.attached.borrow(),
        [format!("hw in C:/Code with {layout}")]
    );
    assert_eq!(zellij.take_notes(), Vec::<String>::new());
}

#[test]
fn a_missing_sidebar_file_creates_the_session_as_before_and_notes_it() {
    let labels = common::tempdir();
    let files = common::tempdir();
    let sidebar = Sidebar::new(files.path().join("sidebar.kdl"));
    let recorder = Recorder::answering(&["", &ready(), &ready()]);
    let zellij = host(&recorder, labels.path()).with_sidebar(Some(sidebar));
    zellij.ensure_workspace("hw", Path::new("C:/Code")).unwrap();
    assert_eq!(*recorder.attached.borrow(), ["hw in C:/Code"]);
    assert_eq!(zellij.take_notes().len(), 1);
}

#[test]
fn no_state_is_sent_without_a_sidebar() {
    let labels = common::tempdir();
    let recorder = Recorder::default();
    host(&recorder, labels.path())
        .show_state(&surface(3), &state("q", "t"))
        .unwrap();
    assert!(recorder.calls().is_empty(), "{:?}", recorder.calls());
}

#[test]
fn a_state_is_piped_as_the_sidebar_reads_it_and_cut_at_sixty_characters() {
    let labels = common::tempdir();
    let recorder = Recorder::default();
    let zellij = host(&recorder, labels.path())
        .with_sidebar(Some(Sidebar::new(PathBuf::from("sidebar.kdl"))));
    let long = "\u{17c}".repeat(70);
    zellij
        .show_state(&surface(3), &state(&long, &long))
        .unwrap();
    let calls = recorder.calls();
    let json = calls
        .first()
        .and_then(|call| call.strip_prefix("-s hw pipe --name zj_radar.status.v1 -- "))
        .unwrap_or_else(|| panic!("{calls:?}"));
    let sent: serde_json::Value = serde_json::from_str(json).unwrap();
    let cut = "\u{17c}".repeat(60);
    assert_eq!(
        sent,
        serde_json::json!({
            "v": 1, "source": "claude", "pane": { "type": "terminal", "id": 3 }, "status": "pending",
            "repo": "proj", "branch": "", "msg": cut, "task": cut,
            "tasks": { "snapshot": true, "items": [] },
        })
    );
}

#[test]
fn a_waiting_state_is_a_steady_running_one_that_holds_its_cut_tasks() {
    let labels = common::tempdir();
    let recorder = Recorder::default();
    let zellij = host(&recorder, labels.path())
        .with_sidebar(Some(Sidebar::new(PathBuf::from("sidebar.kdl"))));
    let tasks = (0..20)
        .map(|number| SidebarTask {
            id: format!("{number:0>40}"),
            label: "l".repeat(70),
        })
        .collect();
    let waiting = SidebarState {
        status: SidebarStatus::Waiting(tasks),
        ..state("", "t")
    };
    zellij.show_state(&surface(3), &waiting).unwrap();
    let calls = recorder.calls();
    let json = calls
        .first()
        .and_then(|call| call.strip_prefix("-s hw pipe --name zj_radar.status.v1 -- "))
        .unwrap_or_else(|| panic!("{calls:?}"));
    let sent: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(
        (&sent["status"], &sent["source"]),
        (&"running".into(), &"server".into())
    );
    let items = sent["tasks"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 16);
    assert_eq!(
        items.first().unwrap(),
        &serde_json::json!({
            "id": "0".repeat(32), "state": "running", "label": "l".repeat(64), "holds": true,
        })
    );
}

#[test]
fn a_pipe_keeps_what_the_pass_read() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[&ready(), ""]);
    let zellij = host(&recorder, labels.path())
        .with_sidebar(Some(Sidebar::new(PathBuf::from("sidebar.kdl"))));
    let workspace = WorkspaceId("hw".to_owned());
    zellij.begin_pass();
    zellij.surfaces(&workspace).unwrap();
    zellij.show_state(&surface(0), &state("", "t")).unwrap();
    zellij.surfaces(&workspace).unwrap();
    zellij.end_pass();
    assert_eq!(recorder.calls().len(), 2, "{:?}", recorder.calls());
}

#[test]
fn with_the_sidebar_the_tab_name_gets_no_mark() {
    let labels = common::tempdir();
    let pane = listing(&[
        rail(1, 1),
        tabbed(
            &json_pane(3, "w", Some("claude"), (32, 1, 50, 48), "Idle"),
            1,
        ),
    ]);
    let recorder = Recorder::answering(&[&pane, "", &pane]);
    one(&recorder, labels.path())
        .with_sidebar(Some(Sidebar::new(PathBuf::from("sidebar.kdl"))))
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    let calls = recorder.calls();
    assert!(
        calls.iter().any(|call| call.contains("rename-pane")),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call.contains("rename-tab")),
        "{calls:?}"
    );
}

#[test]
fn a_session_without_a_sidebar_pane_keeps_the_tab_mark_of_a_configured_sidebar() {
    let labels = common::tempdir();
    let pane = listing(&[tabbed(
        &json_pane(3, "w", Some("claude"), (0, 1, 50, 48), "Idle"),
        1,
    )]);
    let named = tabs(&[(1, 0, "a/x")]);
    let recorder = Recorder::answering(&[&pane, "", &pane, &named]);
    one(&recorder, labels.path())
        .with_sidebar(Some(Sidebar::new(PathBuf::from("sidebar.kdl"))))
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    let calls = recorder.calls();
    assert!(
        calls
            .iter()
            .any(|call| call.contains("rename-tab-by-id 1 ")
                && call.ends_with("a/x \u{b7} needs you")),
        "{calls:?}"
    );
}

#[test]
fn one_of_the_two_sidebar_files_alone_is_not_the_sidebar() {
    for present in ["sidebar.kdl", "zj_radar.wasm"] {
        let labels = common::tempdir();
        let files = common::tempdir();
        std::fs::write(files.path().join(present), "x").unwrap();
        let sidebar = Sidebar::new(files.path().join("sidebar.kdl"));
        let recorder = Recorder::answering(&["", &ready(), &ready()]);
        let zellij = host(&recorder, labels.path()).with_sidebar(Some(sidebar));
        zellij.ensure_workspace("hw", Path::new("C:/Code")).unwrap();
        assert_eq!(*recorder.attached.borrow(), ["hw in C:/Code"], "{present}");
        assert_eq!(zellij.take_notes().len(), 1, "{present}");
    }
}

#[test]
fn a_session_no_client_is_attached_to_has_no_clients() {
    let labels = common::tempdir();
    let recorder = Recorder::default().then_failing("No user is attached to any session");
    let zellij = host(&recorder, labels.path());
    assert_eq!(zellij.session_clients("hw").unwrap(), Vec::<u32>::new());
    let broken = Recorder::default().then_failing("boom");
    assert!(host(&broken, labels.path()).session_clients("hw").is_err());
}

#[test]
fn the_tiled_sidebar_pane_is_no_surface_and_no_split_cell() {
    let labels = common::tempdir();
    let listed = listing(&[
        rail(0, 1),
        tabbed(&json_pane(0, "a", Some("x"), (32, 0, 40, 48), "Idle"), 1),
        tabbed(&json_pane(1, "b", Some("y"), (72, 0, 40, 48), "Idle"), 1),
    ]);
    let recorder = Recorder::answering(&[
        &listed,
        &listed,
        "headwork-all\n",
        &listed,
        &listed,
        "terminal_2\n",
    ]);
    let zellij = one(&recorder, labels.path());
    let tab = WorkspaceId("headwork-all#1".to_owned());
    let at = |n: u32| SurfaceId(format!("headwork-all:{n}"));
    assert_eq!(zellij.surfaces(&tab).unwrap(), [at(0), at(1)]);
    let tree = zellij.layout(&tab).unwrap();
    assert!(matches!(&tree, PaneTree::Split { parts, .. } if parts.len() == 2));
    assert_eq!(zellij.panes().unwrap().len(), 2);
    zellij
        .split_pane(&tab, &PaneId("headwork-all:1".to_owned()))
        .unwrap();
    assert!(
        !recorder
            .calls()
            .iter()
            .any(|call| call.contains("close-pane")),
        "{:?}",
        recorder.calls()
    );
}

#[test]
fn the_sidebar_pane_is_told_by_its_url_or_title() {
    let terminal = json_pane(0, "zj_radar", Some("x"), (0, 0, 40, 48), "Idle");
    let by_url =
        r#"{"id":3,"is_plugin":true,"title":"rail","plugin_url":"file:C:/h/zellij/zj_radar.wasm"}"#
            .to_owned();
    assert!(has_sidebar_pane(&listing(&[terminal.clone(), by_url])).unwrap());
    assert!(has_sidebar_pane(&listing(&[rail(1, 0)])).unwrap());
    assert!(!has_sidebar_pane(&listing(&[terminal])).unwrap());
}
