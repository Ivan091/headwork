//! The `worker-dash-write` rule: a worker or an explorer does not use the dashboard's loopback write API.
//!
//! `headwork dash` serves its writes (`POST /api/items`, `/api/items/analyze`, `/api/items/cancel`, `/api/items/go`,
//! `/api/items/order`, `/api/groom`, `/api/items/<id>/<action>`, `/api/items/<id>/outputs/<output id>/reread`,
//! `/api/findings/<id>/reopen`, the task actions `/api/tasks/<id>/<action>`, `/api/asks/<id>/answer` and the machine
//! actions `/api/clean`, `/api/reap`, `/api/park`, `/api/resume`, `/api/console`, `/api/desk`, `/api/dispatch/pause`,
//! `/api/dispatch/resume`) on 127.0.0.1, behind a
//! token kept across server runs in the `dash-token-<port>` file of the headwork home. Those writes are the user's, from
//! the dashboard page; a worker changes the backlog only through its backlog tools. The rule refuses three things:
//!
//! - a command line with a word that is a token file's path (its last segment is [`TOKEN_FILE_PREFIX`] and a port, a
//!   glob or a variable), whichever program reads it and however it does: an argument, a redirect, a substitution;
//! - a command that names a write route of a loopback URL, or sets the [`TOKEN_HEADER`] header (`-H 'X-Headwork-Token:
//!   ..'`, a headers dictionary). A write route takes no other method, so no method is read from the command and a
//!   `curl -f` or a `-o` file name cannot confuse the rule; the reads (`/api/graph`, `/api/items/4`,
//!   `/api/items/4/analysis`) are not write routes;
//! - a `headwork dash` of any kind over the user's home folder, in Bash and in PowerShell alike:
//!   `--tailnet` and `--open` print or open the kept token, `--rotate-token` turns the user's pages and phone links read
//!   only, and a server on any port starts writable over the user's store and prints its token (on the user's own port, the
//!   user's kept token). Two forms stay open: `headwork dash --help` (or `-h`) alone, and a `headwork dash` that the line
//!   gives a throwaway home: a `HEADWORK_HOME` whose last segment is not `.headwork`, `.` or `..` and that does not name
//!   `HEADWORK_HOME` again, so a preview runs over a home whose token and store are the worker's own
//!   (`HEADWORK_HOME=$TMP/h headwork dash --port 8799`). The home must reach the dash command: set in front of it (also by
//!   `env` or a launcher, `HEADWORK_HOME=x bash -c 'headwork dash'`), or exported earlier in its own shell or one that
//!   encloses it (`export HEADWORK_HOME=x; headwork dash`, `HEADWORK_HOME=x; headwork dash`, since a session starts with
//!   the variable exported, `$env:HEADWORK_HOME = 'x'; headwork dash`). An assignment in front of another command
//!   (`HEADWORK_HOME=x true; headwork dash`), one after the dash, in a pipeline, a subshell, a brace group (a function
//!   body), a child shell or an `&&`/`||` element that may be skipped, or one undone by `unset`, `export -n`, `env -u`
//!   or `env -i` leaves the dash over the user's home; Bash forms count only on a Bash line, `$env:` writes only on a
//!   PowerShell one. The port plays no part,
//!   so a user's dashboard on any port is covered. `cargo run` counts as headwork whether or not its arguments follow a
//!   `--` (`cargo run -p headwork dash --open`).
//!
//! Search and prose are left alone: `rg dash-token- crates` and a commit message that names the header do not match.
//!
//! The Read tool is refused a token file's path, and a PowerShell tool call is read as one line of text: the first two
//! checks, with `=` accepted after the header name (`@{'X-Headwork-Token'='..'}`), and the third on each command the Bash
//! reader finds in that line, `$env:HEADWORK_HOME = '..'` counting as setting the home.
//!
//! Gaps that remain: a host or path built at run time (`curl "$BASE/api/items"`), a script file that holds the URL, a
//! `HEADWORK_HOME` value that leads to the user's home by another path (a symlink, a variable holding it), a home exported
//! by a form the rule does not read (`declare -x`, `source` of a file), and launchers the Bash reader does not unwrap
//! (`xargs`).
//! The rule's mode in `RuleId::mode` is `Log` (it logs, never blocks). The routes are
//! mirrored here from the server's own table (`WritePath::of` in the binary); a test there keeps the two equal.

