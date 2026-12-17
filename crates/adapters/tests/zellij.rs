//! The Zellij adapter: parsers and the layout against saved `list-panes` output, and the command lines it sends, through a
//! recording runner.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on a bad fixture"
)]

mod common;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use headwork_adapters::host::zellij::{
    Client, CursorQueries, EVENT_SHARED_SESSION_KEPT, ListedPane, Runner, Zellij, pane_tree,
    parse_clients, parse_panes, parse_sessions, screen_rows, session_name, tab_title,
    variables_to_drop, viewport_screen, workspace_parts,
};
use headwork_adapters::host::{
    AgentId, Choice, Cursor, HostError, Key, PaneId, PaneTree, SurfaceId, Target, TerminalHost,
    WorkspaceId,
};
use headwork_core::watch::{PromptState, prompt_state};

#[derive(Debug, Default)]
struct Recorder {
    answers: RefCell<VecDeque<Result<String, String>>>,
    calls: RefCell<Vec<String>>,
    attached: RefCell<Vec<String>>,
    no_hidden_client: bool,
    touch_error: Option<String>,
}

impl Recorder {
    fn answering(answers: &[&str]) -> Self {
        Self {
            answers: RefCell::new(answers.iter().map(|a| Ok((*a).to_owned())).collect()),
            ..Self::default()
        }
    }

    fn then_failing(self, message: &str) -> Self {
        self.answers.borrow_mut().push_back(Err(message.to_owned()));
        self
    }

    fn then_answering(self, text: &str) -> Self {
        self.answers.borrow_mut().push_back(Ok(text.to_owned()));
        self
    }

    fn calls(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .filter(|call| !call.starts_with("[touch]"))
            .cloned()
            .collect()
    }
}

impl Runner for &Recorder {
    fn run(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError> {
        let line = args.join(" ");
        let shown = pane.map_or_else(|| line.clone(), |pane| format!("[pane {pane}] {line}"));
        self.calls.borrow_mut().push(shown);
        match self.answers.borrow_mut().pop_front() {
            Some(Err(message)) => Err(HostError::Failed {
                command: line,
                message,
            }),
            Some(Ok(text)) => Ok(text),
            None => Ok(String::new()),
        }
    }

    fn attach(&self, session: &str, cwd: &Path) -> Result<(), HostError> {
        self.attached
            .borrow_mut()
            .push(format!("{session} in {}", cwd.display()));
        Ok(())
    }

    fn hidden_client(&self, session: &str) -> Result<Client, HostError> {
        self.calls
            .borrow_mut()
            .push(format!("[hidden client] {session}"));
        if self.no_hidden_client {
            return Err(HostError::Missing("no hidden client here".to_owned()));
        }
        Ok(Client::none())
    }

    fn touch_client(&self, session: &str, _wait: Duration) -> Result<(), HostError> {
        self.calls.borrow_mut().push(format!("[touch] {session}"));
        self.touch_error
            .as_ref()
            .map_or(Ok(()), |message| Err(HostError::Missing(message.clone())))
    }
}

fn host<'a>(recorder: &'a Recorder, labels: &Path) -> Zellij<&'a Recorder> {
    Zellij::new(recorder, labels.to_path_buf()).with_shell(PathBuf::from("bash"))
}

fn json_pane(
    id: u32,
    title: &str,
    command: Option<&str>,
    geometry: (i32, i32, i32, i32),
    status: &str,
) -> String {
    let (x, y, columns, rows) = geometry;
    let command = command.map_or_else(|| "null".to_owned(), |c| format!("{c:?}"));
    format!(
        r#"{{"id":{id},"is_plugin":false,"is_floating":false,"exited":false,"title":{title:?},"pane_x":{x},"pane_y":{y},
        "pane_columns":{columns},"pane_rows":{rows},"terminal_command":{command},"pane_cwd":"C:\\Code",
        "attention":{{"status":{status:?},"text":"","detail":{{"kind":null}}}}}}"#
    )
}

fn plugin() -> String {
    r#"{"id":2,"is_plugin":true,"is_floating":false,"exited":false,"title":"tab-bar","pane_x":0,"pane_y":0,
    "pane_columns":50,"pane_rows":1,"terminal_command":null,"attention":{"status":"Idle","text":"","detail":{}}}"#
        .to_owned()
}

fn listing(panes: &[String]) -> String {
    format!("[{}]", panes.join(","))
}

fn parsed(panes: &[String]) -> Vec<ListedPane> {
    parse_panes(&listing(panes)).unwrap()
}

fn leaf(session: &str, surfaces: &[u32]) -> PaneTree {
    PaneTree::Leaf {
        pane: PaneId(format!("{session}:{}", surfaces.first().unwrap())),
        surfaces: surfaces
            .iter()
            .map(|n| SurfaceId(format!("{session}:{n}")))
            .collect(),
    }
}

fn ws() -> WorkspaceId {
    WorkspaceId("hw".to_owned())
}

fn surface(n: u32) -> SurfaceId {
    SurfaceId(format!("hw:{n}"))
}

#[test]
fn sessions_parse_without_the_exited_ones() {
    let text =
        "alpha [Created 2m ago] \nbeta [Created 1h ago] (EXITED - attach to resurrect)\ngamma\n";
    assert_eq!(parse_sessions(text), ["alpha", "gamma"], "live only");
    assert!(parse_sessions("").is_empty(), "none");
}

#[test]
fn session_names_keep_kebab_characters_and_map_the_rest_to_a_dash() {
    assert_eq!(session_name("me-sim"), "me-sim", "kebab");
    assert_eq!(session_name("me sim/x:y"), "me-sim-x-y", "other characters");
    assert_eq!(session_name(""), "headwork", "empty");
}

#[test]
fn the_server_environment_loses_task_and_tool_variables_but_keeps_the_headwork_home() {
    let names = [
        "PATH",
        "HOME",
        "CLAUDECODE",
        "CLAUDE_CONFIG_DIR",
        "ZELLIJ",
        "ZELLIJ_PANE_ID",
        "ZELLIJ_SESSION_NAME",
        "WMUX_SURFACE_ID",
        "CMUX_SURFACE_ID",
        "HEADWORK_TASK",
        "HEADWORK_HOME",
        "headwork_session",
    ];
    assert_eq!(
        variables_to_drop(names),
        [
            "CLAUDECODE",
            "CLAUDE_CONFIG_DIR",
            "ZELLIJ",
            "ZELLIJ_PANE_ID",
            "ZELLIJ_SESSION_NAME",
            "WMUX_SURFACE_ID",
            "CMUX_SURFACE_ID",
            "HEADWORK_TASK",
            "headwork_session",
        ],
        "dropped"
    );
}

