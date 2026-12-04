//! The `worker-dash-write` rule: a worker or an explorer does not use the dashboard's loopback write API.
//!
//! `headwork dash` serves its writes (`POST /api/items`, `/api/items/analyze`, `/api/items/cancel` and
//! `/api/items/<id>/<action>`, `/api/items/<id>/outputs/<output id>/reread`, `/api/findings/<id>/reopen`) on 127.0.0.1, behind a
//! token kept across server runs in the `dash-token-<port>` file of the headwork home. Those writes are the user's, from
//! the dashboard page; a worker changes the backlog only through its backlog tools. The rule refuses three things:
//!
//! - a command line with a word that is a token file's path (its last segment is [`TOKEN_FILE_PREFIX`] and a port, a
//!   glob or a variable), whichever program reads it and however it does: an argument, a redirect, a substitution;
//! - a command that names a write route of a loopback URL, or sets the [`TOKEN_HEADER`] header (`-H 'X-Headwork-Token:
//!   ..'`, a headers dictionary). A write route takes no other method, so no method is read from the command and a
//!   `curl -f` or a `-o` file name cannot confuse the rule; the reads (`/api/graph`, `/api/items/4`,
//!   `/api/items/4/analysis`) are not write routes;
//! - a `headwork dash` that would hand over or change the user's token: `--tailnet` and `--open` (they
//!   print or open the saved token), `--rotate-token` (it turns the user's pages and phone links read only), the hidden
//!   `--keep-token` and `--takeover`, and a server on the default port [`DEFAULT_PORT`] (it would start with the user's
//!   saved token and print it). A server of the worker's own on another port (`headwork dash --port 8799`) stays open, for
//!   a preview: its token file is its own.
//!
//! Search and prose are left alone: `rg dash-token- crates` and a commit message that names the header do not match.
//!
//! The Read tool is refused a token file's path, and a PowerShell tool call is read as one line of text: the same two
//! checks, with `=` accepted after the header name (`@{'X-Headwork-Token'='..'}`).
//!
//! Gaps that remain: a host or path built at run time (`curl "$BASE/api/items"`), a script file that holds the URL, and a
//! user whose dashboard runs on a port other than [`DEFAULT_PORT`] (`[dash] port`), which `headwork dash --port <that>`
//! reaches.
//! The rule is shadow (it logs, never
//! blocks) unless `worker-dash-write` is listed in `[hooks] enforce_rules` or `[hooks] enforce` is on. The routes are
//! mirrored here from the server's own table (`WritePath::of` in the binary); a test there keeps the two equal.

use super::shell::SimpleCommand;
use super::{Decision, RuleId};

/// The header that carries the token.
pub const TOKEN_HEADER: &str = "X-Headwork-Token";

/// The start of the name of the file in the home folder that holds the token of the server on a port: `dash-token-<port>`.
pub const TOKEN_FILE_PREFIX: &str = "dash-token-";

/// The port `headwork dash` listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 8740;

/// The `headwork dash` flags that hand over or change the user's token, or take over the user's server.
const DASH_FLAGS: &[&str] = &[
    "--tailnet",
    "--open",
    "--rotate-token",
    "--keep-token",
    "--takeover",
];

/// The refusal's text for `headwork dash`.
const DASH_HINT: &str = "`headwork dash` with --tailnet, --open, --rotate-token, or on the default port, hands over or changes \
                         the user's dashboard token, which belongs to the user's browser and phone: run a preview server of \
                         your own with `headwork dash --port <another port>`, or ask the user";

/// The refusal's text.
const HINT: &str = "the dashboard's write API and its token belong to the user's browser page, not to a session: change the \
                    backlog with your backlog tools (`backlog_add` for an explorer's picked items), or report what should \
                    change to the orchestrator; `headwork backlog list` stays open to you";

