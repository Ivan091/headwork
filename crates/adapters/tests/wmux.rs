//! The wmux adapter: parsers against saved wmux output, and the command lines it sends, through a recording runner.

#![expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;

use headwork_adapters::host::wmux::{
    Runner, Wmux, parse_agents, parse_screen, parse_states, parse_surfaces, parse_tree,
    parse_workspaces,
};
use headwork_adapters::host::{
    Choice, HostError, Key, PaneId, SurfaceId, Target, TerminalHost, WorkspaceId, command_line,
};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/wmux")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

#[derive(Debug, Default)]
struct Recorder {
    answers: RefCell<VecDeque<String>>,
    calls: RefCell<Vec<String>>,
}

impl Recorder {
    fn answering(answers: &[&str]) -> Self {
        Self {
            answers: RefCell::new(answers.iter().map(|a| (*a).to_owned()).collect()),
            calls: RefCell::default(),
        }
    }
}

impl Runner for &Recorder {
    fn run_as(&self, caller: Option<&str>, args: &[&str]) -> Result<String, HostError> {
        let line = args.join(" ");
        self.calls
            .borrow_mut()
            .push(caller.map_or_else(|| line.clone(), |c| format!("{c}> {line}")));
        Ok(self.answers.borrow_mut().pop_front().unwrap_or_default())
    }
}

#[test]
fn agent_list_parses() {
    let panes = parse_agents(&fixture("agent-list.json")).unwrap();
    assert_eq!(panes.len(), 2, "two agents");
    let car = panes.get(1).unwrap();
    assert_eq!(car.label, "me-sim/car-training", "label");
    assert!(car.running, "running");
    assert_eq!(car.pid, Some(38760), "pid");
    assert_eq!(
        car.workspace.as_ref().map(WorkspaceId::as_str),
        Some("ws-ee26d8f1-a97f-4fa3-88e8-55b725f4f72b"),
        "workspace"
    );
    assert!(!panes.first().unwrap().running, "exited agent");
}

#[test]
fn workspaces_surfaces_and_states_parse() {
    let workspaces = parse_workspaces(&fixture("list-workspaces.json")).unwrap();
    assert_eq!(
        workspaces
            .iter()
            .map(|w| w.title.as_str())
            .collect::<Vec<_>>(),
        ["Workspace 1", "me-sim"],
        "titles"
    );
    let surfaces = parse_surfaces(&fixture("list-panes.json")).unwrap();
    assert_eq!(surfaces.len(), 2, "both tabs of the pane");
    let states = parse_states(&fixture("agent-state.json")).unwrap();
    assert_eq!(
        states.first().unwrap().session_id.as_deref(),
        Some("d36cc867-1d8e-4167-9049-862e6fbedd50"),
        "session id"
    );
    assert_eq!(
        states.get(1).unwrap().blocked_reason.as_deref(),
        Some("Review m2"),
        "blocked reason"
    );
}

