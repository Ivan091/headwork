//! The command line beside the MCP tools: every command and option of the real clap tree has a tool input, or an entry
//! with its reason in [`EXCEPTIONS`] or [`KNOWN_GAPS`] (`docs/decisions/2027-01-01-cli-and-mcp-parity.md`).
//!
//! A command is matched to the desk's tool named after its words (`backlog depend` to `backlog_depend`) unless [`TOOLS`]
//! names another; an option to the input named like its long flag, else [`RENAMED`] names it. An entry that matches
//! nothing, or that a tool input now covers, fails the test.
//!
//! `HEADWORK_PARITY_TABLE=<file> cargo test -p headwork --bin headwork cli_parity` writes the whole table there.

#![expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;

use clap::{Arg, ArgAction, Command, CommandFactory};
use headwork::ops::mcp::tool_lists;
use serde_json::Value;

use super::Cli;

/// Whose tool does a command's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    /// The desk's, which the console shares.
    Desk,
    /// A worker's: the command acts on the caller's own task or job.
    Worker,
}

/// The tool of a command whose words do not name it.
const TOOLS: &[(&str, Tier, &str)] = &[
    ("jobs", Tier::Desk, "job_status"),
    ("job start", Tier::Worker, "job_start"),
    ("job forget", Tier::Worker, "job_forget"),
    ("backlog", Tier::Desk, "backlog_list"),
    ("backlog show", Tier::Desk, "item_show"),
    ("backlog output add", Tier::Desk, "item_output_add"),
    ("backlog output list", Tier::Desk, "item_output_list"),
    ("read", Tier::Desk, "backlog_read"),
    ("unread", Tier::Desk, "backlog_read"),
    ("close", Tier::Desk, "task_close"),
    ("recap", Tier::Desk, "recap_show"),
    ("report", Tier::Worker, "report"),
    ("console", Tier::Desk, "console_open"),
    ("desk", Tier::Desk, "desk_open"),
];

/// An option whose tool or input is not the one its name gives: command, long flag or positional, tool, input.
const RENAMED: &[(&str, &str, Tier, &str, &str)] = &[
    ("log", "name", Tier::Desk, "log", "task"),
    ("close", "name", Tier::Desk, "task_close", "task"),
    ("recap", "name", Tier::Desk, "recap_show", "task"),
    ("recap", "write", Tier::Worker, "recap", "text"),
    ("report", "link", Tier::Worker, "report", "links"),
    ("release", "no-update", Tier::Desk, "release", "update"),
    (
        "backlog output add",
        "body-file",
        Tier::Desk,
        "item_output_add",
        "path",
    ),
    ("backlog add", "note", Tier::Desk, "backlog_add", "notes"),
    ("backlog cancel", "id", Tier::Desk, "backlog_cancel", "ids"),
    (
        "backlog edit",
        "no-parent",
        Tier::Desk,
        "backlog_edit",
        "parent",
    ),
    ("console", "restart", Tier::Desk, "console_restart", "name"),
    ("console", "close", Tier::Desk, "console_close", "name"),
    ("console", "fresh", Tier::Desk, "console_restart", "fresh"),
    ("desk", "restart", Tier::Desk, "desk_restart", "name"),
    ("desk", "close", Tier::Desk, "desk_close", "name"),
    ("desk", "fresh", Tier::Desk, "desk_restart", "fresh"),
];

