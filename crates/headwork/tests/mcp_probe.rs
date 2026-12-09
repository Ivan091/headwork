//! The SessionStart probe of the headwork MCP server, against a missing command and the built binary.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use headwork::ops::mcp_probe::{probe, probe_with, reachable_line};
use headwork_core::{Actor, Role};
use headwork_store::{NewSession, Store};

/// Records a session of `role` in the store at `home`, as the launcher does before `claude` starts: the MCP server takes
/// the role from this row, never from `HEADWORK_ROLE`.
fn record_session(home: &Path, id: &str, role: Role) {
    let mut store = Store::open(&home.join("state.db")).unwrap();
    store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: None,
                role,
                rc_name: id.to_owned(),
                host: "fake".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
}

#[test]
fn a_missing_command_fails_fast_with_an_error() {
    let started = std::time::Instant::now();
    let error = probe(
        &mut Command::new("S:/does/not/exist/headwork.exe"),
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert!(error.contains("could not start"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5), "fast");
}

#[test]
fn a_command_that_exits_without_answering_fails() {
    let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
    command.arg("hook").arg("stop");
    let error = probe(&mut command, Duration::from_millis(300)).unwrap_err();
    assert!(
        error.contains("no answer")
            || error.contains("exited")
            || error.contains("could not write"),
        "{error}"
    );
}

#[test]
fn the_built_binary_lists_its_tools() {
    let home = common::tempdir();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    std::fs::write(
        home.path().join("config.toml"),
        std::fs::read(fixture).unwrap(),
    )
    .unwrap();
    record_session(home.path(), "probe-test", Role::Worker);
    let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
    command
        .arg("mcp")
        .env("HEADWORK_HOME", home.path())
        .env("HEADWORK_CLAUDE_JSON", home.path().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.path().join(".claude"))
        .env("HEADWORK_SESSION", "probe-test")
        .env("HEADWORK_ROLE", "worker")
        .env_remove("HEADWORK_EXE");
    let tools = probe(&mut command, Duration::from_secs(30)).unwrap();
    assert!(!tools.is_empty(), "{tools:?}");
    assert!(tools.iter().any(|name| name == "report"), "{tools:?}");
}

#[test]
fn the_reachable_line_carries_the_exact_select_query() {
    let tools = vec!["report".to_owned(), "done".to_owned()];
    let line = reachable_line(&tools);
    assert!(line.contains("(2 tools)"), "{line}");
    assert!(
        line.contains(
            "`select:mcp__plugin_headwork_headwork__report,mcp__plugin_headwork_headwork__done`"
        ),
        "{line}"
    );
}

#[test]
fn a_fast_failure_is_retried_once_within_the_budget() {
    let budget = Duration::from_secs(10);
    let none = Duration::ZERO;
    let mut calls = 0;
    let found = probe_with(budget, none, |_| {
        calls += 1;
        if calls == 1 {
            Err("refused".to_owned())
        } else {
            Ok(3)
        }
    });
    assert_eq!(found, Ok(3), "second try wins");
    assert_eq!(calls, 2, "two tries");
    let mut calls = 0;
    let found: Result<usize, String> = probe_with(budget, none, |_| {
        calls += 1;
        Err(format!("failure {calls}"))
    });
    assert_eq!(found, Err("failure 2".to_owned()), "last error");
    assert_eq!(calls, 2, "only two tries");
    let mut calls = 0;
    assert_eq!(
        probe_with(budget, none, |_| {
            calls += 1;
            Ok(1)
        }),
        Ok(1),
        "the first success"
    );
    assert_eq!(calls, 1, "no retry after success");
}

#[test]
fn a_slow_failure_is_not_retried_and_the_first_try_leaves_the_reserve() {
    let budget = Duration::from_millis(200);
    let reserve = Duration::from_millis(50);
    let mut timeouts = Vec::new();
    let found: Result<usize, String> = probe_with(budget, reserve, |timeout| {
        timeouts.push(timeout);
        std::thread::sleep(Duration::from_millis(120));
        Err("no answer".to_owned())
    });
    assert_eq!(found, Err("no answer".to_owned()), "the first error");
    assert_eq!(
        timeouts,
        [Duration::from_millis(150)],
        "one try, budget less reserve"
    );
}