#[test]
fn one_pane_is_one_leaf_and_plugin_and_floating_panes_are_ignored() {
    let floating = json_pane(9, "float", Some("x"), (5, 5, 10, 10), "Idle")
        .replace("\"is_floating\":false", "\"is_floating\":true");
    let panes = parsed(&[
        plugin(),
        json_pane(0, "bash", None, (0, 1, 50, 48), "Idle"),
        floating,
    ]);
    assert_eq!(pane_tree("hw", &panes), Some(leaf("hw", &[0])), "one leaf");
    assert_eq!(pane_tree("hw", &[]), None, "nothing");
}

#[test]
fn panes_side_by_side_are_a_split_with_the_ratio_of_their_widths() {
    let panes = parsed(&[
        json_pane(0, "a", None, (0, 1, 20, 48), "Idle"),
        json_pane(1, "b", Some("x"), (20, 1, 60, 48), "Idle"),
    ]);
    let PaneTree::Split { down, ratio, parts } = pane_tree("hw", &panes).unwrap() else {
        panic!("a split");
    };
    assert!(!down, "side by side");
    assert!((ratio - 0.25).abs() < 1e-9, "ratio {ratio}");
    assert_eq!(parts, [leaf("hw", &[0]), leaf("hw", &[1])], "parts");
}

#[test]
fn a_grid_is_cut_by_the_full_height_line_first_and_then_by_rows() {
    let panes = parsed(&[
        json_pane(0, "tl", None, (0, 1, 13, 24), "Idle"),
        json_pane(9, "tm", Some("x"), (13, 1, 13, 24), "Idle"),
        json_pane(8, "bl", Some("x"), (0, 25, 26, 24), "Idle"),
        json_pane(1, "r1", Some("x"), (26, 1, 24, 24), "Idle"),
        json_pane(10, "r2", Some("x"), (26, 25, 24, 24), "Idle"),
    ]);
    let tree = pane_tree("hw", &panes).unwrap();
    let expected = PaneTree::Split {
        down: false,
        ratio: 0.52,
        parts: vec![
            PaneTree::Split {
                down: true,
                ratio: 0.5,
                parts: vec![
                    PaneTree::Split {
                        down: false,
                        ratio: 0.5,
                        parts: vec![leaf("hw", &[0]), leaf("hw", &[9])],
                    },
                    leaf("hw", &[8]),
                ],
            },
            PaneTree::Split {
                down: true,
                ratio: 0.5,
                parts: vec![leaf("hw", &[1]), leaf("hw", &[10])],
            },
        ],
    };
    assert_eq!(tree, expected, "grid");
    let order: Vec<String> = tree.cells().into_iter().map(|c| c.pane.0).collect();
    assert_eq!(
        order,
        ["hw:0", "hw:9", "hw:8", "hw:1", "hw:10"],
        "layout order"
    );
}

#[test]
fn panes_in_one_rectangle_are_one_leaf_with_several_surfaces() {
    let panes = parsed(&[
        json_pane(0, "a", None, (0, 1, 25, 48), "Idle"),
        json_pane(5, "b", Some("x"), (0, 1, 25, 48), "Idle"),
        json_pane(4, "c", Some("x"), (25, 1, 25, 48), "Idle"),
        json_pane(11, "d", Some("x"), (0, 1, 25, 48), "Idle"),
    ]);
    let PaneTree::Split { parts, .. } = pane_tree("hw", &panes).unwrap() else {
        panic!("a split");
    };
    assert_eq!(
        parts,
        [leaf("hw", &[0, 5, 11]), leaf("hw", &[4])],
        "stack and neighbour"
    );
}

#[test]
fn collapsed_one_row_panes_join_the_expanded_pane_of_their_stack() {
    let panes = parsed(&[
        json_pane(0, "a", None, (0, 1, 25, 1), "Idle"),
        json_pane(5, "b", Some("x"), (0, 2, 25, 1), "Idle"),
        json_pane(7, "c", Some("x"), (0, 3, 25, 46), "Idle"),
        json_pane(1, "d", Some("x"), (25, 1, 25, 48), "Idle"),
    ]);
    let PaneTree::Split { parts, .. } = pane_tree("hw", &panes).unwrap() else {
        panic!("a split");
    };
    assert_eq!(parts, [leaf("hw", &[0, 5, 7]), leaf("hw", &[1])], "stack");
}

#[test]
fn a_pane_above_a_stack_stays_apart_from_the_stack() {
    let panes = parsed(&[
        json_pane(1, "top", Some("x"), (0, 1, 50, 20), "Idle"),
        json_pane(0, "s1", None, (0, 21, 50, 1), "Idle"),
        json_pane(5, "s2", Some("x"), (0, 22, 50, 27), "Idle"),
    ]);
    let PaneTree::Split { down, parts, .. } = pane_tree("hw", &panes).unwrap() else {
        panic!("a split");
    };
    assert!(down, "stacked top to bottom");
    assert_eq!(
        parts,
        [leaf("hw", &[1]), leaf("hw", &[0, 5])],
        "top and stack"
    );
}

#[test]
fn panes_no_line_separates_fall_back_to_equal_parts_side_by_side() {
    let panes = parsed(&[
        json_pane(0, "a", None, (0, 1, 30, 30), "Idle"),
        json_pane(1, "b", Some("x"), (20, 10, 30, 30), "Idle"),
    ]);
    let PaneTree::Split { down, ratio, parts } = pane_tree("hw", &panes).unwrap() else {
        panic!("a split");
    };
    assert!(!down, "side by side");
    assert!((ratio - 0.5).abs() < 1e-9, "ratio");
    assert_eq!(parts.len(), 2, "two leaves");
}

#[test]
fn an_existing_session_is_not_created_again_and_a_new_one_is_made_in_the_folder() {
    let labels = common::tempdir();
    let existing = Recorder::answering(&["hw [Created 1m ago]\nother\n"]);
    let (id, created) = host(&existing, labels.path())
        .ensure_workspace("hw", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("hw", false), "found");
    assert!(existing.attached.borrow().is_empty(), "nothing attached");

    let ready = listing(&[plugin(), json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]);
    let welcome = listing(&[
        plugin(),
        json_pane(0, "bash", None, (0, 1, 50, 48), "Idle"),
        plugin()
            .replace("\"id\":2", "\"id\":4")
            .replace("\"is_floating\":false", "\"is_floating\":true"),
    ]);
    let fresh = Recorder::answering(&["other\n", &ready, &welcome]);
    let (id, created) = host(&fresh, labels.path())
        .ensure_workspace("my project", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        (id.as_str(), created),
        ("my-project", true),
        "created under a clean name"
    );
    assert!(
        fresh
            .calls()
            .contains(&"-s my-project action close-pane --pane-id plugin_4".to_owned()),
        "the floating welcome plugin that blocks splits is closed"
    );
    assert_eq!(
        fresh.attached.borrow().as_slice(),
        ["my-project in C:/Code"],
        "attached"
    );

    let none = Recorder::answering(&[]).then_failing("No active zellij sessions found.");
    assert!(
        host(&none, labels.path()).workspaces().unwrap().is_empty(),
        "no session is no workspace"
    );
}