#[test]
fn command_lines_quote_like_the_c_runtime() {
    let argv: Vec<String> = [
        "S:/bin/headwork.exe",
        "launch",
        "--task",
        "7",
        "a b",
        "say \"hi\"",
        "",
        "tail\\",
        "C:\\dir with space\\",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    assert_eq!(
        command_line(&argv),
        r#"S:/bin/headwork.exe launch --task 7 "a b" "say \"hi\"" "" tail\ "C:\dir with space\\""#,
        "quoting"
    );
}

#[test]
fn ping_wants_pong() {
    let up = Recorder::answering(&["pong\n"]);
    assert!(Wmux::new(&up).ping().is_ok(), "pong");
    let down = Recorder::answering(&["nope"]);
    assert!(
        matches!(Wmux::new(&down).ping(), Err(HostError::NotRunning)),
        "not pong"
    );
}

#[test]
fn ensure_workspace_creates_it_once() {
    let empty = r#"{"workspaces": []}"#;
    let made = r#"{"workspaces": [{"id": "ws-9", "title": "headwork-test"}]}"#;
    let recorder = Recorder::answering(&[empty, "", made]);
    let host = Wmux::new(&recorder);
    let (id, fresh) = host
        .ensure_workspace("headwork-test", Path::new("S:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), fresh), ("ws-9", true), "created");
    assert_eq!(
        recorder.calls.borrow().get(1).unwrap(),
        "new-workspace --title headwork-test --cwd S:/Code --panes 1 --layout single",
        "creation command"
    );
    let again = Recorder::answering(&[made]);
    let (_, fresh) = Wmux::new(&again)
        .ensure_workspace("headwork-test", Path::new("S:/Code"))
        .unwrap();
    assert!(!fresh, "found");
}

#[test]
fn spawn_replaces_the_shell_of_a_pane_and_finds_the_new_agent() {
    let before = r#"{"agents": []}"#;
    let after = r#"{"agents": [{"agentId": "agent-1", "surfaceId": "surf-1", "workspaceId": "ws-9",
        "label": "headwork-test/probe", "cmd": "x", "status": "running", "pid": 42, "spawnTime": 5}]}"#;
    let recorder = Recorder::answering(&[before, "", after]);
    let argv = vec![
        "headwork".to_owned(),
        "launch".to_owned(),
        "--task".to_owned(),
        "3".to_owned(),
    ];
    let pane = Wmux::new(&recorder)
        .spawn(
            &WorkspaceId("ws-9".to_owned()),
            Path::new("S:/w"),
            "headwork-test/probe",
            &argv,
            &Target::Pane {
                pane: PaneId("pane-1".to_owned()),
                replace_tab: true,
            },
        )
        .unwrap();
    assert_eq!(pane.surface.as_str(), "surf-1", "surface");
    assert_eq!(pane.pid, Some(42), "pid");
    assert_eq!(
        recorder.calls.borrow().get(1).unwrap(),
        "agent spawn --workspace ws-9 --cwd S:/w --label headwork-test/probe --cmd headwork launch --task 3 \
         --pane pane-1 --replace-tab",
        "spawn command"
    );
    let tab = Recorder::answering(&[before, "", after]);
    Wmux::new(&tab)
        .spawn(
            &WorkspaceId("ws-9".to_owned()),
            Path::new("S:/w"),
            "headwork-test/probe",
            &argv,
            &Target::Tab,
        )
        .unwrap();
    assert_eq!(
        tab.calls.borrow().get(1).unwrap(),
        "agent spawn --workspace ws-9 --cwd S:/w --label headwork-test/probe --cmd headwork launch --task 3",
        "a tab names no pane"
    );
}

#[test]
fn tree_parses_into_panes_with_their_sizes() {
    let tree = parse_tree(&fixture("tree.json")).unwrap();
    let cells = tree.cells();
    let summary: Vec<(&str, usize, f64, f64)> = cells
        .iter()
        .map(|c| (c.pane.as_str(), c.surfaces.len(), c.width, c.height))
        .collect();
    assert_eq!(
        summary,
        [
            ("pane-a", 2, 0.5, 0.5),
            ("pane-c", 1, 0.5, 0.5),
            ("pane-b", 1, 0.5, 1.0),
        ],
        "a left column split top and bottom beside a right pane"
    );
}