use super::shell::{ALL_VARIABLES, SimpleCommand};
use super::{Decision, RuleId};

/// The header that carries the token.
pub const TOKEN_HEADER: &str = "X-Headwork-Token";

/// The start of the name of the file in the home folder that holds the token of the server on a port: `dash-token-<port>`.
pub const TOKEN_FILE_PREFIX: &str = "dash-token-";

/// The refusal's text for `headwork dash`.
const DASH_HINT: &str = "`headwork dash` over the user's home folder prints, opens, rotates or serves with the user's dashboard \
                         token, which belongs to the user's browser and phone: for a preview, give the server a throwaway \
                         home on the same command line (`HEADWORK_HOME=$TMP/dash-preview headwork dash --port 8799`), or ask \
                         the user";

/// The refusal's text.
const HINT: &str = "the dashboard's write API and its token belong to the user's browser page, not to a session: change the \
                    backlog with your backlog tools (`backlog_add` for an explorer's picked items), or report what should \
                    change in your report; `headwork backlog list` stays open to you";

/// Ways to name this machine's loopback address in a URL.
const LOOPBACK_HOSTS: &[&str] = &["127.0.0.1", "localhost", "[::1]", "0.0.0.0", "127.1"];

/// The folder of the write routes.
const ITEMS_ROUTE: &str = "/api/items";

/// The folder of the finding write route, `/api/findings/<id>/reopen`.
const FINDINGS_ROUTE: &str = "/api/findings";

/// The action of a finding route.
const FINDING_ACTION: &str = "reopen";

/// The routes under [`ITEMS_ROUTE`] that take no id.
const BULK_ACTIONS: &[&str] = &["analyze", "cancel", "go", "order", "read-all"];

/// The folder and action of an output's write route, `/api/items/<id>/outputs/<output id>/reread`.
const OUTPUTS_FOLDER: &str = "outputs";

/// The action of an output route.
const OUTPUT_ACTION: &str = "reread";

/// The actions of a route with an id, `/api/items/<id>/<action>`.
const ITEM_ACTIONS: &[&str] = &[
    "start",
    "start-now",
    "later",
    "retry",
    "unblock",
    "reopen",
    "reanalyze",
    "drop-cancelled-deps",
    "read",
    "unread",
    "start-deps",
    "edit",
    "depend",
    "undepend",
    "block",
];

/// The folder of the task write routes, `/api/tasks/<id>/<action>`.
const TASKS_ROUTE: &str = "/api/tasks";

/// The actions of a task route.
const TASK_ACTIONS: &[&str] = &["cancel", "close", "drop"];

/// The folder of the ask write route, `/api/asks/<id>/answer`.
const ASKS_ROUTE: &str = "/api/asks";

/// The action of an ask route.
const ASK_ACTION: &str = "answer";

/// The write routes outside the item, finding, task and ask folders, which take no id: the groom ticket and the machine
/// actions.
const MACHINE_ROUTES: &[&str] = &[
    "/api/groom",
    "/api/clean",
    "/api/reap",
    "/api/park",
    "/api/resume",
    "/api/console",
    "/api/desk",
    "/api/dispatch/pause",
    "/api/dispatch/resume",
];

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

/// Refuses a worker's `headwork dash` over the user's home folder: every form but `--help` or `-h` alone, unless the
/// home that reaches it ([`reaching_home`], from `earlier`, the commands read before it on the line) is a throwaway one
/// ([`is_own_home`]); see the module documentation.
pub(super) fn check_dash_cli(
    command: &SimpleCommand,
    earlier: &[SimpleCommand],
    shell: Shell,
) -> Option<Decision> {
    let args = super::headwork_args(command)?;
    let mut words = args
        .iter()
        .map(String::as_str)
        .skip_while(|word| word.starts_with('-'));
    if words.next() != Some("dash") {
        return None;
    }
    let rest: Vec<&str> = words.collect();
    let help_only = matches!(rest.as_slice(), ["--help" | "-h"]);
    let own_home = reaching_home(command, earlier, shell).is_some_and(|home| is_own_home(&home));
    (!help_only && !own_home).then(|| Decision::deny(RuleId::WorkerDashWrite, DASH_HINT))
}

