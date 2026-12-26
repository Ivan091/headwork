//! The process host: real child processes as panes, their logs as screens and a file as their input.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::time::{Duration, Instant};

use headwork_adapters::host::process::{EndProcess, ProcessHost};
use headwork_adapters::host::{HostError, Pane, PaneId, PaneTree, SurfaceId, Target, TerminalHost};
use headwork_adapters::proc;

fn guarded() -> EndProcess {
    Box::new(|record| {
        proc::end_recorded_tree(record)
            .map(drop)
            .map_err(|error| error.to_string())
    })
}

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_owned()).collect()
}

/// A program that runs for two minutes unless something ends it.
fn sleeper() -> Vec<String> {
    if cfg!(windows) {
        words(&["ping", "-n", "120", "127.0.0.1"])
    } else {
        words(&["sleep", "120"])
    }
}

/// A program that waits for a line of input and prints it after `got `.
fn echoer() -> Vec<String> {
    if cfg!(windows) {
        words(&[
            "cmd",
            "/V:ON",
            "/C",
            "ping -n 6 127.0.0.1 >nul & set /p line= & echo got !line!",
        ])
    } else {
        words(&[
            "sh",
            "-c",
            "until read -r line; do sleep 0.1; done; echo got $line",
        ])
    }
}

fn spawn(host: &ProcessHost, dir: &Path, argv: &[String]) -> Pane {
    let (workspace, _) = host.ensure_workspace("app", dir).unwrap();
    host.spawn(&workspace, dir, "app/thing", argv, &Target::Tab)
        .unwrap()
}

fn state_of(host: &ProcessHost, surface: &SurfaceId) -> String {
    host.surface_states()
        .unwrap()
        .into_iter()
        .find(|state| &state.surface == surface)
        .unwrap()
        .state
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "no {what} within a minute");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
}

#[test]
fn typed_text_reaches_the_program_and_its_output_is_the_screen() {
    let dir = tempdir();
    let host = ProcessHost::new(dir.path().join("host"), guarded());
    let pane = spawn(&host, dir.path(), &echoer());
    assert!(
        pane.running && pane.pid.is_some(),
        "a real process: {pane:?}"
    );
    host.send_text(&pane.surface, "hello\n").unwrap();
    wait_for("echo", || {
        host.read_screen(&pane.surface, 5)
            .unwrap()
            .text
            .contains("got hello")
    });
    wait_for("exit", || state_of(&host, &pane.surface) == "exited");
    assert!(!host.panes().unwrap().iter().any(|open| open.running));
}

#[test]
fn a_second_host_over_the_folder_sees_the_pane_and_ends_it() {
    let dir = tempdir();
    let folder = dir.path().join("host");
    let pane = spawn(
        &ProcessHost::new(&folder, guarded()),
        dir.path(),
        &sleeper(),
    );
    let later = ProcessHost::new(&folder, guarded());
    assert_eq!(state_of(&later, &pane.surface), "alive");
    later.kill_agent(&pane.agent).unwrap();
    wait_for("exit", || state_of(&later, &pane.surface) == "exited");
    later.close_surface(&pane.surface).unwrap();
    assert!(later.panes().unwrap().is_empty(), "the pane is forgotten");
}

#[test]
fn a_refused_kill_fails_and_a_close_keeps_and_reports_the_program_it_left() {
    let dir = tempdir();
    let folder = dir.path().join("host");
    let refusing = ProcessHost::new(&folder, Box::new(|_| Err("not yours".to_owned())));
    let pane = spawn(&refusing, dir.path(), &sleeper());
    let error = refusing.kill_agent(&pane.agent).unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message == "not yours"),
        "{error}"
    );
    assert_eq!(state_of(&refusing, &pane.surface), "alive");
    let workspace = pane.workspace.unwrap();
    refusing.close_workspace(&workspace).unwrap();
    assert!(!refusing.workspace_exists(&workspace).unwrap(), "closed");
    let later = ProcessHost::new(&folder, guarded());
    let events = later.take_events();
    assert!(
        events.len() == 1 && events[0].text.contains("left running"),
        "{events:?}"
    );
    assert!(later.take_events().is_empty(), "reported once");
    let pid = pane.pid.unwrap();
    let left = later.left_running().unwrap();
    assert_eq!(left.len(), 1, "still tracked after the report");
    assert_eq!(left[0].pid, Some(pid));
    assert!(proc::is_alive(pid).unwrap(), "the program was left alone");
    proc::kill_tree(pid).unwrap();
    wait_for("the ended program to drop out", || {
        later.left_running().unwrap().is_empty()
    });
}

fn surfaces_by_pane(host: &ProcessHost, pane: &Pane) -> Vec<(PaneId, Vec<SurfaceId>)> {
    host.layout(pane.workspace.as_ref().unwrap())
        .unwrap()
        .cells()
        .into_iter()
        .map(|cell| (cell.pane, cell.surfaces))
        .collect()
}

#[test]
fn panes_split_take_tabs_and_close() {
    let dir = tempdir();
    let host = ProcessHost::new(dir.path().join("host"), guarded());
    let (workspace, _) = host.ensure_workspace("app", dir.path()).unwrap();
    let PaneTree::Leaf { pane: first, .. } = host.layout(&workspace).unwrap() else {
        panic!("a new workspace is one pane");
    };
    assert!(!first.as_str().is_empty(), "with a real id");
    let into = |pane: &PaneId, replace_tab| Target::Pane {
        pane: pane.clone(),
        replace_tab,
    };
    let start =
        |target: &Target| host.spawn(&workspace, dir.path(), "app/thing", &sleeper(), target);
    let one = start(&into(&first, true)).unwrap();
    assert!(matches!(
        start(&into(&PaneId("pane-none".to_owned()), false)),
        Err(HostError::Missing(_))
    ));

    let (second, shell) = host.split(&one.surface, false).unwrap();
    let (third, other) = host.split_pane(&workspace, &first).unwrap();
    assert_eq!(
        surfaces_by_pane(&host, &one),
        vec![
            (first.clone(), vec![one.surface.clone()]),
            (third.clone(), vec![other]),
            (second.clone(), vec![shell]),
        ]
    );
    let two = start(&into(&second, true)).unwrap();
    let three = start(&into(&second, false)).unwrap();
    let four = start(&into(&second, true)).unwrap();
    wait_for("replaced program's end", || {
        !proc::is_alive(two.pid.unwrap()).unwrap()
    });
    assert_eq!(
        surfaces_by_pane(&host, &one)[2],
        (second.clone(), vec![three.surface.clone(), four.surface])
    );

    host.close_pane(&second).unwrap();
    host.close_pane(&third).unwrap();
    wait_for("closed pane's end", || {
        !proc::is_alive(three.pid.unwrap()).unwrap()
    });
    assert_eq!(surfaces_by_pane(&host, &one).len(), 1);
    host.close_surface(&one.surface).unwrap();
    assert_eq!(surfaces_by_pane(&host, &one), vec![(first, Vec::new())]);
}