/// What stays out of the tools on purpose: command, option (`None`: the whole command), reason. The command `*` is the
/// option of any command.
const EXCEPTIONS: &[(&str, Option<&str>, &str)] = &[
    ("*", Some("json"), "a tool answers in its own form"),
    ("*", Some("home"), "a session's home is its environment's"),
    (
        "*",
        Some("despite-pause"),
        "the user's own override of their dispatch pause",
    ),
    ("park", None, "the user's own step"),
    ("resume", None, "the user's own step"),
    ("restart", None, "the user's own step"),
    ("dispatch pause", None, "the user's own step"),
    ("dispatch resume", None, "the user's own step"),
    (
        "tick",
        None,
        "the scheduler's run; installing and removing it is the user's own step",
    ),
    ("spawn", None, "the desk does not spawn"),
    (
        "backlog start-deps",
        None,
        "starts several tasks at once: the desk does not spawn",
    ),
    ("backlog edit", Some("go"), "go is only the user's word"),
    ("comment dismiss", None, "the user's alone"),
    ("review drop", None, "the user's own judgement on a finding"),
    ("review end", None, "the user's own judgement on a review"),
    ("finish", None, "internal: a closing launcher"),
    ("self-exit", None, "internal: the closer of a self-close"),
    ("hook", None, "internal: Claude Code's hooks"),
    ("mcp", None, "internal: the MCP server itself"),
    (
        "mcp-missing",
        None,
        "internal: what a session with no tools runs",
    ),
    ("exited", None, "internal: a launcher"),
    ("launch", None, "internal: the program of a pane"),
    ("start", None, "internal: a hidden alias of `control --new`"),
    ("job hold", None, "internal: holds a job's processes"),
    (
        "install",
        None,
        "installs a build from the checkout: a shell step",
    ),
    (
        "update",
        Some("dry-run"),
        "`update` keeps its present conditions",
    ),
    (
        "update",
        Some("wait"),
        "a tool call cannot wait for minutes",
    ),
    ("update", Some("to"), "a rollback is the user's alone"),
    (
        "update",
        Some("restore-store"),
        "a rollback is the user's alone",
    ),
    (
        "update",
        Some("dir"),
        "where the build is installed is the machine's",
    ),
    (
        "update",
        Some("after"),
        "internal: the newly installed build",
    ),
    (
        "release",
        Some("dry-run"),
        "`release` keeps its present conditions",
    ),
    (
        "release",
        Some("by"),
        "internal: who the `release` tool ran for",
    ),
    (
        "release",
        Some("task"),
        "internal: who the `release` tool ran for",
    ),
    ("release-notes", None, "Markdown for the release workflow"),
    ("restore", None, "replaces the store: the user's own step"),
    (
        "wait",
        None,
        "blocks for hours: a background shell wakes the session",
    ),
    ("gate run", None, "wraps a shell command"),
    ("sidebar install", None, "the user's terminal setup"),
    (
        "project add",
        None,
        "`config_edit` does it with the user's yes",
    ),
    (
        "project remove",
        None,
        "`config_edit` does it with the user's yes",
    ),
    (
        "config reference",
        None,
        "`docs/reference.md` in the repository",
    ),
    ("flow check", None, "a gate over the checkout's files"),
    ("migrate check", None, "a gate over the checkout's files"),
    (
        "migrate apply",
        None,
        "runs a note's shell steps with the user's answers: run in the desk's shell",
    ),
    (
        "migrate mark",
        None,
        "records the user's own hand work: run in the desk's shell",
    ),
    (
        "backlog output backfill",
        None,
        "one-off maintenance of old notes",
    ),
    ("backlog add", Some("brief-file"), "`brief` takes the text"),
    ("snapshot", Some("out"), "where a shell writes the file"),
    ("snapshot", Some("stdout"), "the tool returns the text"),
    ("rule test", None, "a developer's check of the guard rules"),
    ("dev init", None, "a developer's sandbox"),
    (
        "eval run",
        None,
        "a developer's evaluation, which may cost money",
    ),
    (
        "eval baseline",
        None,
        "a developer's evaluation, which costs money",
    ),
    ("eval support", None, "internal: asked of a release"),
    ("eval answer-dialog", None, "internal: a live eval's hook"),
    ("eval init", None, "a developer's sandbox"),
    ("retitle", None, "the tick keeps pane titles"),
    (
        "reap",
        Some("just-ended"),
        "internal: the eval runner's check",
    ),
    (
        "control",
        None,
        "turns the calling terminal into the control session",
    ),
    ("control focus", None, "moves the terminal's focus"),
    ("control restart", Some("now"), "internal: the detached run"),
    ("console", Some("here"), "runs in the calling terminal"),
    (
        "console",
        Some("continue"),
        "the restart tool continues a conversation",
    ),
    (
        "console",
        Some("new"),
        "the open tool always starts a new one",
    ),
    ("console", Some("now"), "internal: the detached run"),
    (
        "console",
        Some("continue-session"),
        "internal: the pane a restart opens",
    ),
    (
        "console",
        Some("workspace"),
        "internal: the pane records it",
    ),
    ("console", Some("name"), "internal: the pane records it"),
    ("desk", Some("here"), "runs in the calling terminal"),
    (
        "desk",
        Some("continue"),
        "the restart tool continues a conversation",
    ),
    ("desk", Some("new"), "the open tool always starts a new one"),
    ("desk", Some("focus"), "moves the terminal's focus"),
    ("desk", Some("now"), "internal: the detached run"),
    (
        "desk",
        Some("continue-session"),
        "internal: the pane a restart opens",
    ),
    ("desk", Some("workspace"), "internal: the pane records it"),
    ("desk", Some("name"), "internal: the pane records it"),
];

