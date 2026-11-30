//! `Relay::serve` against a fake inner server: this test program is the inner server too, when the relay starts it as
//! `<program> mcp --serve`. It lists `a` until it has answered a `tools/call`, then `a` and `plan_add`.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::io::{BufRead, Cursor, Write};

use headwork::ops::relay::Relay;
use serde_json::{Value, json};

fn fake_inner() {
    let mut called = false;
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let result = match message["method"].as_str().unwrap() {
            "tools/list" => {
                let names: &[&str] = if called { &["a", "plan_add"] } else { &["a"] };
                let tools: Vec<Value> = names.iter().map(|name| json!({ "name": name })).collect();
                json!({ "tools": tools })
            }
            "tools/call" => {
                called = true;
                json!({ "content": [], "isError": false })
            }
            _ => json!({}),
        };
        writeln!(
            out,
            "{}",
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        )
        .unwrap();
        out.flush().unwrap();
    }
}

fn request(id: u64, method: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} }).to_string()
}

fn relay_orders_reply_then_notice_and_hides_the_probe() {
    let input = [
        request(1, "initialize"),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        request(2, "tools/list"),
        request(3, "tools/call"),
        request(4, "tools/call"),
        request(5, "ping"),
    ]
    .join("\n");
    let mut output = Vec::new();
    Relay::new(std::env::current_exe().unwrap())
        .serve(Cursor::new(input), &mut output)
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let shape: Vec<String> = lines
        .iter()
        .map(|line| {
            line.get("id").map_or_else(
                || line["method"].as_str().unwrap().to_owned(),
                |id| id.to_string(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        ["1", "2", "3", "notifications/tools/list_changed", "4", "5"],
        "each reply comes first, the one notice follows the call that changed the listing, and no probe reply reaches the client: {lines:?}"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("mcp") {
        fake_inner();
        return;
    }
    relay_orders_reply_then_notice_and_hides_the_probe();
}
