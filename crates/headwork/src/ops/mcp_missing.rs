//! The headwork MCP tool hint and the report of missing tools (`docs/operations.md`, "The MCP tool hint").
//!
//! A session whose plugin cannot start `headwork mcp` runs without the headwork tools and idles. SessionStart names the
//! tools the server lists, built in-process; a session that finds none runs `headwork mcp-missing`.

use headwork_core::Actor;
use headwork_store::{HookSession, Store, StoreError};
use serde_json::{Value, json};

/// The event a session's report that its tools are missing logs, with `ok`, `tools` and `error`.
pub const EVENT: &str = "mcp-probe";

/// The error a session's own report records.
pub const REPORTED_MISSING: &str = "reported missing by the session";

/// Records a session's report on its task and session.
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

/// The hint line of the session's context.
///
/// It carries the tool count, the exact `ToolSearch` query that loads the session's tools,
/// so its first headwork call needs no exploratory search, and what to do when that finds no headwork tools.
#[must_use]
pub fn hint_line(tools: &[String], exe: &str) -> String {
    let query = tools
        .iter()
        .map(|name| format!("{TOOL_PREFIX}{name}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "headwork MCP server: {} tools. Load them with one `ToolSearch` query `select:{query}`; do not search first. \
         If the select finds no headwork tools, run `{exe} mcp-missing` in bash, then use `{exe} report --status \
         <progress|blocked|review|done> --summary \"...\" [--link URL] [--pr URL]` and `{exe} recap --write -` (the text on \
         standard input) for `report` and `recap`, for your own task only; `done` has no CLI form.",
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
