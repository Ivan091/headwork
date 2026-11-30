//! The SessionStart probe of the headwork MCP server, against a missing command and the built binary.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use headwork::ops::mcp_probe::probe;

#[test]
fn a_missing_command_fails_fast_with_an_error() {
    let started = std::time::Instant::now();
    let error = probe(
        Command::new("S:/does/not/exist/headwork.exe"),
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
    let error = probe(command, Duration::from_millis(300)).unwrap_err();
    assert!(
        error.contains("no answer") || error.contains("exited"),
        "{error}"
    );
}

#[test]
fn the_built_binary_lists_its_tools() {
    let home = tempfile::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    std::fs::write(
        home.path().join("config.toml"),
        std::fs::read(fixture).unwrap(),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
    command
        .arg("mcp")
        .env("HEADWORK_HOME", home.path())
        .env("HEADWORK_CLAUDE_JSON", home.path().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.path().join(".claude"))
        .env("HEADWORK_SESSION", "probe-test")
        .env("HEADWORK_ROLE", "worker")
        .env_remove("HEADWORK_EXE");
    let tools = probe(command, Duration::from_secs(30)).unwrap();
    assert!(tools > 0, "{tools}");
}
