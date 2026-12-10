//! `headwork dispatch` and the places that show the pause, against a temporary home folder.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::process::{Command, Output};

fn headwork(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .output()
        .unwrap()
}

fn out(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn err(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn home() -> tempfile::TempDir {
    let home = common::tempdir();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    std::fs::write(
        home.path().join("config.toml"),
        std::fs::read_to_string(path).unwrap(),
    )
    .unwrap();
    home
}

#[test]
fn status_pause_and_json_describe_the_switch() {
    let home = home();
    let running = headwork(home.path(), &["dispatch"]);
    assert!(running.status.success(), "{}", err(&running));
    assert_eq!(out(&running), "dispatch running\n");
    let paused = headwork(
        home.path(),
        &["dispatch", "pause", "--note", "deploy freeze"],
    );
    assert!(paused.status.success(), "{}", err(&paused));
    assert!(
        out(&paused).contains("by user: deploy freeze"),
        "{}",
        out(&paused)
    );
    let status = headwork(home.path(), &["dispatch", "status", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&out(&status)).unwrap();
    assert_eq!(json["dispatch"]["state"], "paused");
    assert_eq!(json["dispatch"]["note"], "deploy freeze");
}

#[test]
fn board_status_digest_and_snapshot_show_the_pause() {
    let home = home();
    headwork(
        home.path(),
        &["dispatch", "pause", "--note", "deploy freeze"],
    );
    let board = out(&headwork(home.path(), &["board"]));
    assert!(board.contains("dispatch paused since"), "{board}");
    let json: serde_json::Value =
        serde_json::from_str(&out(&headwork(home.path(), &["board", "--json"]))).unwrap();
    assert_eq!(json["dispatch"]["state"], "paused", "{json}");
    let status = out(&headwork(home.path(), &["status"]));
    assert!(status.contains("dispatch paused since"), "{status}");
    let digest = out(&headwork(home.path(), &["digest"]));
    assert!(
        digest.contains("dispatch paused since") && digest.contains("queued"),
        "{digest}"
    );
    let snapshot = out(&headwork(home.path(), &["snapshot", "--stdout"]));
    assert!(
        snapshot.contains("- dispatch: dispatch paused since"),
        "{snapshot}"
    );
}

#[test]
fn a_start_by_hand_is_refused_during_a_pause_with_the_way_out() {
    let home = home();
    headwork(
        home.path(),
        &["dispatch", "pause", "--note", "deploy freeze"],
    );
    let brief = home.path().join("brief.md");
    std::fs::write(&brief, "# Task\n").unwrap();
    for args in [
        vec!["spawn", "me-sim", "fresh", brief.to_str().unwrap()],
        vec!["backlog", "start", "1"],
        vec!["backlog", "analyze", "1"],
        vec!["backlog", "unblock", "1"],
        vec!["backlog", "retry", "1"],
    ] {
        let refused = headwork(home.path(), &args);
        assert!(!refused.status.success(), "{args:?}");
        let text = err(&refused);
        assert!(
            text.contains("dispatch is paused (since")
                && text.contains("by user: deploy freeze")
                && text.contains("headwork dispatch resume")
                && text.contains("--despite-pause"),
            "{args:?}: {text}"
        );
    }
}

#[test]
fn resuming_a_running_dispatch_changes_nothing() {
    let home = home();
    let output = headwork(home.path(), &["dispatch", "resume"]);
    assert_eq!(
        out(&output),
        "dispatch is running; nothing to resume\n",
        "{}",
        err(&output)
    );
}

#[test]
fn a_resume_by_hand_accepts_the_override_while_dispatch_is_paused() {
    let home = home();
    headwork(home.path(), &["dispatch", "pause"]);
    let output = headwork(
        home.path(),
        &[
            "resume",
            "--despite-pause",
            "--home",
            home.path().to_str().unwrap(),
        ],
    );
    assert!(output.status.success(), "{}", err(&output));
    assert!(out(&headwork(home.path(), &["dispatch"])).contains("paused"));
}