/// The shell a line was written for: it decides which forms set `HEADWORK_HOME` ([`reaching_home`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shell {
    /// A Bash tool call: `NAME=value`, `export`, `unset`, `env`; names are case-sensitive.
    Bash,
    /// A PowerShell tool call: `$env:NAME = 'value'` and `Remove-Item Env:NAME`; names ignore case.
    PowerShell,
}

/// Refuses each `headwork dash` among `commands` (one line written for `shell`, read in order) that runs over the user's
/// home.
pub(super) fn check_dash_commands(commands: &[SimpleCommand], shell: Shell) -> Option<Decision> {
    commands.iter().enumerate().find_map(|(at, command)| {
        check_dash_cli(command, commands.get(..at).unwrap_or_default(), shell)
    })
}

/// The value of `HEADWORK_HOME` in `command`'s environment, as far as the line shows; `None` when the line leaves it
/// as the session started (the user's home), or unsets or unexports it.
///
/// In Bash the command's own assignments and its launchers' count first, the last one winning, unless `env -i` clears
/// the environment after them or `env -u` removes the variable among them; otherwise the earlier commands that
/// [`SimpleCommand::reaches`] it count, in order ([`exported_home`]). In PowerShell only the earlier `$env:` writes count.
fn reaching_home(
    command: &SimpleCommand,
    earlier: &[SimpleCommand],
    shell: Shell,
) -> Option<String> {
    let exported = exported_home(command, earlier, shell);
    if shell == Shell::PowerShell {
        return exported;
    }
    let written: Vec<&str> = command
        .inherited_assignments()
        .chain(command.own_assignments())
        .filter(|(name, _)| is_home_name(name, shell))
        .map(|(_, value)| value)
        .collect();
    let changed = command.changed_env();
    let touched = changed
        .iter()
        .filter(|name| is_home_name(name, shell))
        .count();
    let cleared = changed.iter().any(|name| name == ALL_VARIABLES);
    let cleared_after = changed
        .iter()
        .rev()
        .take_while(|name| !is_home_name(name, shell))
        .any(|name| name == ALL_VARIABLES);
    if cleared_after || touched > written.len() {
        return None;
    }
    match written.last() {
        Some(value) => Some((*value).to_owned()),
        None if cleared => None,
        None => exported,
    }
}

/// The value of `HEADWORK_HOME` the earlier commands that [`SimpleCommand::reaches`] `command` leave exported.
///
/// Bash: a session starts with `HEADWORK_HOME` exported, so an assignment alone (`HEADWORK_HOME=x;`) changes it as
/// `export HEADWORK_HOME=x` does; `unset HEADWORK_HOME` removes it and `export -n HEADWORK_HOME` unexports it, until an
/// `export` brings it back. An assignment in front of another program changes only that program's environment.
/// PowerShell: `$env:HEADWORK_HOME = 'x'` sets it (`$null` or an empty value removes it), `Remove-Item Env:HEADWORK_HOME`
/// removes it.
fn exported_home(
    command: &SimpleCommand,
    earlier: &[SimpleCommand],
    shell: Shell,
) -> Option<String> {
    let mut value: Option<String> = None;
    let mut exported = true;
    for before in earlier.iter().filter(|before| before.reaches(command)) {
        if shell == Shell::PowerShell {
            if let Some(assigned) = powershell_home(before) {
                value = Some(assigned)
                    .filter(|assigned| !matches!(assigned.to_lowercase().as_str(), "" | "$null"));
            } else if removes_powershell_home(before) {
                value = None;
            }
            continue;
        }
        if before.program().is_empty() {
            if let Some((_, assigned)) = before
                .own_assignments()
                .filter(|(name, _)| is_home_name(name, shell))
                .last()
            {
                value = Some(assigned.to_owned());
            }
            continue;
        }
        let args = before.args();
        match before.program_name().as_str() {
            "export" if args.iter().any(|word| word == "-n") => {
                if args.iter().any(|word| is_home_name(word, shell)) {
                    exported = false;
                }
            }
            "export" => {
                for word in args {
                    match word.split_once('=') {
                        Some((name, assigned)) if is_home_name(name, shell) => {
                            value = Some(assigned.to_owned());
                            exported = true;
                        }
                        None if is_home_name(word, shell) => exported = true,
                        _ => {}
                    }
                }
            }
            "unset" if args.iter().any(|word| is_home_name(word, shell)) => {
                value = None;
                exported = false;
            }
            _ => {}
        }
    }
    value.filter(|_| exported)
}