/// Gaps found and not closed yet: command, option (`None`: the whole command), what is missing.
const KNOWN_GAPS: &[(&str, Option<&str>, &str)] = &[
    ("board", Some("items"), "the board's columns"),
    ("dispatch", None, "the pause's state"),
    ("dispatch status", None, "the pause's state"),
    ("comment list", None, "the user's pull request comments"),
    ("review yield", None, "what the reviews found"),
    (
        "migrate list",
        Some("no-fetch"),
        "`fetch` is off by default, the command fetches",
    ),
    ("migrate show", None, "one note in full"),
    ("backlog", Some("unread"), "the unread filter"),
    ("backlog list", Some("unread"), "the unread filter"),
    (
        "backlog depend",
        Some("installed"),
        "waiting for the install",
    ),
    ("backlog relate", None, "see-also and duplicate notes"),
    ("backlog done", None, "mark an item done"),
    ("config check", None, "its own tool or `config_show`"),
    ("config show", Some("origin"), "where each key comes from"),
    (
        "config show",
        Some("defaults"),
        "every key with its default",
    ),
    ("project list", None, "the projects"),
    ("gate status", None, "the gate slots"),
    ("console", Some("model"), "the model of a new console"),
    ("console", Some("effort"), "the effort of a new console"),
    ("control list", None, "the live desks and consoles"),
    ("desk", Some("model"), "the model of a new desk"),
    ("desk", Some("effort"), "the effort of a new desk"),
    ("doctor", None, "the install check"),
    ("limit show", None, "the column limits"),
    ("limit set", None, "the column limits"),
    ("limit clear", None, "the column limits"),
    ("shadow-report", None, "the would-deny events"),
    ("usage", Some("backfill"), "reading every transcript again"),
    ("usage", Some("no-read"), "the stored totals only"),
    ("usage", Some("gaps"), "what transcripts cannot show"),
    ("usage", Some("stalls"), "the quiet gaps"),
    ("numbers", None, "headwork's leverage per week"),
];

/// Values the command line takes and the tool's enum leaves out: command, option, value, reason.
const REFUSED_VALUES: &[(&str, &str, &str, &str)] = &[];

/// The four lists a comparison reads, so a test can add a stale line to them.
struct Entries<'a> {
    tools: &'a [(&'a str, Tier, &'a str)],
    renamed: &'a [(&'a str, &'a str, Tier, &'a str, &'a str)],
    left_out: Vec<(&'a str, Option<&'a str>, &'a str)>,
    values: &'a [(&'a str, &'a str, &'a str, &'a str)],
}

impl Entries<'static> {
    fn real() -> Self {
        Self {
            tools: TOOLS,
            renamed: RENAMED,
            left_out: EXCEPTIONS.iter().chain(KNOWN_GAPS).copied().collect(),
            values: REFUSED_VALUES,
        }
    }
}

/// The commands that can run, each as its words and its own options: one with no subcommand, or one with options of its
/// own.
fn runnable<'c>(command: &'c Command, words: &str, found: &mut Vec<(String, Vec<&'c Arg>)>) {
    let args: Vec<&Arg> = command
        .get_arguments()
        .filter(|arg| !matches!(arg.get_action(), ArgAction::Help | ArgAction::Version))
        .collect();
    let leaf = command.get_subcommands().next().is_none();
    let own = args.iter().any(|arg| !arg.is_global_set());
    if words.is_empty() {
        found.push(("*".to_owned(), args));
    } else if leaf || own {
        found.push((words.to_owned(), args));
    }
    for sub in command.get_subcommands() {
        let path = if words.is_empty() {
            sub.get_name().to_owned()
        } else {
            format!("{words} {}", sub.get_name())
        };
        runnable(sub, &path, found);
    }
}

