//! The `worker-backlog-cli` rule: a worker or an explorer changes no backlog item through the CLI.
//!
//! The CLI takes its backlog actor from the store's row of the session `HEADWORK_SESSION` names, so a worker's CLI acts
//! as that worker; this rule also refuses every `headwork backlog` subcommand but `list`, `show`, `output list`,
//! `output show`, `help` and `output add` on the worker's own item in a worker's session (fail closed: an unknown
//! subcommand is refused too). A command that only asks for help (`--help` or `-h` before any `--`) passes whatever its
//! subcommand. Reading stays allowed, and an explorer adds its picked items through its `backlog_add` tool. The CLI itself
//! refuses a writing command in a session that names a session the store does not know.
//!
//! A command that removes or changes `HEADWORK_SESSION` (`env -u HEADWORK_SESSION headwork backlog done 3`) would pass
//! the CLI as the user or as another session; the enforced `worker-admin` rule refuses that line
//! (`IDENTITY_VARIABLES`). `xargs headwork backlog ...` is not read as a headwork command, since the shell reader does not
//! unwrap `xargs`.
//!
//! A command that assigns `HEADWORK_HOME` only to literal sandbox homes, on a line whose every `HEADWORK_HOME` write is
//! one, runs over a made-up store the binary confines, so the rule does not fire on it (`check_worker_command`).

use super::shell::SimpleCommand;
use super::{Decision, RuleId};

/// The options `headwork backlog` (and `backlog list`) take a value after, as clap reads them: `--opt value` or
/// `--opt=value`.
const VALUE_OPTIONS: &[&str] = &["--project", "--owner", "--status", "--state", "--epic"];

/// The options of `headwork backlog` and its subcommands that take no value. Any other `--opt` without `=` takes the next
/// word, so a `--help` there is its value; an option missing here is read as taking one (fail closed).
const FLAGS: &[&str] = &[
    "--help",
    "--json",
    "--installed",
    "--now",
    "--keep",
    "--park",
    "--no-parent",
];

/// The options `backlog output add` takes a value after, as clap reads them.
const OUTPUT_ADD_VALUE_OPTIONS: &[&str] = &[
    "--kind",
    "--title",
    "--body",
    "--body-file",
    "--path",
    "--url",
    "--meta",
];

/// Refuses `headwork backlog` (also through its old name `todo`), passed as `args`, unless it reads, asks for help or
/// stores an output on one of the worker's items.
///
/// Fail closed: the option values of [`VALUE_OPTIONS`] are skipped as clap skips them, and the first other word must be
/// `list`, `show`, `help`, `output list`, `output show`, or there must be none (the bare `backlog` lists).
/// `output add <id>` is allowed only when
/// `<id>` is one of `items`, those the worker's `item_output_add` may name; with none it is refused. Any other subcommand
/// word is denied.
pub(super) fn check_backlog_cli(args: &[String], items: &[i64]) -> Option<Decision> {
    let mut words = args.iter().map(String::as_str);
    let mut name = words.next();
    while name.is_some_and(|word| word.starts_with('-')) {
        name = words.next();
    }
    if !matches!(name, Some("backlog" | "todo")) {
        return None;
    }
    if asks_help(words.clone()) {
        return None;
    }
    let sub = loop {
        match words.next() {
            None => return None,
            Some(word) if VALUE_OPTIONS.contains(&word) => {
                words.next();
            }
            Some(word) if word.starts_with('-') => {}
            Some(word) => break word,
        }
    };
    match sub {
        "list" | "show" | "help" => return None,
        "output" => {
            let rest: Vec<&str> = words.collect();
            match rest.iter().find(|word| !word.starts_with('-')) {
                Some(&("list" | "show")) => return None,
                Some(&"add")
                    if output_add_item(&rest)
                        .and_then(|id| id.parse().ok())
                        .is_some_and(|id| items.contains(&id)) =>
                {
                    return None;
                }
                Some(&"add") => return Some(deny_add(items)),
                _ => {}
            }
        }
        _ => {}
    }
    Some(Decision::deny(
        RuleId::WorkerBacklogCli,
        format!(
            "`headwork backlog {sub}` changes the backlog, which is refused here: {}; `list`, `show`, `output list`, \
             `--help` and `item_output_show` stay open to you",
            instead(sub)
        ),
    ))
}

/// Whether a word of `words` before any `--` is `--help` or `-h` and not the value of the option before it.
fn asks_help<'a>(words: impl Iterator<Item = &'a str>) -> bool {
    let mut takes_value = false;
    for word in words.take_while(|word| *word != "--") {
        if !takes_value && matches!(word, "--help" | "-h") {
            return true;
        }
        takes_value = word.starts_with("--") && !word.contains('=') && !FLAGS.contains(&word);
    }
    false
}

/// What to do in place of the refused subcommand `sub`.
fn instead(sub: &str) -> &'static str {
    match sub {
        "edit" => {
            "a planning session changes a child of its epic with `plan_edit`, else report what should change"
        }
        "depend" | "undepend" => {
            "a planning session orders its epic's children with `plan_depend` and `plan_undepend`, else report what \
             should change"
        }
        "block" | "unblock" => {
            "block your own item with `item_block` and take it back with `item_unblock`"
        }
        "output" => "store an output with `item_output_add`",
        "add" => {
            "report what should change; a lead or part proposes with `backlog_add`, a planning session adds with `plan_add`"
        }
        "cancel" => {
            "a planning session cancels a child of its epic with `plan_cancel`, else report what should change"
        }
        _ => "it is the user's, so report what should change",
    }
}

/// The item id `backlog output add` names: the first word after `add` that is not an option or an option's value.
fn output_add_item<'a>(rest: &[&'a str]) -> Option<&'a str> {
    let mut words = rest
        .iter()
        .copied()
        .skip_while(|word| *word != "add")
        .skip(1);
    while let Some(word) = words.next() {
        if OUTPUT_ADD_VALUE_OPTIONS.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            return Some(word);
        }
    }
    None
}

fn deny_add(items: &[i64]) -> Decision {
    let reason = if items.is_empty() {
        "your task is linked to no backlog item, so `headwork backlog output add` is refused, as `item_output_add` is"
            .to_owned()
    } else {
        let allowed: Vec<String> = items.iter().map(|item| format!("#{item}")).collect();
        format!(
            "`headwork backlog output add` stores outputs only on your items: {}; `item_output_add` stores them",
            allowed.join(", ")
        )
    };
    Decision::deny(RuleId::WorkerBacklogCli, reason)
}

/// The command's words after `headwork` when it is one.
pub(super) fn backlog_command(command: &SimpleCommand, items: &[i64]) -> Option<Decision> {
    super::headwork_args(command).and_then(|args| check_backlog_cli(args, items))
}
