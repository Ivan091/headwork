//! Runs the board page's cap and lane logic in node against a stubbed page.

#![expect(clippy::unwrap_used, reason = "tests")]

use std::process::Command;

#[test]
fn the_board_script_caps_columns_and_picks_lanes_by_the_switch() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/kanban_script.js");
    let script = format!("{dir}/../../dash/kanban.js");
    let Ok(output) = Command::new("node").args([&harness, &script]).output() else {
        return;
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(got["shown"], 10, "ten cards show at first");
    assert_eq!(got["hidden"], 15, "the rest are counted as hidden");
    assert_eq!(
        got["waitingFirst"], true,
        "a card waiting on the user shows first"
    );
    assert_eq!(got["newestShown"], true, "newest first");
    assert_eq!(got["oldestHidden"], true, "older cards are the hidden ones");
    assert_eq!(
        (got["shown20"].clone(), got["hidden20"].clone()),
        (20.into(), 5.into()),
        "show more"
    );
    assert_eq!(got["hiddenAll"], 0, "show all");
    assert_eq!(got["filtered"], 1, "search narrows before the cap");
    assert_eq!(
        got["projectField"], "project_lane",
        "project lanes by default"
    );
    assert_eq!(
        got["projectLanes"],
        serde_json::json!(["project:demo"]),
        "no epic lane by default"
    );
    assert_eq!(got["epicField"], "lane", "epic lanes on request");
    assert_eq!(
        got["epicLanes"],
        serde_json::json!(["project:demo", "epic:100"]),
        "the epic lane returns with the switch"
    );
}
