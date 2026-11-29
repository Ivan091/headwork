//! Runs the board page in node against a small fake page: the real `render`, cap buttons and epic switch.

#![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::process::Command;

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
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("kanban_script.expected.json")).unwrap();
    assert_eq!(got, expected, "the rendered board");
}