/// Whether a PowerShell command removes `HEADWORK_HOME`: `Remove-Item` (`ri`, `rm`, `del`, `erase`) of `Env:HEADWORK_HOME`.
fn removes_powershell_home(command: &SimpleCommand) -> bool {
    matches!(
        command.program_name().as_str(),
        "remove-item" | "ri" | "rm" | "del" | "erase"
    ) && command.args().iter().any(|word| {
        word.eq_ignore_ascii_case("env:headwork_home")
            || word.eq_ignore_ascii_case("env:/headwork_home")
    })
}

/// The value a PowerShell `$env:HEADWORK_HOME = 'x'` (also `$env:HEADWORK_HOME='x'`, `${env:HEADWORK_HOME}`) sets, as
/// the Bash reader splits it: the program, then `=` and the value, or `=` and the value in one word.
fn powershell_home(command: &SimpleCommand) -> Option<String> {
    let program = command.program();
    let rest = ["$env:headwork_home", "${env:headwork_home}"]
        .iter()
        .find_map(|name| {
            program
                .get(..name.len())
                .filter(|head| head.eq_ignore_ascii_case(name))
                .and_then(|_| program.get(name.len()..))
        })?;
    let args = command.args();
    let value = match rest.strip_prefix('=') {
        Some("") => args.first()?.as_str(),
        Some(value) => value,
        None if rest.is_empty() => match args.first()?.strip_prefix('=')? {
            "" => args.get(1)?.as_str(),
            value => value,
        },
        None => return None,
    };
    Some(value.to_owned())
}

/// Whether a variable name is `HEADWORK_HOME` in `shell`: Bash names are case-sensitive, PowerShell's ignore case.
fn is_home_name(name: &str, shell: Shell) -> bool {
    match shell {
        Shell::Bash => name == super::HOME_VARIABLE,
        Shell::PowerShell => name.eq_ignore_ascii_case(super::HOME_VARIABLE),
    }
}

/// Whether a `HEADWORK_HOME` value names a throwaway home: its last path segment is not `.headwork`, `.` or `..` and it
/// does not name `HEADWORK_HOME` itself.
fn is_own_home(value: &str) -> bool {
    let lower = value.to_lowercase();
    let last = lower
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    !matches!(last, "" | "." | ".." | ".headwork") && !lower.contains("headwork_home")
}

/// Refuses a Read of a token file.
pub(super) fn check_read(path: &str) -> Option<Decision> {
    is_token_file_path(path).then(|| Decision::deny(RuleId::WorkerDashWrite, HINT))
}

/// Refuses a PowerShell command that names a token file, a write route of a loopback URL or the token header, or runs a
/// `headwork dash` over the user's home ([`check_dash_cli`] on each command the Bash reader finds in the line).
pub(super) fn check_powershell(line: &str) -> Option<Decision> {
    if check_token_file(line).is_some()
        || sets_header(line, &[':', '='])
        || loopback_paths(line).iter().any(|path| is_write_route(path))
    {
        return Some(Decision::deny(RuleId::WorkerDashWrite, HINT));
    }
    check_dash_commands(&super::shell::commands(line), Shell::PowerShell)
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
    is_item_route(path)
        || is_finding_route(path)
        || MACHINE_ROUTES.contains(&path)
        || is_id_route(path, TASKS_ROUTE, TASK_ACTIONS)
        || is_id_route(path, ASKS_ROUTE, &[ASK_ACTION])
}

/// Whether `path` is `<folder>/<positive id>/<action>` with one of `actions`.
fn is_id_route(path: &str, folder: &str, actions: &[&str]) -> bool {
    let Some(rest) = path.strip_prefix(folder) else {
        return false;
    };
    let mut parts = rest.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(""), Some(id), Some(action), None) if is_positive_id(id) && actions.contains(&action)
    )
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
    paths.extend(
        TASK_ACTIONS
            .iter()
            .map(|action| format!("{TASKS_ROUTE}/7/{action}")),
    );
    paths.push(format!("{ASKS_ROUTE}/7/{ASK_ACTION}"));
    paths.extend(MACHINE_ROUTES.iter().map(|route| (*route).to_owned()));
    paths
}

/// Whether a URL path is a route of the dashboard's write API.
#[must_use]
pub fn is_write_path(path: &str) -> bool {
    is_write_route(path)
}
