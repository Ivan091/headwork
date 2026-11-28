//! Runs the board page in node against a small fake page: the real `render`, cap buttons and epic switch.

#![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::process::Command;

use serde_json::json;

#[test]
fn the_board_script_caps_columns_and_picks_lanes_by_the_switch() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/kanban_script.js");
    let script = format!("{dir}/../../dash/kanban.js");
    let output = Command::new("node")
        .args([&harness, &script])
        .output()
        .expect("node is needed to test the board page");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected = json!({
        "cardsAtFirst": 10,
        "head": "Backlog 25 · 15 hidden",
        "moreOffered": true,
        "lanesProject": 1,
        "cardsAfterMore": 20,
        "headAfterMore": "Backlog 25 · 5 hidden",
        "cardsAfterRerender": 20,
        "cardsAfterAll": 25,
        "moreGone": true,
        "lessOffered": true,
        "cardsAfterLess": 10,
        "lanesEpic": 2,
        "cardsEpic": 10,
        "cardsOfLane": { "project": 4, "epic": 6 },
    });
    assert_eq!(got, expected, "the rendered board");
}