fn flag_of(arg: &Arg) -> &str {
    arg.get_long().unwrap_or_else(|| arg.get_id().as_str())
}

fn schema<'v>(lists: &'v (Vec<Value>, Vec<Value>), tier: Tier, tool: &str) -> Option<&'v Value> {
    let list = match tier {
        Tier::Desk => &lists.0,
        Tier::Worker => &lists.1,
    };
    list.iter()
        .find(|listed| listed["name"] == tool)
        .map(|listed| &listed["inputSchema"])
}

/// The words the input takes, when its schema closes them; of each item for a list.
fn enum_of(input: &Value) -> Option<BTreeSet<&str>> {
    input
        .get("enum")
        .or_else(|| input.get("items").and_then(|items| items.get("enum")))
        .and_then(Value::as_array)
        .map(|words| words.iter().filter_map(Value::as_str).collect())
}

/// How the table names why entry `index` of [`Entries::left_out`] has no input: left out on purpose, or a known gap.
const fn kind_of(index: usize) -> &'static str {
    if index < EXCEPTIONS.len() {
        "none"
    } else {
        "gap"
    }
}

/// One comparison as it goes: what is wrong, the table so far and the entries that matched something.
#[derive(Default)]
struct Comparison {
    problems: Vec<String>,
    table: String,
    used: BTreeSet<(&'static str, usize)>,
}

impl Comparison {
    fn row(&mut self, command: &str, option: &str, tool_side: &str) {
        writeln!(self.table, "| `{command}` | {option} | {tool_side} |")
            .expect("writing to a string");
    }

    fn left_out(
        &mut self,
        entries: &Entries<'_>,
        path: &str,
        option: Option<&str>,
    ) -> Option<usize> {
        let index = entries.left_out.iter().position(|(command, flag, _)| {
            *flag == option && (*command == path || (*command == "*" && option.is_some()))
        })?;
        self.used.insert(("left-out", index));
        Some(index)
    }

    fn command(
        &mut self,
        lists: &(Vec<Value>, Vec<Value>),
        entries: &Entries<'_>,
        path: &str,
        args: &[&Arg],
    ) {
        let (tier, tool) = entries
            .tools
            .iter()
            .position(|(command, ..)| *command == path)
            .map_or_else(
                || (Tier::Desk, path.replace([' ', '-'], "_")),
                |index| {
                    self.used.insert(("tool", index));
                    (entries.tools[index].1, entries.tools[index].2.to_owned())
                },
            );
        if path != "*" {
            if let Some(index) = self.left_out(entries, path, None) {
                if schema(lists, tier, &tool).is_some() {
                    self.problems.push(format!(
                        "`{path}` is left out, but the tool `{tool}` is there: drop the entry"
                    ));
                }
                self.row(
                    path,
                    "(all)",
                    &format!("{}: {}", kind_of(index), entries.left_out[index].2),
                );
                return;
            }
            if schema(lists, tier, &tool).is_none() {
                self.problems.push(format!(
                    "`{path}` has no MCP tool (looked for `{tool}`) and no entry that says why"
                ));
                return;
            }
            self.row(path, "", &format!("`{tool}`"));
        }
        for arg in args {
            self.option(lists, entries, path, (tier, &tool), arg);
        }
    }

