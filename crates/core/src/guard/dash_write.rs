//! The `worker-dash-write` rule: a worker or an explorer does not use the dashboard's loopback write API.
//!
//! `headwork dash` serves `POST /api/items` and `POST /api/items/<id>/<action>` on 127.0.0.1, behind a per-run token kept in
//! the `dash-token-<port>` file of the headwork home. Those writes are the user's, from the dashboard page; a worker
//! changes the backlog only through its backlog tools. The rule refuses a command that names a `dash-token-*` file
//! (any program: `cat`, `type`, `grep`, `Get-Content`, a copy) and a command that sends a write to a loopback
//! `/api/items` route (`curl`, `wget`, `Invoke-WebRequest`, a one-line script) or carries the token header.
//!
//! Gaps that remain: a host or path built at run time (`curl "$BASE/api/items"` with `BASE` set elsewhere), a script
//! file that holds the URL, and the Read tool or a PowerShell tool call, which the hook does not hand to the guard. Like
//! the other new rules it is shadow (it logs, never blocks) unless `worker-dash-write` is listed in `[hooks]
//! enforce_rules`.

use super::shell::SimpleCommand;
use super::{Decision, RuleId};

/// The refusal's text.
const HINT: &str = "the dashboard's write API and its token belong to the user's browser page, not to a session: change the \
                    backlog with your backlog tools (`backlog_add` for an explorer's picked items), or report what should \
                    change to the orchestrator; `headwork backlog list` stays open to you";

/// Ways to name this machine's loopback address in a URL.
const LOOPBACK_HOSTS: &[&str] = &["127.0.0.1", "localhost", "[::1]", "0.0.0.0", "127.1"];

/// The path prefix of the dashboard's write routes.
const WRITE_ROUTE: &str = "/api/items";

/// The header that carries the token.
const TOKEN_HEADER: &str = "x-headwork-token";

/// Words and word parts that make a request a write (curl, wget, `Invoke-WebRequest`, urllib, requests).
const WRITE_MARKERS: &[&str] = &[
    "post", "put", "patch", "delete", "--data", "--json", "--form", "--upload", "--body", "-method",
];

/// Short options that send a body (`curl -d`, `curl -F`, `curl -T`) when they are a whole word.
const BODY_OPTIONS: &[&str] = &["-d", "-f", "-t"];

/// Refuses a command that reads a dashboard token file or writes through the dashboard's loopback routes.
pub(super) fn check_dash_write(command: &SimpleCommand) -> Option<Decision> {
    let text = command.text().to_lowercase();
    (names_token_file(&text) || sends_write(command, &text))
        .then(|| Decision::deny(RuleId::WorkerDashWrite, HINT))
}

/// Whether the text names a token file: `dash-token-` followed by a port, a glob, a variable or nothing, so prose such as
/// `dash-token-<port>` in a commit message or a search for the name `dash-token` alone is not one.
fn names_token_file(text: &str) -> bool {
    text.match_indices("dash-token-").any(|(at, found)| {
        text.get(at + found.len()..)
            .and_then(|rest| rest.chars().next())
            .is_none_or(|next| {
                next.is_ascii_digit() || matches!(next, '*' | '?' | '[' | '$' | '"' | '\'' | ' ')
            })
    })
}

fn sends_write(command: &SimpleCommand, text: &str) -> bool {
    if text.contains(TOKEN_HEADER) {
        return true;
    }
    let loopback = LOOPBACK_HOSTS.iter().any(|host| text.contains(host));
    if !loopback || !text.contains(WRITE_ROUTE) {
        return false;
    }
    WRITE_MARKERS.iter().any(|marker| text.contains(marker))
        || command
            .args()
            .iter()
            .any(|word| BODY_OPTIONS.contains(&word.to_lowercase().as_str()))
}