#[test]
fn spawn_runs_the_program_directly_with_the_label_and_keeps_the_label_in_a_file() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["terminal_7\n"]);
    let argv = vec![
        "claude".to_owned(),
        "--session-id".to_owned(),
        "abc".to_owned(),
    ];
    let pane = host(&recorder, labels.path())
        .spawn(
            &ws(),
            Path::new("C:/Code/x"),
            "demo/sand",
            &argv,
            &Target::Tab,
        )
        .unwrap();
    assert_eq!(
        recorder.calls(),
        [
            "-s hw run --close-on-exit --no-focus --cwd C:/Code/x --name demo/sand -- claude --session-id abc"
        ],
        "a plain run"
    );
    assert_eq!(pane.agent, AgentId("hw:7".to_owned()), "agent");
    assert_eq!(pane.surface, surface(7), "surface");
    assert_eq!(pane.workspace, Some(ws()), "workspace");
    assert_eq!(pane.command, "claude --session-id abc", "command");
    assert!(pane.running && pane.pid.is_none(), "running without a pid");
    let file = labels.path().join("hw").join("7.label");
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        "demo/sand",
        "label file"
    );
}

#[test]
fn spawn_in_a_pane_stacks_or_replaces_through_the_pane_variable() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("hw")).unwrap();
    std::fs::write(labels.path().join("hw").join("0.label"), "shell").unwrap();
    let recorder = Recorder::answering(&["terminal_3\n", "terminal_4\n"]);
    let zellij = host(&recorder, labels.path());
    let argv = vec!["x".to_owned()];
    let pane = PaneId("hw:0".to_owned());
    zellij
        .spawn(
            &ws(),
            Path::new("C:/c"),
            "a",
            &argv,
            &Target::Pane {
                pane: pane.clone(),
                replace_tab: false,
            },
        )
        .unwrap();
    zellij
        .spawn(
            &ws(),
            Path::new("C:/c"),
            "b",
            &argv,
            &Target::Pane {
                pane,
                replace_tab: true,
            },
        )
        .unwrap();
    assert_eq!(
        recorder.calls(),
        [
            "[pane 0] -s hw run --close-on-exit --no-focus --cwd C:/c --name a --stacked -- x",
            "[pane 0] -s hw run --close-on-exit --no-focus --cwd C:/c --name b --in-place --close-replaced-pane -- x",
        ],
        "stacked, then in place"
    );
    assert!(
        !labels.path().join("hw").join("0.label").exists(),
        "the replaced pane's label is gone"
    );
    assert!(
        labels.path().join("hw").join("4.label").exists(),
        "the new pane's label"
    );
    let elsewhere = zellij.spawn(
        &ws(),
        Path::new("C:/c"),
        "c",
        &argv,
        &Target::Pane {
            pane: PaneId("other:1".to_owned()),
            replace_tab: false,
        },
    );
    assert!(
        matches!(elsewhere, Err(HostError::Missing(_))),
        "a pane of another session"
    );
}

#[test]
fn panes_read_the_label_file_else_the_title_and_prune_files_of_gone_panes() {
    let labels = common::tempdir();
    let dir = labels.path().join("hw");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("1.label"), "demo/sand\n").unwrap();
    std::fs::write(dir.join("8.label"), "gone").unwrap();
    let mut exited = json_pane(
        2,
        "plain title",
        Some("cmd.exe /c echo hi"),
        (25, 1, 25, 48),
        "Idle",
    );
    exited = exited.replace("\"exited\":false", "\"exited\":true");
    let listing = listing(&[
        plugin(),
        json_pane(0, "bash", None, (0, 1, 25, 48), "Idle"),
        json_pane(
            1,
            "titled",
            Some("claude --session-id abc"),
            (25, 1, 25, 24),
            "Working",
        ),
        exited,
    ]);
    let recorder = Recorder::answering(&["hw\n", &listing]);
    let panes = host(&recorder, labels.path()).panes().unwrap();
    assert_eq!(
        panes.len(),
        2,
        "the session's own shell is not a started program"
    );
    let first = panes.first().unwrap();
    assert_eq!(
        (first.label.as_str(), first.running),
        ("demo/sand", true),
        "label file wins"
    );
    assert_eq!(first.surface, surface(1), "surface");
    assert_eq!(first.command, "claude --session-id abc", "command");
    let second = panes.get(1).unwrap();
    assert_eq!(
        (second.label.as_str(), second.running),
        ("plain title", false),
        "title, exited"
    );
    assert!(dir.join("1.label").exists(), "kept");
    assert!(!dir.join("8.label").exists(), "pruned");
}

#[test]
fn surface_states_map_attention_and_read_the_claude_session_id() {
    let labels = common::tempdir();
    let mut blocked = json_pane(
        3,
        "c",
        Some("claude --resume 22222222"),
        (0, 25, 25, 24),
        "NeedsYou",
    );
    blocked = blocked.replace("\"text\":\"\"", "\"text\":\"Allow Bash?\"");
    let listing = listing(&[
        plugin(),
        json_pane(0, "shell", None, (0, 1, 25, 24), "NewOutput"),
        json_pane(
            1,
            "a",
            Some("claude --session-id 11111111 --model x"),
            (25, 1, 25, 24),
            "Working",
        ),
        json_pane(2, "b", Some("cmd.exe /c ping"), (25, 25, 25, 24), "Quiet"),
        blocked,
    ]);
    let recorder = Recorder::answering(&["hw\n", &listing]);
    let states = host(&recorder, labels.path()).surface_states().unwrap();
    let summary: Vec<(String, String, Option<String>, Option<String>)> = states
        .into_iter()
        .map(|s| (s.surface.0, s.state, s.session_id, s.blocked_reason))
        .collect();
    assert_eq!(
        summary,
        [
            (
                "hw:1".to_owned(),
                "working".to_owned(),
                Some("11111111".to_owned()),
                None
            ),
            ("hw:2".to_owned(), "idle".to_owned(), None, None),
            (
                "hw:3".to_owned(),
                "blocked".to_owned(),
                Some("22222222".to_owned()),
                Some("Allow Bash?".to_owned())
            ),
        ],
        "states"
    );
}

