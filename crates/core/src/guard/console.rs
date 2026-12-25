//! The console's rules (`console-edit`, `console-git`, `console-build`, `console-delivery`, `console-admin`).
//!
//! The console is a session the user opens to steer headwork (`headwork console`). It owns no code: it edits only the
//! scratchpad and the headwork `config.toml`, runs no git write, pull request write, build or delivery script, and
//! changes headwork through its MCP tools, never the admin CLI, so every change it makes is typed and logged as actor
//! `console`. Reading stays open: `git log`, `gh pr view`, `headwork board`, `headwork log`.

use super::shell::SimpleCommand;
use super::{
    BUILD_TOOLS, DELIVERY_SKILLS, Decision, GuardPath, Scope, git_subcommand, headwork_args, heavy,
    is_git_write, is_wait_merge, user_only,
};
use crate::RuleId;

/// What the console uses instead of a headwork CLI command it may not run: the tool, or the user's own typing.
#[must_use]
pub fn admin_hint(sub: &str) -> &'static str {
    match sub {
        "spawn" => {
            "the console starts tasks only from tickets: `backlog_add` with a `brief` starts what the user planned (`start: \"idea\"` or \
             `\"analyze\"` when they ask for that), or `backlog_start` an existing item"
        }
        "queue" => "use the `queue` tool",
        "drop" => "use the `task_drop` tool",
        "close" => "use the `task_close` tool",
        "reap" => "use the `reap` tool (with `dry_run` first)",
        "clean" => "use the `clean` tool (with `dry_run` first)",
        "answer" => "use the `answer` tool, after the user's pick in your own `AskUserQuestion`",
        "backlog" | "todo" => "use the `backlog_*` tools",
        "review" => "`headwork review drop` and `headwork review end` are the user's own commands",
        "update" => {
            "when the user asks for an update, use the `update` tool; a rollback (`--to`) is the user's"
        }
        "release" => {
            "when the user asks for a release in their own words, use the `release` tool; `--dry-run` is open"
        }
        "console" => "use the `console_open` tool",
        "desk" => "use the `desk_open` tool",
        "migrate" => {
            "ask the desk, which runs `headwork migrate apply` and `mark` when the user asks for it there"
        }
        _ => "it is the user's: they type it in this pane as `! headwork ...`",
    }
}

/// Decides one simple command of the console's Bash line.
pub(super) fn check_command(scope: &Scope, command: &SimpleCommand) -> Decision {
    if let Some(decision) = user_only(scope, command) {
        return decision;
    }
    if let Some(decision) = check_admin(command) {
        return decision;
    }
    if is_wait_merge(command) {
        return Decision::deny(
            RuleId::ConsoleGit,
            "the console owns no code: `headwork wait --merge` merges, which belongs in a task",
        );
    }
    let name = command.program_name();
    if name == "git"
        && let Some((sub, args)) = git_subcommand(command)
        && is_git_write(&sub, &args)
    {
        return Decision::deny(
            RuleId::ConsoleGit,
            format!(
                "the console owns no code: `git {sub}` belongs in a task; add a backlog item and start it"
            ),
        );
    }
    if name == "gh" {
        let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
        if let ["pr", verb @ ("merge" | "create"), ..] = args.as_slice() {
            return Decision::deny(
                RuleId::ConsoleGit,
                format!("the console owns no code: `gh pr {verb}` belongs in a task"),
            );
        }
    }
    if BUILD_TOOLS.contains(&name.as_str())
        || heavy::check_heavy(command).is_some()
        || is_gate_run(command)
    {
        return Decision::deny(
            RuleId::ConsoleBuild,
            format!("the console owns no code: `{name}` builds and checks belong in a task"),
        );
    }
    if let Some(script) = scope.scripts.iter().find(|script| command.runs(script)) {
        return Decision::deny(
            RuleId::ConsoleDelivery,
            format!(
                "the console owns no code: `{script}` delivers or makes worktrees, which a task does"
            ),
        );
    }
    Decision::Allow
}

