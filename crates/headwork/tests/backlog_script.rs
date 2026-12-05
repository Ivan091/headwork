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
}
