//! Runs the Backlog tab script in node against a small fake page: the real `render`, filters and selection buttons.

#![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::process::Command;

fn run(mode: &str) -> serde_json::Value {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/backlog_script.js");
    let script = format!("{dir}/../../dash/backlog.js");
    let output = Command::new("node")
        .args([&harness, &script, mode])
        .output()
        .expect("node is needed to test the Backlog tab");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn the_backlog_tab_lists_ideas_filters_them_and_writes_through_its_buttons() {
    let got = run("write");
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("backlog_script.expected.json")).unwrap();
    assert_eq!(got, expected, "the rendered tab");
}

#[test]
fn the_backlog_tab_without_the_token_offers_no_buttons() {
    let got = run("readonly");
    assert_eq!(got["rows"], 4, "rows");
    assert_eq!(got["analyzeButtons"], 0, "no Analyze");
    assert_eq!(got["startButtons"], 0, "no Start");
    assert_eq!(got["toDoButtons"], 0, "no To Do");
    assert_eq!(
        got["headingNotes"],
        serde_json::json!([0]),
        "the banner, not a note in the heading, says read only"
    );
}

#[test]
fn the_backlog_tab_edits_flags_go_and_reorders_through_its_controls() {
    let got = run("edit");
    assert_eq!(
        got["goBoxes"],
        serde_json::json!([false, false, true]),
        "go boxes"
    );
    assert_eq!(
        got["goOne"],
        serde_json::json!([{ "path": "/api/items/go", "body": { "ids": [2], "on": true } }])
    );
    assert_eq!(
        got["flagSelected"][0]["body"],
        serde_json::json!({ "ids": [1, 2], "on": true })
    );
    assert_eq!(
        got["clearSelected"][0]["body"],
        serde_json::json!({ "ids": [1, 2], "on": false })
    );
    assert_eq!(
        got["save"],
        serde_json::json!([{ "path": "/api/items/1/edit", "body": { "text": "new words", "not_before": null } }])
    );
    assert_eq!(
        got["undepend"][0],
        serde_json::json!({ "path": "/api/items/1/undepend", "body": { "on": 2 } })
    );
    assert_eq!(
        got["depend"][0],
        serde_json::json!({ "path": "/api/items/1/depend", "body": { "on": [3] } })
    );
    assert_eq!(
        got["blockWithoutNote"]["posted"], 0,
        "a block without a note posts nothing"
    );
    assert_eq!(
        got["block"][0],
        serde_json::json!({ "path": "/api/items/1/block", "body": { "reason": "event", "note": "after the release" } })
    );
    assert_eq!(
        got["order"],
        serde_json::json!([{ "path": "/api/items/order", "body": { "id": 3, "before": 1 } }])
    );
    assert_eq!(
        got["orderOntoItself"], 0,
        "dropping a row on itself posts nothing"
    );
}
