//! Runs the dashboard token script in node against a fake page: the fragment, localStorage and the write helper.

#![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::process::Command;

use serde_json::json;

#[test]
fn the_token_script_takes_the_token_from_the_fragment_and_posts_with_it() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/token_script.js");
    let script = format!("{dir}/../../dash/token.js");
    let output = Command::new("node")
        .args([&harness, &script])
        .output()
        .expect("node is needed to test the token script");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let got: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected = json!({
        "stored": true,
        "clearedTo": ["/?x=1"],
        "canWrite": true,
        "boardStored": true,
        "boardKept": ["/?x=1#board"],
        "shortStored": 0,
        "shortCleared": ["/?x=1"],
        "shortCanWrite": false,
        "nonHexStored": 0,
        "nonHexCleared": 1,
        "noFragmentReplaced": 0,
        "noFragmentCanWrite": false,
        "otherReplaced": 0,
        "fetch": {
            "count": 1,
            "path": "/api/items",
            "method": "POST",
            "credentials": "omit",
            "contentType": "application/json",
            "token": true,
            "body": { "project": "demo", "text": "x" },
        },
        "result": { "status": 200, "body": { "ok": true } },
        "rejected": true,
        "rejectedFetches": 0,
        "throwingDefined": "function",
        "throwingCanWrite": false,
        "upperStored": true,
        "upperCanWrite": true,
        "fullDefined": "function",
        "fullStale": false,
        "fullCanWrite": false,
        "fullCleared": ["/?x=1"],
        "freshCanWrite": true,
        "freshFetches": 1,
        "freshToken": true,
        "rotatedStatus": 403,
        "rotatedCanWrite": false,
        "rotatedStored": false,
        "rotatedDispatched": ["headwork-token"],
        "migratedCanWrite": true,
        "migratedTabEmpty": 0,
        "helpHttp": "open the page with `headwork dash --open`",
        "helpHttps": "on the PC run `headwork dash --tailnet pc.tail.ts.net` and open the address it prints",
        "fullMessage": "read only: a write needs the page's token: open the page with `headwork dash --open`",
    });
    assert_eq!(got, expected, "the token script");
}
