use std::path::Path;

use crate::common;
use crate::support::{
    CLIENTS_ONE, Recorder, glued_claude_bottom, host, json_pane, listing, plugin, surface, ws,
};
use headwork_adapters::host::zellij::CursorQueries;
use headwork_adapters::host::{AgentId, Cursor, HostError, PaneId, Target, TerminalHost};
use headwork_core::watch::{PromptState, prompt_state};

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
fn ping_needs_the_program_and_notify_without_a_session_reaches_nobody() {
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
    host(&none, labels.path()).notify("hi").unwrap_err();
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

#[test]
fn a_run_that_printed_no_pane_id_is_found_by_its_title() {
    let labels = common::tempdir();
    let shell = json_pane(3, "bash", Some("bash"), (0, 0, 80, 24), "Idle");
    let started = json_pane(9, "demo/sand", Some("claude"), (0, 24, 80, 24), "Idle");
    let recorder = Recorder::answering(&["\n", &listing(&[shell, started])]);
    let pane = host(&recorder, labels.path())
        .spawn(
            &ws(),
            Path::new("C:/Code/x"),
            "demo/sand",
            &["claude".to_owned()],
            &Target::Tab,
        )
        .unwrap();
    assert_eq!(pane.surface, surface(9), "the pane titled with the label");
    assert_eq!(
        recorder.calls()[1],
        "-s hw action list-panes --json --all",
        "the lookup lists the panes"
    );
}