#[test]
fn split_runs_as_the_surface_beside_it() {
    let recorder = Recorder::answering(&[r#"{"paneId": "pane-2", "surfaceId": "surf-9"}"#]);
    let host = Wmux::new(&recorder);
    let (pane, shell) = host.split(&SurfaceId("surf-1".to_owned()), true).unwrap();
    assert_eq!(
        (pane.as_str(), shell.as_str()),
        ("pane-2", "surf-9"),
        "new pane"
    );
    host.close_pane(&pane).unwrap();
    assert_eq!(
        *recorder.calls.borrow(),
        ["surf-1> split --down", "close-pane pane-2"],
        "commands"
    );
}

#[test]
fn split_pane_anchors_layout_agents_on_the_pane() {
    let recorder = Recorder::answering(&[
        r#"{"newPaneIds": ["pane-3"], "newPanes": [{"paneId": "pane-3", "surfaceId": "surf-4"}], "anchorPaneId": "pane-2"}"#,
        r#"{"newPaneIds": [], "newPanes": []}"#,
    ]);
    let host = Wmux::new(&recorder);
    let workspace = WorkspaceId("ws-1".to_owned());
    let (pane, shell) = host
        .split_pane(&workspace, &PaneId("pane-2".to_owned()))
        .unwrap();
    assert_eq!(
        (pane.as_str(), shell.as_str()),
        ("pane-3", "surf-4"),
        "new pane"
    );
    assert!(
        host.split_pane(&workspace, &PaneId("pane-2".to_owned()))
            .is_err(),
        "no pane opened is an error"
    );
    assert_eq!(
        recorder.calls.borrow().first().map(String::as_str),
        Some(
            "layout agents --count 1 --coordinator-ratio 0.5 --anchor-pane pane-2 --workspace ws-1"
        ),
        "commands"
    );
}

#[test]
fn keys_blocked_states_and_closes_name_the_surface() {
    let recorder = Recorder::default();
    let host = Wmux::new(&recorder);
    let surface = SurfaceId("surf-1".to_owned());
    host.send_key(&surface, Key::Ctrl('c')).unwrap();
    host.send_key(&surface, Key::Enter).unwrap();
    host.show_blocked(
        &surface,
        "Ship it?",
        &[Choice {
            id: "yes".to_owned(),
            label: "1 Ship it".to_owned(),
            key: "1".to_owned(),
        }],
    )
    .unwrap();
    host.clear_blocked(&surface).unwrap();
    host.close_surface(&surface).unwrap();
    assert_eq!(
        *recorder.calls.borrow(),
        [
            "send-key c --surface surf-1 --ctrl",
            "send-key enter --surface surf-1",
            r#"report-agent --blocked Ship it? --choices [{"id":"yes","label":"1 Ship it","key":"1"}] --surface surf-1"#,
            "report-agent --unblocked --surface surf-1",
            "close-surface surf-1",
        ],
        "commands"
    );
}

#[test]
fn rename_surface_sets_the_custom_title() {
    let recorder = Recorder::answering(&[""]);
    Wmux::new(&recorder)
        .rename_surface(&SurfaceId("surf-1".to_owned()), "me-sim-cars - opus high")
        .unwrap();
    assert_eq!(
        recorder.calls.borrow().first().unwrap(),
        "rename-surface surf-1 me-sim-cars - opus high",
        "command"
    );
}

#[test]
fn a_read_screen_answer_gives_its_text_and_the_cursor_on_its_line() {
    let screen = parse_screen(&fixture("read-screen-suggestion.json")).unwrap();
    assert!(screen.text.starts_with('\n'), "text");
    let cursor = screen.cursor.unwrap();
    assert_eq!((cursor.line, cursor.column), (4, 2), "cursor");
    assert!(
        screen
            .text
            .lines()
            .nth(cursor.line)
            .unwrap()
            .starts_with('>'),
        "the cursor line is the prompt line"
    );
}

#[test]
fn a_read_screen_answer_of_the_whole_terminal_maps_the_cursor_row_directly() {
    let answer = r#"{"text":"a\nb\nc","rows":3,"cursorX":1,"cursorY":2}"#;
    let cursor = parse_screen(answer).unwrap().cursor.unwrap();
    assert_eq!((cursor.line, cursor.column), (2, 1), "cursor");
}

#[test]
fn a_cursor_above_the_returned_lines_is_dropped() {
    let answer = r#"{"text":"a\nb","rows":57,"cursorX":1,"cursorY":2}"#;
    assert_eq!(parse_screen(answer).unwrap().cursor, None, "cursor");
}

#[test]
fn a_read_screen_answer_that_is_not_json_is_plain_text() {
    let screen = parse_screen("> \nnext").unwrap();
    assert_eq!(screen.text, "> \nnext", "text");
    assert_eq!(screen.cursor, None, "cursor");
}

#[test]
fn json_without_text_is_a_parse_error() {
    parse_screen(r#"{"rows":3}"#).unwrap_err();
    parse_screen("[1]").unwrap_err();
}

#[test]
fn text_that_only_starts_like_json_is_plain_text() {
    let screen = parse_screen("{ not json\n> ").unwrap();
    assert_eq!(screen.text, "{ not json\n> ", "text");
    assert_eq!(screen.cursor, None, "cursor");
}

#[test]
fn scrollback_longer_than_the_terminal_maps_the_cursor_to_its_text_line() {
    let answer = r#"{"text":"a\nb\nc\nd\ne","rows":3,"cursorX":2,"cursorY":1}"#;
    let cursor = parse_screen(answer).unwrap().cursor.unwrap();
    assert_eq!((cursor.line, cursor.column), (3, 2), "cursor");
}

#[test]
fn a_cursor_row_without_its_columns_gives_no_cursor() {
    let answer = r#"{"text":"a\nb","rows":2,"cursorY":1}"#;
    assert_eq!(parse_screen(answer).unwrap().cursor, None, "cursor");
}

#[test]
fn reading_a_screen_runs_read_screen_and_unwraps_the_text() {
    let recorder = Recorder::answering(&[r#"{"text":"> ","rows":1,"cursorX":2,"cursorY":0}"#]);
    let host = Wmux::new(&recorder);
    let screen = host
        .read_screen(&SurfaceId("surf-1".to_owned()), 60)
        .unwrap();
    assert_eq!(screen.text, "> ", "text");
    assert_eq!(
        recorder.calls.borrow().as_slice(),
        ["read-screen --lines 60 --surface surf-1"],
        "call"
    );
}