#[test]
fn keys_and_text_map_to_zellij_actions() {
    let labels = common::tempdir();
    let recorder = Recorder::default();
    let zellij = host(&recorder, labels.path());
    let target = surface(4);
    zellij.send_text(&target, "--help").unwrap();
    zellij.send_key(&target, Key::Enter).unwrap();
    zellij.send_key(&target, Key::Escape).unwrap();
    zellij.send_key(&target, Key::Char('y')).unwrap();
    zellij.send_key(&target, Key::Ctrl('C')).unwrap();
    assert!(
        zellij.send_key(&target, Key::Ctrl('1')).is_err(),
        "no such Ctrl key"
    );
    zellij.rename_surface(&target, "new title").unwrap();
    assert_eq!(
        recorder.calls(),
        [
            "-s hw action write-chars --pane-id terminal_4 -- --help",
            "-s hw action send-keys Enter --pane-id terminal_4",
            "-s hw action send-keys Esc --pane-id terminal_4",
            "-s hw action write-chars --pane-id terminal_4 -- y",
            "-s hw action send-keys Ctrl c --pane-id terminal_4",
            "-s hw action rename-pane --pane-id terminal_4 new title",
        ],
        "calls"
    );
}

#[test]
fn the_screen_is_the_last_lines_without_trailing_blanks() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["[]", "one\ntwo  \nthree\n\n   \n\n"]);
    let screen = host(&recorder, labels.path())
        .read_screen(&surface(2), 2)
        .unwrap();
    assert_eq!(screen.text, "two\nthree", "last two");
    assert_eq!(screen.cursor, None, "cursor");
    assert_eq!(
        recorder.calls(),
        [
            "-s hw action list-panes --json --all",
            "-s hw action dump-screen --pane-id terminal_2"
        ],
        "calls"
    );
}

fn rule(columns: usize) -> String {
    "\u{2500}".repeat(columns)
}

/// The bottom of an idle Claude Code pane ten cells wide as `dump-screen` prints it: rows that reach the last column
/// glued to the next one.
fn glued_claude_bottom() -> String {
    format!(
        "\u{25cf} You answered Red.\n\n\u{276f} hi\n{}\u{276f}\u{a0}\n{}  \u{1f343} Haiku 5\n  auto\n",
        rule(10),
        rule(10)
    )
}

#[test]
fn glued_rows_are_cut_at_the_pane_width_counting_wide_characters_twice() {
    assert_eq!(
        screen_rows("ab\u{1f343}cd\nxy", 4),
        ["ab\u{1f343}", "cd", "xy"],
        "a wide character fills two cells"
    );
    assert_eq!(
        screen_rows("abcd\u{1f343}", 5),
        ["abcd", "\u{1f343}"],
        "a wide character that does not fit starts the next row"
    );
    assert_eq!(
        screen_rows(&glued_claude_bottom(), 10),
        [
            "\u{25cf} You answ".to_owned(),
            "ered Red.".to_owned(),
            String::new(),
            "\u{276f} hi".to_owned(),
            rule(10),
            "\u{276f}\u{a0}".to_owned(),
            rule(10),
            "  \u{1f343} Haiku".to_owned(),
            " 5".to_owned(),
            "  auto".to_owned(),
        ],
        "rows"
    );
}

#[test]
fn an_idle_claude_pane_reads_as_idle_once_its_rows_are_cut_apart() {
    let glued = viewport_screen(&glued_claude_bottom(), None, None, 60);
    assert_eq!(
        prompt_state(&glued),
        PromptState::Draft("hi".to_owned()),
        "glued, the old prompt line counts"
    );
    let screen = viewport_screen(&glued_claude_bottom(), Some(10), Some((2, 5)), 60);
    assert_eq!(prompt_state(&screen), PromptState::Idle, "cut");
    assert_eq!(
        screen.cursor,
        Some(Cursor { line: 5, column: 1 }),
        "the cursor after the marker, on the trimmed row"
    );
    let last = viewport_screen(&glued_claude_bottom(), Some(10), Some((2, 5)), 6);
    assert_eq!(
        last.cursor,
        Some(Cursor { line: 1, column: 1 }),
        "the cursor follows the rows kept"
    );
    assert_eq!(
        viewport_screen(&glued_claude_bottom(), Some(10), Some((2, 5)), 3).cursor,
        None,
        "a cursor above the rows kept"
    );
}

#[test]
fn read_screen_takes_the_width_and_cursor_from_the_listing() {
    let labels = common::tempdir();
    let pane = r#"[{"id":2,"is_plugin":false,"title":"claude","pane_x":10,"pane_y":1,"pane_content_x":11,
        "pane_content_y":2,"pane_columns":12,"pane_rows":12,"pane_content_columns":10,"pane_content_rows":10,
        "cursor_coordinates_in_pane":[3,6],"terminal_command":"claude"}]"#;
    let dump = glued_claude_bottom();
    let recorder = Recorder::answering(&[pane, &dump]);
    let screen = host(&recorder, labels.path())
        .read_screen(&surface(2), 60)
        .unwrap();
    assert_eq!(prompt_state(&screen), PromptState::Idle, "idle");
    assert_eq!(
        screen.cursor,
        Some(Cursor { line: 5, column: 1 }),
        "the pane's frame row is not a screen row"
    );
}

