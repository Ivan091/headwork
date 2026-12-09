//! Runs the dashboard divider in node against a small fake page: one remembered width per side panel.

#![expect(clippy::expect_used, reason = "tests")]

use std::process::Command;

#[test]
fn the_divider_keeps_one_width_per_panel() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/divider_script.js");
    let script = format!("{dir}/../../dash/divider.js");
    let output = Command::new("node")
        .args([&harness, &script])
        .output()
        .expect("node is needed to test the divider");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
