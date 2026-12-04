//! The `worker-hook-cli` rule: a worker or an explorer never runs `headwork hook ...` from its shell.
//!
//! Claude Code runs the hooks from the plugin's `hooks.json`, with the event's real input; nothing else needs to. A hook
//! run by hand could forge that input, for example an answered `AskUserQuestion` that records a grill pick the user never
//! made (`docs/backlog.md`, section 15, "The grill"). Always enforced (`config::ALWAYS_ENFORCED`), even in shadow mode: it
//! has no legitimate use to log.
//!
//! Besides the parsed commands, [`check_hook_text`] scans the line's raw text, here-document bodies and quoted scripts
//! included, since a script fed to `bash` on stdin, `bash -lc` or a wrapper the shell reader does not know would
//! otherwise hide the call: a line that names `headwork` and holds `hook` followed by a hook event is refused, even
//! where it is only text. A call the line does not spell out (a script file, an encoded string) still passes, as for
//! every shell rule.

use super::shell::SimpleCommand;
use super::{Decision, RuleId};

/// Refuses `headwork hook` with any event, passed as `args` (the words after `headwork`); help and version flags pass.
pub(super) fn check_hook_cli(args: &[String]) -> Option<Decision> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help" | "-V" | "--version"))
    {
        return None;
    }
    let sub = args.iter().find(|arg| !arg.starts_with('-'))?;
    (sub == "hook").then(|| {
        Decision::deny(
            RuleId::WorkerHookCli,
            "`headwork hook` is run by Claude Code from the plugin's hooks.json, never from a shell: a hook run by hand \
             would record what the user did not do",
        )
    })
}

/// The hook events `headwork hook` takes, compared without case, `-` or `_`.
const EVENTS: &[&str] = &[
    "sessionstart",
    "userpromptsubmit",
    "pretooluse",
    "posttooluse",
    "stop",
    "sessionend",
];

const REASON: &str = concat!(
    "`headwork hook` is run by Claude Code from the plugin's hooks.json, never from a shell: ",
    "a hook run by hand would record what the user did not do"
);

/// Refuses a raw Bash line that names `headwork` and holds the word `hook` followed by a hook event anywhere, quoted
/// text and here-document bodies included.
pub(super) fn check_hook_text(line: &str) -> Option<Decision> {
    if !line.to_lowercase().contains("headwork") {
        return None;
    }
    let words: Vec<String> = line
        .split(|ch: char| ch.is_whitespace() || "\"'`;|&()<>{}\\".contains(ch))
        .filter(|word| !word.is_empty())
        .map(|word| word.to_lowercase().replace(['-', '_'], ""))
        .collect();
    words
        .windows(2)
        .any(|pair| matches!(pair, [hook, event] if hook == "hook" && EVENTS.contains(&event.as_str())))
        .then(|| Decision::deny(RuleId::WorkerHookCli, REASON))
}

/// The decision for the command when it is a `headwork hook` run.
pub(super) fn hook_command(command: &SimpleCommand) -> Option<Decision> {
    super::headwork_args(command).and_then(check_hook_cli)
}