#[test]
fn a_blocked_title_round_trips_and_a_gone_pane_is_fine() {
    let labels = common::tempdir();
    let choices = [
        Choice {
            id: "good".to_owned(),
            label: "Good".to_owned(),
            key: "1".to_owned(),
        },
        Choice {
            id: "drop".to_owned(),
            label: "2 Drop".to_owned(),
            key: "2".to_owned(),
        },
    ];
    let shown = listing(&[
        plugin(),
        json_pane(3, "demo/sand", Some("claude"), (0, 1, 50, 48), "Idle"),
    ]);
    let recorder = Recorder::answering(&[&shown]);
    host(&recorder, labels.path())
        .show_blocked(&surface(3), "Merge it?", &choices)
        .unwrap();
    let calls = recorder.calls();
    assert_eq!(
        calls.get(1).unwrap(),
        "-s hw action rename-pane --pane-id terminal_3 demo/sand \u{b7} needs you: Merge it? (1 Good \u{b7} 2 Drop)",
        "title"
    );
    assert!(
        calls
            .get(2)
            .unwrap()
            .starts_with("[pane 3] -s hw prompt notify needs you: Merge it?"),
        "notice: {calls:?}"
    );

    let blocked = listing(&[json_pane(
        3,
        "demo/sand \u{b7} needs you: Merge it? (1 Good)",
        Some("claude"),
        (0, 1, 50, 48),
        "Idle",
    )]);
    let cleared = Recorder::answering(&[&blocked]);
    host(&cleared, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(
        cleared.calls().get(1).unwrap(),
        "-s hw action rename-pane --pane-id terminal_3 demo/sand",
        "suffix stripped"
    );

    let plain = Recorder::answering(&[&shown]);
    host(&plain, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(plain.calls().len(), 1, "nothing to strip");

    let missing = Recorder::answering(&[&listing(&[plugin()])]);
    host(&missing, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    assert_eq!(
        missing.calls().len(),
        1,
        "a pane that is gone needs nothing"
    );

    let no_client = Recorder::answering(&[&shown])
        .then_answering("")
        .then_failing("No user is attached to this session");
    host(&no_client, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
}

#[test]
fn an_exited_session_of_the_same_name_is_deleted_before_a_new_one_is_made() {
    let labels = common::tempdir();
    let old = labels.path().join("hw");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("3.label"), "old").unwrap();
    let ready = listing(&[plugin(), json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]);
    let recorder = Recorder::answering(&[
        "other\nhw [Created 1h ago] (EXITED - attach to resurrect)\n",
        "",
        &ready,
        &ready,
    ]);
    let zellij = host(&recorder, labels.path());
    let (id, created) = zellij.ensure_workspace("hw", Path::new("C:/Code")).unwrap();
    assert_eq!((id.as_str(), created), ("hw", true), "created again");
    assert_eq!(
        recorder.calls().get(1).unwrap(),
        "delete-session hw",
        "the exited one is deleted first"
    );
    assert_eq!(recorder.attached.borrow().as_slice(), ["hw in C:/Code"]);
    assert!(!old.join("3.label").exists(), "the old labels are gone");
    let notes = zellij.take_notes();
    assert_eq!(notes.len(), 1, "one note: {notes:?}");
    assert!(notes[0].contains("hw"), "names the session");
    assert!(zellij.take_notes().is_empty(), "drained");

    let live = Recorder::answering(&["hw [Created 1m ago]\n"]);
    host(&live, labels.path())
        .ensure_workspace("hw", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(live.calls().len(), 1, "a live session deletes nothing");
}

#[test]
fn notify_fails_when_no_client_is_attached_but_show_blocked_does_not() {
    let labels = common::tempdir();
    let one = listing(&[json_pane(0, "bash", Some("x"), (0, 1, 50, 48), "Idle")]);
    let recorder = Recorder::answering(&["hw\n", CLIENTS_ONE, &one])
        .then_failing("No user is attached to this session");
    let error = host(&recorder, labels.path()).notify("hi").unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message.contains("No user is attached")),
        "reported: {error:?}"
    );
}

#[test]
fn closing_ends_the_pane_and_the_workspace_and_tolerates_what_is_gone() {
    let labels = common::tempdir();
    let dir = labels.path().join("hw");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("5.label"), "x").unwrap();
    let recorder = Recorder::default();
    let zellij = host(&recorder, labels.path());
    zellij.close_surface(&surface(5)).unwrap();
    zellij.kill_agent(&AgentId("hw:5".to_owned())).unwrap();
    zellij.close_pane(&PaneId("hw:5".to_owned())).unwrap();
    assert!(!dir.join("5.label").exists(), "label removed");
    zellij.close_workspace(&ws()).unwrap();
    assert!(!dir.exists(), "labels of the session removed");
    assert_eq!(
        recorder.calls(),
        [
            "-s hw action close-pane --pane-id terminal_5",
            "-s hw action close-pane --pane-id terminal_5",
            "-s hw action close-pane --pane-id terminal_5",
            "kill-session hw",
            "delete-session hw",
        ],
        "calls"
    );
    let gone = Recorder::answering(&[]).then_failing("No session named \"hw\" found.");
    let outcome = host(&gone, labels.path()).kill_agent(&AgentId("hw:5".to_owned()));
    assert!(
        outcome.is_ok(),
        "an already closed pane is fine: {outcome:?}"
    );
    let failing = Recorder::answering(&[]).then_failing("boom");
    assert!(
        host(&failing, labels.path())
            .close_surface(&surface(5))
            .is_err(),
        "other failures surface"
    );
}

#[test]
fn a_split_goes_beside_the_first_pane_of_the_layout_in_its_working_folder() {
    let labels = common::tempdir();
    let listing = listing(&[
        plugin(),
        json_pane(1, "right", Some("x"), (25, 1, 25, 48), "Idle"),
        json_pane(0, "left", None, (0, 1, 25, 48), "Idle"),
    ]);
    let recorder = Recorder::answering(&[&listing, &listing, &listing, "terminal_6\n"]);
    let (pane, shell) = host(&recorder, labels.path())
        .split(&surface(1), true)
        .unwrap();
    assert_eq!((pane.as_str(), shell.as_str()), ("hw:6", "hw:6"), "ids");
    assert_eq!(
        recorder.calls().last().unwrap(),
        "[pane 0] -s hw run --close-on-exit --no-focus --cwd C:\\Code --name shell --direction down -- bash",
        "split call"
    );

    let recorder = Recorder::answering(&[&listing, "terminal_7\n"]);
    let (pane, _) = host(&recorder, labels.path())
        .split_pane(&ws(), &PaneId("hw:1".to_owned()))
        .unwrap();
    assert_eq!(pane.as_str(), "hw:7", "new pane");
    assert!(
        recorder.calls().last().unwrap().starts_with(
            "[pane 1] -s hw run --close-on-exit --no-focus --cwd C:\\Code --name shell --direction right"
        ),
        "{:?}",
        recorder.calls()
    );
}

#[test]
fn surfaces_and_the_layout_come_from_list_panes() {
    let labels = common::tempdir();
    let listing = listing(&[
        plugin(),
        json_pane(0, "a", None, (0, 1, 25, 48), "Idle"),
        json_pane(1, "b", Some("x"), (25, 1, 25, 48), "Idle"),
    ]);
    let recorder = Recorder::answering(&[&listing, &listing]);
    let zellij = host(&recorder, labels.path());
    assert_eq!(
        zellij.surfaces(&ws()).unwrap(),
        [surface(0), surface(1)],
        "surfaces"
    );
    assert_eq!(zellij.layout(&ws()).unwrap().cells().len(), 2, "two cells");
    assert_eq!(
        recorder.calls(),
        [
            "-s hw action list-panes --json --all",
            "-s hw action list-panes --json --all"
        ],
        "calls"
    );
}

#[test]
fn ping_needs_the_program_and_notify_without_a_session_is_fine() {
    let labels = common::tempdir();
    let up = Recorder::answering(&["zellij 0.46.1\n"]);
    host(&up, labels.path()).ping().unwrap();
    assert_eq!(up.calls(), ["--version"], "version");
    let down = Recorder::answering(&[]).then_failing("nope");
    assert!(
        matches!(
            host(&down, labels.path()).ping(),
            Err(HostError::NotRunning)
        ),
        "not running"
    );

    let none = Recorder::answering(&[""]);
    host(&none, labels.path()).notify("hi").unwrap();
    assert_eq!(none.calls().len(), 1, "no session: only the listing");

    let listing = listing(&[plugin(), json_pane(0, "a", None, (0, 1, 50, 48), "Idle")]);
    let one = Recorder::answering(&["hw\n", CLIENTS_ONE, &listing]);
    host(&one, labels.path()).notify("hi").unwrap();
    assert_eq!(
        one.calls().last().unwrap(),
        "[pane 0] -s hw prompt notify hi --title headwork --timeout 10s",
        "notice"
    );
}

fn tabbed(pane: &str, tab: u32) -> String {
    pane.replacen(
        "\"is_plugin\":false",
        &format!("\"is_plugin\":false,\"tab_id\":{tab}"),
        1,
    )
}

fn tabs(listed: &[(u32, u32, &str)]) -> String {
    let items: Vec<String> = listed
        .iter()
        .map(|(id, position, name)| {
            format!(r#"{{"tab_id":{id},"position":{position},"name":{name:?}}}"#)
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn projects<'a>(recorder: &'a Recorder, labels: &Path) -> Zellij<&'a Recorder> {
    host(recorder, labels).with_project_sessions(true)
}

fn ready() -> String {
    listing(&[plugin(), json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")])
}

#[test]
fn workspace_ids_split_into_session_and_tab_and_tab_titles_lose_the_mark() {
    assert_eq!(workspace_parts("hw").unwrap(), ("hw", None), "a session");
    assert_eq!(workspace_parts("hw#3").unwrap(), ("hw", Some(3)), "a tab");
    assert!(
        matches!(workspace_parts("hw#x"), Err(HostError::Missing(_))),
        "a tab id must be a number"
    );
    assert_eq!(
        tab_title("alpha \u{b7} needs you"),
        "alpha",
        "mark stripped"
    );
    assert_eq!(tab_title("alpha"), "alpha", "plain title kept");
}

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
    let recorder = Recorder::answering(&["proj\n", &listed]);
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
    let recorder =
        Recorder::answering(&["headwork-control\n", &before, CLIENTS_ONE, "3\n", &after]);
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
fn an_open_control_tab_is_found_again() {
    let labels = common::tempdir();
    let listed = tabs(&[(0, 0, "desk"), (3, 1, "console \u{b7} needs you")]);
    let recorder = Recorder::answering(&["headwork-control\n", &listed]);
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
    let recorder = Recorder::answering(&["proj\n", &before, CLIENTS_ONE, "4\n", &after]);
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

    let off = Recorder::answering(&["hw\n"]);
    let found = host(&off, labels.path()).workspaces().unwrap();
    assert_eq!(found.len(), 1, "only the session");
    assert_eq!(off.calls(), ["list-sessions -n"], "no list-tabs call");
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
    let recorder = Recorder::default();
    projects(&recorder, labels.path())
        .with_shared_sessions(["headwork"])
        .close_workspace(&WorkspaceId("headwork-item-816-fix".to_owned()))
        .unwrap();
    assert_eq!(
        recorder.calls(),
        [
            "kill-session headwork-item-816-fix",
            "delete-session headwork-item-816-fix"
        ],
        "the task's own fallback session goes"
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

#[test]
fn a_failed_rename_of_a_fresh_project_session_closes_only_its_tab() {
    let labels = common::tempdir();
    let first = tabs(&[(0, 0, "Tab #1")]);
    let recorder = Recorder::answering(&["other\n", &ready(), &ready(), &first])
        .then_failing("rename refused")
        .then_answering("")
        .then_answering("alpha\n");
    let (id, _) = projects(&recorder, labels.path())
        .with_shared_sessions(["proj"])
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(id.as_str(), "alpha", "fell back to the task's own session");
    let calls = recorder.calls();
    assert!(
        calls.contains(&"-s proj action close-tab-by-id 0".to_owned()),
        "the tab it made is closed: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.starts_with("kill-session") || call.starts_with("delete-session")),
        "no session is ended: {calls:?}"
    );
}

#[test]
fn a_blocked_pane_marks_its_tab_only_with_project_sessions() {
    let labels = common::tempdir();
    let pane = |title: &str| {
        listing(&[
            plugin(),
            tabbed(
                &json_pane(3, title, Some("claude"), (0, 1, 50, 48), "Idle"),
                1,
            ),
        ])
    };
    let plain = tabs(&[(1, 0, "beta")]);
    let marked = tabs(&[(1, 0, "beta \u{b7} needs you")]);

    let shown = Recorder::answering(&[&pane("w"), "", &plain]);
    projects(&shown, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    assert!(
        shown
            .calls()
            .contains(&"-s hw action rename-tab-by-id 1 beta \u{b7} needs you".to_owned()),
        "tab marked: {:?}",
        shown.calls()
    );

    let cleared = Recorder::answering(&[&pane("w"), &marked]);
    projects(&cleared, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(
        cleared.calls().last().unwrap(),
        "-s hw action rename-tab-by-id 1 beta",
        "tab restored"
    );

    let off = Recorder::answering(&[&pane("w"), ""]);
    host(&off, labels.path())
        .show_blocked(&surface(3), "q", &[])
        .unwrap();
    assert!(
        !off.calls().iter().any(|call| call.contains("rename-tab")),
        "no tab rename: {:?}",
        off.calls()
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
    let recorder = Recorder::answering(&["proj\n", &before])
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
    let recorder = Recorder::answering(&["proj\n", &before, CLIENTS_ONE, "4\n", &before, &titled]);
    let (id, created) = projects(&recorder, labels.path())
        .ensure_workspace_in(Some("proj"), "alpha", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("proj#7", true), "found by title");
    assert_eq!(new_tabs(&recorder), 1, "one new-tab call");
}

#[test]
fn a_fresh_session_whose_first_tab_cannot_be_renamed_is_closed_before_the_fallback() {
    let labels = common::tempdir();
    let first = tabs(&[(0, 0, "Tab #1")]);
    let recorder = Recorder::answering(&["other\n", &ready(), &ready(), &first])
        .then_failing("boom")
        .then_answering("")
        .then_answering("")
        .then_answering("other\n")
        .then_answering(&ready())
        .then_answering(&ready())
        .then_answering("");
    let zellij = projects(&recorder, labels.path());
    falls_back(&recorder, &zellij);
    let calls = recorder.calls();
    assert!(
        calls.contains(&"kill-session proj".to_owned()),
        "killed: {calls:?}"
    );
    assert!(
        calls.contains(&"delete-session proj".to_owned()),
        "deleted: {calls:?}"
    );
}

#[test]
fn a_tab_stays_marked_while_another_pane_of_it_is_blocked() {
    let labels = common::tempdir();
    let shown = listing(&[
        plugin(),
        tabbed(
            &json_pane(
                3,
                "a \u{b7} needs you: q",
                Some("claude"),
                (0, 1, 25, 48),
                "Idle",
            ),
            1,
        ),
        tabbed(
            &json_pane(
                4,
                "b \u{b7} needs you: q",
                Some("claude"),
                (25, 1, 25, 48),
                "Idle",
            ),
            1,
        ),
    ]);
    let recorder = Recorder::answering(&[&shown]);
    projects(&recorder, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    let calls = recorder.calls();
    assert_eq!(calls.len(), 2, "list and rename-pane only: {calls:?}");
    assert!(
        !calls.iter().any(|call| call.contains("rename-tab")),
        "tab mark kept: {calls:?}"
    );
}

#[test]
fn clearing_a_blocked_pane_strips_the_tab_mark_even_with_project_sessions_off() {
    let labels = common::tempdir();
    let shown = listing(&[
        plugin(),
        tabbed(
            &json_pane(3, "w", Some("claude"), (0, 1, 50, 48), "Idle"),
            1,
        ),
    ]);
    let marked = tabs(&[(1, 0, "beta \u{b7} needs you")]);
    let recorder = Recorder::answering(&[&shown, &marked]);
    host(&recorder, labels.path())
        .clear_blocked(&surface(3))
        .unwrap();
    assert_eq!(
        recorder.calls().last().unwrap(),
        "-s hw action rename-tab-by-id 1 beta",
        "suffix stripped"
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

const CLIENTS_HEADER: &str = "CLIENT_ID  ZELLIJ_PANE_ID RUNNING_COMMAND\n";
const CLIENTS_ONE: &str =
    "CLIENT_ID  ZELLIJ_PANE_ID RUNNING_COMMAND\n10         plugin_8       zellij:session-manager\n";

#[test]
fn list_clients_rows_with_a_numeric_id_are_the_clients() {
    let table: [(&str, &[u32]); 7] = [
        (CLIENTS_HEADER, &[]),
        (CLIENTS_ONE, &[10]),
        (
            "CLIENT_ID  ZELLIJ_PANE_ID RUNNING_COMMAND\n1  terminal_3  bash\n2  plugin_8  zellij:tab-bar\n7  terminal_1  claude\n",
            &[1, 2, 7],
        ),
        ("1 terminal_0 bash\n", &[1]),
        ("", &[]),
        ("\n  \n", &[]),
        ("garbage in\nnot a table\n", &[]),
    ];
    for (text, expected) in table {
        assert_eq!(parse_clients(text), expected, "{text:?}");
    }
}

fn one_pane() -> String {
    listing(&[json_pane(0, "a", None, (0, 1, 50, 48), "Idle")])
}

fn prompts(recorder: &Recorder) -> Vec<String> {
    recorder
        .calls()
        .into_iter()
        .filter(|call| call.contains("prompt notify"))
        .collect()
}

#[test]
fn notify_goes_to_the_session_that_has_a_client_and_to_no_other() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[
        "a\nb\nc\n",
        CLIENTS_HEADER,
        CLIENTS_HEADER,
        CLIENTS_ONE,
        &one_pane(),
    ]);
    host(&recorder, labels.path()).notify("hi").unwrap();
    assert_eq!(
        prompts(&recorder),
        ["[pane 0] -s c prompt notify hi --title headwork --timeout 10s"],
        "only c"
    );
}

#[test]
fn notify_reaches_every_session_with_a_client() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[
        "a\nb\nc\n",
        CLIENTS_ONE,
        &one_pane(),
        "",
        CLIENTS_HEADER,
        CLIENTS_ONE,
        &one_pane(),
    ]);
    host(&recorder, labels.path()).notify("hi").unwrap();
    let sent = prompts(&recorder);
    assert_eq!(sent.len(), 2, "two notices: {sent:?}");
    assert!(sent[0].contains("-s a "), "first: {sent:?}");
    assert!(sent[1].contains("-s c "), "second: {sent:?}");
}

#[test]
fn notify_with_no_client_anywhere_fails_without_a_prompt() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["a\nb\n", CLIENTS_HEADER, CLIENTS_HEADER]);
    let error = host(&recorder, labels.path()).notify("hi").unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message.contains("No user is attached")),
        "reported: {error:?}"
    );
    assert!(
        prompts(&recorder).is_empty(),
        "no prompt: {:?}",
        recorder.calls()
    );
}

#[test]
fn notify_without_a_session_makes_no_further_call() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[""]);
    host(&recorder, labels.path()).notify("hi").unwrap();
    assert_eq!(recorder.calls().len(), 1, "only the listing");
}

#[test]
fn notify_skips_a_session_that_went_away_and_notifies_the_rest() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["a\nb\n"])
        .then_failing("Session 'a' not found")
        .then_answering(CLIENTS_ONE)
        .then_answering(&one_pane());
    host(&recorder, labels.path()).notify("hi").unwrap();
    let sent = prompts(&recorder);
    assert_eq!(sent.len(), 1, "one notice: {sent:?}");
    assert!(sent[0].contains("-s b "), "to b: {sent:?}");
}

#[test]
fn notify_fails_when_the_only_client_detached_before_the_send() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["a\n", CLIENTS_ONE, &one_pane()])
        .then_failing("No user is attached to this session to answer the prompt");
    let error = host(&recorder, labels.path()).notify("hi").unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message.contains("No user is attached")),
        "reported: {error:?}"
    );
}

