//! The process host: real child processes as panes, their logs as screens and a file as their input.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::time::{Duration, Instant};

use headwork_adapters::host::process::{EndProcess, ProcessHost};
use headwork_adapters::host::{HostError, Key, Pane, SurfaceId, Target, TerminalHost};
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
            "ping -n 4 127.0.0.1 >nul & set /p line= & echo got !line!",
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
    host.send_text(&pane.surface, "hello").unwrap();
    host.send_key(&pane.surface, Key::Enter).unwrap();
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
fn a_refused_kill_leaves_the_program_and_the_pane() {
    let dir = tempdir();
    let folder = dir.path().join("host");
    let refusing = ProcessHost::new(&folder, Box::new(|_| Err("not yours".to_owned())));
    let pane = spawn(&refusing, dir.path(), &sleeper());
    let error = refusing.close_surface(&pane.surface).unwrap_err();
    assert!(
        matches!(&error, HostError::Failed { message, .. } if message == "not yours"),
        "{error}"
    );
    assert_eq!(state_of(&refusing, &pane.surface), "alive");
    ProcessHost::new(&folder, guarded())
        .close_workspace(&pane.workspace.unwrap())
        .unwrap();
}