    fn option(
        &mut self,
        lists: &(Vec<Value>, Vec<Value>),
        entries: &Entries<'_>,
        path: &str,
        (tier, tool): (Tier, &str),
        arg: &Arg,
    ) {
        let flag = flag_of(arg);
        let renamed = entries
            .renamed
            .iter()
            .position(|(command, option, ..)| *command == path && *option == flag);
        let (tier, tool, input) = if let Some(index) = renamed {
            self.used.insert(("renamed", index));
            let (_, _, tier, tool, input) = entries.renamed[index];
            (tier, tool.to_owned(), input.to_owned())
        } else {
            (tier, tool.to_owned(), flag.replace('-', "_"))
        };
        let property = schema(lists, tier, &tool).and_then(|found| found["properties"].get(&input));
        let left_out = self.left_out(entries, path, Some(flag));
        let option = format!("`{flag}`");
        let Some(property) = property else {
            match left_out {
                Some(index) => {
                    let why = format!("{}: {}", kind_of(index), entries.left_out[index].2);
                    self.row(path, &option, &why);
                }
                None => self.problems.push(format!(
                    "`{path}` `{flag}` has no input `{input}` in `{tool}` and no entry that says why"
                )),
            }
            return;
        };
        if left_out.is_some_and(|index| entries.left_out[index].0 != "*") {
            self.problems.push(format!(
                "`{path}` `{flag}` is left out, but `{tool}` takes `{input}`: drop the entry"
            ));
        }
        self.row(path, &option, &format!("`{tool}.{input}`"));
        if !matches!(arg.get_action(), ArgAction::Set | ArgAction::Append) {
            return;
        }
        let Some(taken) = enum_of(property) else {
            return;
        };
        for value in arg.get_possible_values() {
            let value = value.get_name();
            let refused = entries
                .values
                .iter()
                .position(|(command, option, word, _)| {
                    *command == path && *option == flag && *word == value
                });
            if let Some(index) = refused {
                self.used.insert(("value", index));
            }
            if taken.contains(value) == refused.is_some() {
                self.problems.push(format!(
                    "`{path}` `{flag}` value `{value}`: `{tool}.{input}` and the refused values disagree"
                ));
            }
        }
    }

    fn stale(&mut self, kind: &'static str, names: impl Iterator<Item = String>) {
        for (index, name) in names.enumerate() {
            if !self.used.contains(&(kind, index)) {
                self.problems.push(format!("stale {kind} entry: {name}"));
            }
        }
    }
}

/// Every problem of `command` against `lists`, and the table of what each command and option is on the tools' side.
fn compare(
    command: &Command,
    lists: &(Vec<Value>, Vec<Value>),
    entries: &Entries<'_>,
) -> (Vec<String>, String) {
    let mut comparison = Comparison {
        table: "| Command | Option | Tool input, or why none |\n|---|---|---|\n".to_owned(),
        ..Comparison::default()
    };
    let mut commands = Vec::new();
    runnable(command, "", &mut commands);
    for (path, args) in &commands {
        comparison.command(lists, entries, path, args);
    }
    comparison.stale("tool", entries.tools.iter().map(|tool| tool.0.to_owned()));
    comparison.stale(
        "renamed",
        entries
            .renamed
            .iter()
            .map(|renamed| format!("{} {}", renamed.0, renamed.1)),
    );
    comparison.stale(
        "left-out",
        entries
            .left_out
            .iter()
            .map(|(command, flag, _)| format!("{command} {}", flag.unwrap_or("(all)"))),
    );
    comparison.stale(
        "value",
        entries
            .values
            .iter()
            .map(|value| format!("{} {} {}", value.0, value.1, value.2)),
    );
    (comparison.problems, comparison.table)
}

#[test]
fn every_command_and_option_has_a_tool_input_or_says_why_not() {
    let (problems, table) = compare(&Cli::command(), &tool_lists(), &Entries::real());
    if let Some(file) = std::env::var_os("HEADWORK_PARITY_TABLE") {
        std::fs::write(file, table).expect("writing the table");
    }
    assert!(
        problems.is_empty(),
        "a command or option comes with its MCP tool input in the same change, or with an entry and its reason in \
         crates/headwork/src/cli_parity.rs:\n{}",
        problems.join("\n")
    );
}

#[test]
fn a_new_option_or_command_with_no_other_edit_is_named() {
    let command = Cli::command()
        .mut_subcommand("status", |status| {
            status.arg(Arg::new("brand_new").long("brand-new"))
        })
        .subcommand(Command::new("brand-command"));
    let (problems, _) = compare(&command, &tool_lists(), &Entries::real());
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].contains("`status` `brand-new`"), "{problems:?}");
    assert!(
        problems[1].contains("`brand-command` has no MCP tool"),
        "{problems:?}"
    );
}

#[test]
fn a_stale_entry_is_named() {
    let mut entries = Entries::real();
    entries
        .left_out
        .push(("status", Some("all"), "covered already"));
    entries.left_out.push(("no-such-command", None, "gone"));
    let (problems, _) = compare(&Cli::command(), &tool_lists(), &entries);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("`status` `all` is left out")),
        "{problems:?}"
    );
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("stale left-out entry: no-such-command")),
        "{problems:?}"
    );
}