fn fresh_session(recorder: &Recorder, zellij: &Zellij<&Recorder>) {
    let _ = recorder;
    zellij
        .ensure_workspace("my project", Path::new("C:/Code"))
        .unwrap();
}

fn created_answers() -> Vec<String> {
    vec![
        "other\n".to_owned(),
        listing(&[plugin(), json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]),
        listing(&[plugin(), json_pane(0, "bash", None, (0, 1, 50, 48), "Idle")]),
    ]
}

fn fresh_recorder() -> Recorder {
    let answers = created_answers();
    Recorder::answering(&answers.iter().map(String::as_str).collect::<Vec<_>>())
}

fn touches(recorder: &Recorder) -> Vec<String> {
    recorder
        .calls
        .borrow()
        .iter()
        .filter(|call| call.starts_with("[touch]"))
        .cloned()
        .collect()
}

#[test]
fn a_new_session_is_touched_and_the_event_says_so() {
    let labels = common::tempdir();
    let recorder = fresh_recorder();
    let zellij = host(&recorder, labels.path());
    fresh_session(&recorder, &zellij);
    assert_eq!(
        touches(&recorder),
        ["[touch] my-project"],
        "one touch after the session was made"
    );
    let events = zellij.take_events();
    assert_eq!(events.len(), 1, "one event");
    assert_eq!(events[0].kind, "host-session-touched", "kind");
    assert_eq!(events[0].text, "my-project", "session");
    assert!(zellij.take_events().is_empty(), "drained");
}

