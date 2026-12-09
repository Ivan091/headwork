//! The SessionStart probe of the headwork MCP server (`docs/operations.md`, "The MCP probe").
//!
//! A session whose plugin cannot start `headwork mcp` runs without the headwork tools and idles. The probe starts the same
//! command the plugin's `.mcp.json` runs, asks it for its tools over stdio and reports whether any came back.

use headwork_adapters::spawn::Logged;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use headwork_core::Actor;
use headwork_store::{HookSession, Store, StoreError};
use serde_json::{Value, json};

/// The whole probe's time, its retry and the ending of its children included: well inside the 15 s the plugin gives the
/// SessionStart hook, which also delivers the rules.
pub const BUDGET: Duration = Duration::from_secs(8);

/// The event a probe, or a session's own report that its tools are missing, logs, with `ok`, `tools` and `error`.
pub const EVENT: &str = "mcp-probe";

/// The error a session's own report records.
pub const REPORTED_MISSING: &str = "reported missing by the session";

/// The command the plugin's `.mcp.json` runs: `$HEADWORK_EXE` when set, else `headwork`, with `mcp`.
#[must_use]
pub fn plugin_command(program: Option<&str>) -> Command {
    let from_env = std::env::var(headwork_adapters::runtime::ENV_EXE)
        .ok()
        .filter(|exe| !exe.is_empty());
    let program = program
        .map(str::to_owned)
        .or(from_env)
        .unwrap_or_else(|| "headwork".to_owned());
    let mut command = Command::new(program);
    command.arg("mcp");
    command
}

/// How long a finished probe gives the server to exit on its own, once its input is closed, before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(1);

/// Runs the probe within `budget`, retrying only a fast failure.
///
/// The first try gets the budget less `reserve` (the time a try needs to end its child); a second try runs only when the
/// first failed within half the budget, with what is left. A try that timed out is not repeated, so the whole probe stays
/// inside `budget`. Returns the first success, else the last error.
///
/// # Errors
///
/// Returns the error of the last try.
pub fn probe_with<T>(
    budget: Duration,
    reserve: Duration,
    mut once: impl FnMut(Duration) -> Result<T, String>,
) -> Result<T, String> {
    let start = Instant::now();
    let first = once(budget.saturating_sub(reserve));
    if first.is_ok() || start.elapsed() * 2 >= budget {
        return first;
    }
    let left = budget
        .saturating_sub(start.elapsed())
        .saturating_sub(reserve);
    if left.is_zero() {
        return first;
    }
    once(left)
}

/// Starts the command, performs the MCP handshake and lists the tools, within `budget` all told and with one retry after
/// a fast failure; the child is ended afterwards.
///
/// # Errors
///
/// Returns a short reason: the command did not start, it did not answer in time, it listed no tools or it answered badly.
pub fn probe(command: &mut Command, budget: Duration) -> Result<Vec<String>, String> {
    probe_with(budget, EXIT_GRACE, |timeout| probe_once(command, timeout))
}

fn probe_once(command: &mut Command, timeout: Duration) -> Result<Vec<String>, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn_logged()
        .map_err(|error| format!("could not start the server: {error}"))?;
    let outcome = converse(&mut child, timeout);
    end(&mut child);
    outcome
}

/// Closes the child's input so the relay closes its inner server's, waits a moment for it to exit, then kills it.
fn end(child: &mut std::process::Child) {
    drop(child.stdin.take());
    let deadline = Instant::now() + EXIT_GRACE;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(child.kill());
    drop(child.wait());
}

fn converse(child: &mut std::process::Child, timeout: Duration) -> Result<Vec<String>, String> {
    let stdin = child.stdin.as_mut().ok_or("no stdin to the server")?;
    let stdout = child.stdout.take().ok_or("no stdout from the server")?;
    let requests = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": super::mcp::PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "headwork-probe", "version": "0" }
            }
        }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    ];
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else {
                break;
            };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message.get("id").and_then(Value::as_i64) == Some(2) {
                drop(sender.send(message));
                break;
            }
        }
    });
    for request in &requests {
        writeln!(stdin, "{request}")
            .map_err(|error| format!("could not write to the server: {error}"))?;
    }
    stdin
        .flush()
        .map_err(|error| format!("could not write to the server: {error}"))?;
    let reply = receiver
        .recv_timeout(timeout)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => format!("no answer within {} s", timeout.as_secs()),
            mpsc::RecvTimeoutError::Disconnected => {
                "the server exited without listing its tools".to_owned()
            }
        })?;
    if let Some(error) = reply.get("error") {
        return Err(format!("tools/list failed: {error}"));
    }
    let tools = reply
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .ok_or("tools/list answered without a tool list")?;
    if tools.is_empty() {
        return Err("the server lists no tools".to_owned());
    }
    Ok(tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect())
}

/// Records one probe, or a session's report, on its task and session.
///
/// # Errors
///
/// Fails when the event cannot be written.
pub fn record(
    store: &Store,
    actor: Actor,
    session: &HookSession,
    outcome: &Result<usize, String>,
) -> Result<(), StoreError> {
    let data = match outcome {
        Ok(tools) => json!({ "ok": true, "tools": tools, "error": Value::Null }),
        Err(error) => json!({ "ok": false, "tools": 0, "error": error }),
    };
    store.append_event(actor, session.task_id, Some(&session.id), EVENT, &data)
}

/// The prefix Claude Code gives the tools of the plugin's server.
const TOOL_PREFIX: &str = "mcp__plugin_headwork_headwork__";

/// The line the session's context carries for a reachable server: the tool count and the exact `ToolSearch` query that
/// loads the session's tools, so its first headwork call needs no exploratory search.
#[must_use]
pub fn reachable_line(tools: &[String]) -> String {
    let query = tools
        .iter()
        .map(|name| format!("{TOOL_PREFIX}{name}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "headwork MCP server: reachable ({} tools). Load them with one `ToolSearch` query `select:{query}`; do not search first.",
        tools.len()
    )
}

/// What a session does when its headwork tools are missing at any time: tell headwork through the CLI, then its lead (when
/// it has one) in one line, else say it in its reply.
#[must_use]
pub fn missing_instruction(exe: &str, lead: Option<&str>) -> String {
    let whom = lead.map_or_else(
        || "say the same one line in your reply".to_owned(),
        |lead| format!("send `{lead}` the same one line"),
    );
    format!("run `{exe} mcp-missing` in bash to tell headwork, {whom}")
}

/// The section a session whose server is not reachable gets: what is wrong, whom to tell, and the CLI fallback.
#[must_use]
pub fn unreachable_section(task: &str, lead: Option<&str>, error: &str, exe: &str) -> String {
    let whom = lead.map_or_else(
        || "say".to_owned(),
        |lead| format!("`SendMessage` to your lead `{lead}`"),
    );
    format!(
        "headwork MCP server: NOT reachable ({error}). The headwork tools (`report`, `done`, `review_next` and the rest) \
         will be missing from this session. Do this at once: {whom} the one line \"{task}: the headwork \
         MCP server is unreachable at start ({error})\", then stop: end your turn without working. If the tools are \
         missing later, {}. Until they are back, `{exe} report --status <progress|blocked|review|done> --summary \"...\" \
         [--link URL] [--pr URL]`, `{exe} recap --write -` (the text on standard input) do what `report` and `recap` \
         do, for your own task only; `done` has no CLI form.",
        missing_instruction(exe, lead)
    )
}