/// Ways to name this machine's loopback address in a URL.
const LOOPBACK_HOSTS: &[&str] = &["127.0.0.1", "localhost", "[::1]", "0.0.0.0", "127.1"];

/// The folder of the write routes.
const ITEMS_ROUTE: &str = "/api/items";

/// The folder of the finding write route, `/api/findings/<id>/reopen`.
const FINDINGS_ROUTE: &str = "/api/findings";

/// The action of a finding route.
const FINDING_ACTION: &str = "reopen";

/// The routes under [`ITEMS_ROUTE`] that take no id.
const BULK_ACTIONS: &[&str] = &["analyze", "cancel"];

/// The folder and action of an output's write route, `/api/items/<id>/outputs/<output id>/reread`.
const OUTPUTS_FOLDER: &str = "outputs";

/// The action of an output route.
const OUTPUT_ACTION: &str = "reread";

/// The actions of a route with an id, `/api/items/<id>/<action>`.
const ITEM_ACTIONS: &[&str] = &["start", "later", "retry", "unblock", "reopen", "reanalyze"];

/// Characters after [`TOKEN_FILE_PREFIX`] that make a word a token file's path: a port digit, a glob, a variable.
const PORT_STARTS: &[char] = &['*', '?', '[', '$', '%', '{'];

/// Refuses a command line that names a token file's path.
pub(super) fn check_token_file(line: &str) -> Option<Decision> {
    line.split(|ch: char| ch.is_whitespace() || "\"'`<>=();|&,".contains(ch))
        .any(is_token_file_path)
        .then(|| Decision::deny(RuleId::WorkerDashWrite, HINT))
}

/// Refuses a command that names a write route of a loopback URL or sets the token header.
pub(super) fn check_dash_write(command: &SimpleCommand) -> Option<Decision> {
    let mut words =
        std::iter::once(command.program()).chain(command.args().iter().map(String::as_str));
    words
        .any(|word| {
            sets_token_header(word) || loopback_paths(word).iter().any(|path| is_write_route(path))
        })
        .then(|| Decision::deny(RuleId::WorkerDashWrite, HINT))
}

/// Refuses a `headwork dash` that prints, opens or rotates the user's token, or serves on [`DEFAULT_PORT`]; see the module
/// documentation.
pub(super) fn check_dash_cli(command: &SimpleCommand) -> Option<Decision> {
    let args = super::headwork_args(command)?;
    let mut words = args
        .iter()
        .map(String::as_str)
        .skip_while(|word| word.starts_with('-'));
    if words.next() != Some("dash") {
        return None;
    }
    let rest: Vec<&str> = words.collect();
    if rest.iter().any(|word| matches!(*word, "--help" | "-h")) {
        return None;
    }
    let flagged = rest.iter().any(|word| {
        DASH_FLAGS.iter().any(|flag| {
            *word == *flag
                || word
                    .strip_prefix(flag)
                    .is_some_and(|tail| tail.starts_with('='))
        })
    });
    let port = rest
        .iter()
        .zip(rest.iter().skip(1))
        .find_map(|(flag, value)| (*flag == "--port").then_some(*value))
        .or_else(|| rest.iter().find_map(|word| word.strip_prefix("--port=")));
    let default_port =
        port.is_none_or(|port| port.parse::<u16>().is_ok_and(|port| port == DEFAULT_PORT));
    (flagged || default_port).then(|| Decision::deny(RuleId::WorkerDashWrite, DASH_HINT))
}

/// Refuses a Read of a token file.
pub(super) fn check_read(path: &str) -> Option<Decision> {
    is_token_file_path(path).then(|| Decision::deny(RuleId::WorkerDashWrite, HINT))
}

/// Refuses a PowerShell command that names a token file, a write route of a loopback URL or the token header.
pub(super) fn check_powershell(line: &str) -> Option<Decision> {
    (check_token_file(line).is_some()
        || sets_header(line, &[':', '='])
        || loopback_paths(line).iter().any(|path| is_write_route(path)))
    .then(|| Decision::deny(RuleId::WorkerDashWrite, HINT))
}