#[test]
fn a_burst_of_touches_in_one_second_costs_one_client() {
    let labels = common::tempdir();
    let recorder = fresh_recorder();
    let zellij = host(&recorder, labels.path());
    fresh_session(&recorder, &zellij);
    for _ in 0..3 {
        recorder
            .answers
            .borrow_mut()
            .push_back(Ok("my-project [Created 1m ago]\n".to_owned()));
        zellij
            .ensure_workspace("my-project", Path::new("C:/Code"))
            .unwrap();
    }
    assert_eq!(touches(&recorder).len(), 1, "debounced");
    std::thread::sleep(Duration::from_millis(1100));
    recorder
        .answers
        .borrow_mut()
        .push_back(Ok("my-project [Created 1m ago]\n".to_owned()));
    zellij
        .ensure_workspace("my-project", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(touches(&recorder).len(), 2, "touched again after a second");
}

#[test]
fn an_existing_session_is_touched_when_it_is_opened_again() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["my-project [Created 2h ago]\n"]);
    let zellij = host(&recorder, labels.path());
    let (_, created) = zellij
        .ensure_workspace("my-project", Path::new("C:/Code"))
        .unwrap();
    assert!(!created, "reused");
    assert_eq!(touches(&recorder).len(), 1, "touched though it existed");
}

