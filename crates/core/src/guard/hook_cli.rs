//! The `worker-hook-cli` rule: a worker or an explorer never runs `headwork hook ...` from its shell.
//!
//! Claude Code runs the hooks from the plugin's `hooks.json`, with the event's real input; nothing else needs to. A hook
//! run by hand could forge that input, for example an answered `AskUserQuestion` that records a grill pick the user never
//! made (`docs/backlog.md`, section 15, "The grill"). It reads parsed commands only, and it is shadow (it logs, never
//! blocks) unless `worker-hook-cli` is listed in `[hooks] enforce_rules`, like every other rule (the user's decision of
//! 2026-12-04).
//!
//! The guards stop mistakes, not an adversary running as the same OS user: such a worker could also write `state.db`
//! directly or hide the call from any command-string parser. What a forged pick does is undone by hand: a Drop is
//! reversed with `headwork backlog reopen`.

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

/// The decision for the command when it is a `headwork hook` run.
pub(super) fn hook_command(command: &SimpleCommand) -> Option<Decision> {
    super::headwork_args(command).and_then(check_hook_cli)
}
