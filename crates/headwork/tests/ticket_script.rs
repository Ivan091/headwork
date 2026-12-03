//! Runs the ticket panel in node against a small fake page: its tabs, merged activity, hidden empty sections and writes.

#![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::process::Command;

#[test]
fn the_ticket_panel_merges_asks_reviews_and_recaps_and_hides_what_is_empty() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/ticket_script.js");
    let script = format!("{dir}/../../dash/ticket.js");
    let markdown = format!("{dir}/../../dash/markdown.js");
    let output = Command::new("node")
        .args([&harness, &script, &markdown])
        .output()
        .expect("node is needed to test the ticket panel");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("ticket_script.expected.json")).unwrap();
    assert_eq!(got, expected, "the rendered panel");
}