/// `headwork gate run ...`: a build under a gate is still a build.
fn is_gate_run(command: &SimpleCommand) -> bool {
    headwork_args(command).is_some_and(|args| {
        let mut words = args.iter().filter(|arg| !arg.starts_with('-'));
        words.next().is_some_and(|word| word == "gate")
            && words.next().is_some_and(|word| word == "run")
    })
}

/// A headwork CLI command that is not read only, which the console runs through its tools instead: only the commands of
/// [`read_only`] pass, so a subcommand added later is refused until it is listed there.
pub(super) fn check_admin(command: &SimpleCommand) -> Option<Decision> {
    check_admin_as(command, RuleId::ConsoleAdmin, "console")
}

/// [`check_admin`] for another session kind: the rule it refuses under and how the message names the session.
pub(super) fn check_admin_as(
    command: &SimpleCommand,
    rule: RuleId,
    session: &str,
) -> Option<Decision> {
    let args = headwork_args(command)?;
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help" | "-V" | "--version"))
    {
        return None;
    }
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    let sub = *words.first()?;
    if read_only(sub, &words[1..], args) {
        return None;
    }
    Some(Decision::deny(
        rule,
        format!(
            "`headwork {sub}` changes headwork outside the {session}'s tools: {}",
            admin_hint(sub).replace("the console", &format!("the {session}"))
        ),
    ))
}

/// Whether a headwork command only reads (or, `gate run`, is left to the build rule): `rest` are its words after the
/// subcommand, `args` every argument.
fn read_only(sub: &str, rest: &[&str], args: &[String]) -> bool {
    let flag = |name: &str| args.iter().any(|arg| arg == name);
    let next = rest.first().copied();
    match sub {
        "help" | "board" | "status" | "graph" | "log" | "digest" | "jobs" | "shadow-report"
        | "doctor" | "snapshot" | "release-notes" | "wait" => true,
        "backlog" | "todo" => backlog_read(args),
        "recap" => !flag("--write"),
        "review" => next == Some("show"),
        "config" => matches!(next, Some("check" | "show" | "reference")),
        "flow" => next == Some("check"),
        "comment" => next == Some("list"),
        "migrate" => matches!(next, Some("list" | "show" | "check")),
        "usage" => !flag("--backfill"),
        "limit" => matches!(next, None | Some("show")),
        "numbers" => !args
            .iter()
            .any(|arg| arg == "--record" || arg.starts_with("--record=")),
        "leftovers" => next != Some("clear"),
        "gate" => matches!(next, Some("status" | "run")),
        "rule" => next == Some("test"),
        "restore" => rest.is_empty(),
        "reap" | "clean" | "release" => flag("--dry-run"),
        _ => false,
    }
}

/// `headwork backlog` that only reads: a listing, `show`, `output list` and `refine` without `--apply`.
fn backlog_read(args: &[String]) -> bool {
    if super::backlog_cli::check_backlog_cli(args, &[]).is_none() {
        return true;
    }
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
        .collect();
    match words.get(1..).unwrap_or_default() {
        ["show", ..] | ["output", "list", ..] => true,
        ["refine", ..] => !args.iter().any(|arg| arg == "--apply"),
        _ => false,
    }
}

/// The console edits only inside its writable roots: the scratchpad and the headwork `config.toml`.
pub(super) fn check_write(scope: &Scope, tool: &str, path: &str, target: &GuardPath) -> Decision {
    if scope.writable.iter().any(|root| target.is_within(root)) {
        return Decision::Allow;
    }
    Decision::deny(
        RuleId::ConsoleEdit,
        format!(
            "the console owns no code: {tool} on {path} is outside the scratchpad and the headwork config.toml; \
             project work is a backlog item you start or analyze"
        ),
    )
}

/// The console uses no delivery skill.
pub(super) fn check_skill(base: &str) -> Decision {
    if DELIVERY_SKILLS.contains(&base) {
        return Decision::deny(
            RuleId::ConsoleGit,
            format!("the console owns no code: the `{base}` skill delivers, which a task does"),
        );
    }
    Decision::Allow
}