/// Whether a word is a path whose last segment is a token file: [`TOKEN_FILE_PREFIX`] and then a port digit, a glob or a
/// variable.
fn is_token_file_path(word: &str) -> bool {
    let name = word.rsplit(['/', '\\']).next().unwrap_or_default();
    name.strip_prefix(TOKEN_FILE_PREFIX)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|next| next.is_ascii_digit() || PORT_STARTS.contains(&next))
}

/// Whether a word holds the token header as a header: its name, quotes and blanks, then a colon.
fn sets_token_header(word: &str) -> bool {
    sets_header(word, &[':'])
}

/// Whether a text holds the token header's name followed, past quotes and blanks, by one of `signs`.
fn sets_header(word: &str, signs: &[char]) -> bool {
    let word = word.to_lowercase();
    let name = TOKEN_HEADER.to_lowercase();
    word.match_indices(&name).any(|(at, found)| {
        word.get(at + found.len()..)
            .is_some_and(|rest| rest.trim_start_matches(['\'', '"', ' ']).starts_with(signs))
    })
}

/// The paths that follow a loopback host in a word, each up to a quote, a blank, a query or a fragment.
fn loopback_paths(word: &str) -> Vec<String> {
    let lower = word.to_lowercase();
    let mut paths = Vec::new();
    for host in LOOPBACK_HOSTS {
        for (at, found) in lower.match_indices(host) {
            let rest = lower.get(at + found.len()..).unwrap_or_default();
            let rest = rest.strip_prefix(':').map_or(rest, |port| {
                port.trim_start_matches(|ch: char| ch.is_ascii_digit())
            });
            paths.push(
                rest.chars()
                    .take_while(|ch| !ch.is_whitespace() && !"?#'\"`)(,;<>".contains(*ch))
                    .collect(),
            );
        }
    }
    paths
}

/// Whether a URL path is a route of the dashboard's write API.
fn is_write_route(path: &str) -> bool {
    is_item_route(path) || is_finding_route(path)
}

fn is_positive_id(id: &str) -> bool {
    id.parse::<i64>().is_ok_and(|id| id > 0)
        && id.len() <= 18
        && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_finding_route(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(FINDINGS_ROUTE) else {
        return false;
    };
    let mut parts = rest.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(""), Some(id), Some(action), None) if is_positive_id(id) && action == FINDING_ACTION
    )
}

fn is_item_route(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(ITEMS_ROUTE) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        [""] => true,
        ["", action] => BULK_ACTIONS.contains(action),
        ["", id, action] => is_positive_id(id) && ITEM_ACTIONS.contains(action),
        ["", id, OUTPUTS_FOLDER, output, OUTPUT_ACTION] => {
            is_positive_id(id) && is_positive_id(output)
        }
        _ => false,
    }
}

/// The write routes the server knows, as a path each, for a test that keeps this table equal to the server's.
#[must_use]
pub fn write_route_samples() -> Vec<String> {
    let mut paths = vec![ITEMS_ROUTE.to_owned()];
    paths.extend(
        BULK_ACTIONS
            .iter()
            .map(|action| format!("{ITEMS_ROUTE}/{action}")),
    );
    paths.extend(
        ITEM_ACTIONS
            .iter()
            .map(|action| format!("{ITEMS_ROUTE}/7/{action}")),
    );
    paths.push(format!("{FINDINGS_ROUTE}/7/{FINDING_ACTION}"));
    paths.push(format!(
        "{ITEMS_ROUTE}/7/{OUTPUTS_FOLDER}/9/{OUTPUT_ACTION}"
    ));
    paths
}

/// Whether a URL path is a route of the dashboard's write API.
#[must_use]
pub fn is_write_path(path: &str) -> bool {
    is_write_route(path)
}
