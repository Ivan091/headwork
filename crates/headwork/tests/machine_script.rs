//! Runs the Machine panel's script in node against a small fake page: Park and Resume, Night, the tick's asks with a confirm
//! on a Delete option, and the dry-run-then-apply flow of Clean and Reap.

#![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::process::Command;

#[test]
fn the_machine_script_confirms_destructive_answers_and_applies_sweeps_only_after_the_dry_run() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/machine_script.js");
    let script = format!("{dir}/../../dash/machine.js");
    let output = Command::new("node")
        .args([&harness, &script])
        .output()
        .expect("node is needed to test the Machine page");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("machine_script.expected.json")).unwrap();
    assert_eq!(got, expected, "the Machine panel");
}
