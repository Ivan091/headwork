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
        "headings": ["Backlog", "Analyzing", "Review", "In progress", "Blocked"],
        "readOnlyButtons": ["Open the review"],
        "groupTitles": ["Working (1)", "Working (1)", "Planned (1)"],
        "readyChip": ["analysis ready"],
        "writableButtons": ["Open the review", "Unblock", "Retry", "Re-analyze"],
        "panelFacts": ["Verdict epic: 1 child", "Estimate S", "Summary Do it"],
        "panelChildren": ["1. #21 item 21 · code sonnet review 1"],
        "panelQuestions": ["1. Which?"],
        "panelButtons": ["Start", "Re-analyze", "Later", "Unblock", "Retry", "Re-analyze"],
        "calls": [
            ["/api/items/14/analysis"],
            ["/api/items/14/reanalyze", { "answers": [{ "n": 1, "answer": "the second" }] }],
            ["/api/items/15/retry", {}],
            ["/api/items/16/unblock", {}],
        ],
    });
    assert_eq!(got, expected, "the rendered board");
}