#[test]
fn a_spawn_touches_its_session_and_a_failed_touch_does_not_fail_it() {
    let labels = common::tempdir();
    let ok = Recorder {
        touch_error: Some("no pty".to_owned()),
        ..Recorder::answering(&["terminal_3\n"])
    };
    let zellij = host(&ok, labels.path());
    let pane = zellij
        .spawn(
            &WorkspaceId("my-project".to_owned()),
            Path::new("C:/Code"),
            "task",
            &["claude".to_owned()],
            &Target::Tab,
        )
        .unwrap();
    assert_eq!(
        pane.surface.as_str(),
        "my-project:3",
        "the spawn went through"
    );
    assert_eq!(touches(&ok).len(), 1, "touched after the spawn");
    let events = zellij.take_events();
    assert_eq!(events[0].kind, "host-touch-failed", "kind");
    assert!(events[0].text.contains("no pty"), "the error: {events:?}");
}

#[test]
fn the_tick_touches_a_live_session_with_no_client_every_pass() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("old-task")).unwrap();
    std::fs::create_dir_all(labels.path().join("gone-task")).unwrap();
    let recorder = Recorder::answering(&["old-task [Created 2h ago]\nother\n"]);
    let zellij = host(&recorder, labels.path());
    zellij.touch_untouched().unwrap();
    assert_eq!(
        touches(&recorder),
        ["[touch] old-task"],
        "only the live session headwork has a folder for"
    );
    assert_eq!(
        zellij.take_events()[0].kind,
        "host-session-touched",
        "event"
    );
}

#[test]
fn a_session_with_a_client_is_left_for_a_later_touch() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("busy")).unwrap();
    let recorder = Recorder::answering(&["busy [Created 2h ago]\n", "1 | Zellij | 80x24\n"]);
    let zellij = host(&recorder, labels.path());
    zellij.touch_untouched().unwrap();
    assert!(
        touches(&recorder).is_empty(),
        "no second client beside the user's"
    );
    assert!(zellij.take_events().is_empty(), "no event");
}

#[test]
fn a_session_headwork_never_closed_and_zellij_no_longer_lists_is_deleted() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("task-a")).unwrap();
    let surface = SurfaceId("task-a:1".to_owned());
    let gone = Recorder::answering(&["other\n"]);
    assert!(host(&gone, labels.path()).session_deleted(&surface), "gone");
    let alive = Recorder::answering(&["task-a [Created 1m ago]\n"]);
    assert!(
        !host(&alive, labels.path()).session_deleted(&surface),
        "alive"
    );
    let exited = Recorder::answering(&["task-a [Created 1m ago] (EXITED - attach to resurrect)\n"]);
    assert!(
        !host(&exited, labels.path()).session_deleted(&surface),
        "exited can be resurrected"
    );
    let closed = Recorder::answering(&["other\n"]);
    assert!(
        !host(&closed, labels.path()).session_deleted(&SurfaceId("task-b:1".to_owned())),
        "headwork closed it: no folder"
    );
}

#[test]
fn cursor_queries_are_counted_also_when_split_across_reads() {
    let table: &[(&[&[u8]], &[usize])] = &[
        (&[b"\x1b[6n"], &[1]),
        (&[b"text"], &[0]),
        (&[b"\x1b[6n\x1b[6n"], &[2]),
        (&[b"a\x1b[", b"6nb"], &[0, 1]),
        (&[b"\x1b", b"[", b"6", b"n"], &[0, 0, 0, 1]),
        (&[b"\x1b[6n", b"6n"], &[1, 0]),
        (&[b"\x1b[?6n", b"\x1b[6"], &[0, 0]),
        (&[b"\x1b[?9001h"], &[0]),
    ];
    for (chunks, expected) in table {
        let mut queries = CursorQueries::default();
        let found: Vec<usize> = chunks.iter().map(|chunk| queries.feed(chunk)).collect();
        assert_eq!(&found, expected, "{chunks:?}");
    }
}
