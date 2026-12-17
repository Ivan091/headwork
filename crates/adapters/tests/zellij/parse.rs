use crate::common;
use crate::support::{
    CLIENTS_HEADER, CLIENTS_ONE, Recorder, glued_claude_bottom, host, json_pane, leaf, listing,
    parsed, plugin, rule, surface,
};
use headwork_adapters::host::zellij::{
    pane_tree, parse_clients, parse_sessions, screen_rows, session_name, tab_title,
    variables_to_drop, viewport_screen, workspace_parts,
};
use headwork_adapters::host::{Cursor, HostError, Key, PaneTree, TerminalHost};
use headwork_core::watch::{PromptState, prompt_state};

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

/// The bottom of an idle Claude Code pane ten cells wide as `dump-screen` prints it: rows that reach the last column
/// glued to the next one.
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
