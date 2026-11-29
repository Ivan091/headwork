//! Runs the History tab's script in node against a small fake page: paging, filters in the hash, Reopen and the epic opener.

#![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::process::Command;

use serde_json::json;

#[test]
fn the_history_script_pages_filters_and_reopens() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/history_script.js");
    let script = format!("{dir}/../../dash/history.js");
    let output = Command::new("node")
        .args([&harness, &script])
        .output()
        .expect("node is needed to test the History page");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected = json!({
        "firstUrl": "/api/history?epic=7&limit=50",
        "rowsFirst": 2,
        "doneEdge": "hs-row kind-done",
        "cancelledEdge": "hs-row kind-cancelled",
        "count": "3 finished items, 2 shown",
        "moreShown": true,
        "noteLinks": ["https://github.com/o/r/pull/3"],
        "secondUrl": "/api/history?epic=7&limit=50&after=2026-11-28%3A8",
        "rowsAfterMore": 3,
        "moreGone": true,
        "reopened": [["/api/items/9/reopen", {}]],
        "filterUrl": "/api/history?epic=7&outcome=cancelled&limit=50",
        "hash": "#history&epic=7&outcome=cancelled",
        "openedUrl": "/api/history?epic=3&limit=50",
        "openedHash": "#history&epic=3",
    });
    assert_eq!(got, expected, "the rendered History tab");
}
