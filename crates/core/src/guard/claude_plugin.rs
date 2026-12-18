//! The `claude-plugin-dir` rule: a `claude` session started from a managed session loads headwork's plugin.
//!
//! headwork writes the plugin to `<home>/plugin/` and names it in `HEADWORK_PLUGIN_DIR`; a session started without
//! `--plugin-dir` would run with no hooks and no tools of headwork (`docs/decisions/2026-12-18-plugin-per-session.md`).
//! Commands that start no session (`claude --version`, `claude mcp ...`, `claude plugin ...`) pass. A nested session's
//! hooks keep working as in `docs/decisions/2026-12-11-nested-claude-hooks.md`.

use super::shell::SimpleCommand;
use super::{Decision, RuleId, Scope};

const SUBCOMMANDS: &[&str] = &[
    "mcp",
    "plugin",
    "plugins",
    "update",
    "upgrade",
    "doctor",
    "install",
    "config",
    "setup-token",
    "migrate-installer",
    "auth",
    "agents",
    "project",
];

const INFO_FLAGS: &[&str] = &["-v", "-V", "--version", "-h", "--help"];

/// Refuses `claude` that starts a session without `--plugin-dir`, passed as `args` (the words after the program).
pub(super) fn check_claude_args(args: &[String]) -> Option<Decision> {
    if args.iter().any(|arg| INFO_FLAGS.contains(&arg.as_str())) {
        return None;
    }
    if args
        .first()
        .is_some_and(|first| SUBCOMMANDS.contains(&first.as_str()))
    {
        return None;
    }
    let options = args.split(|arg| arg == "--").next().unwrap_or_default();
    if options
        .iter()
        .any(|arg| arg == "--plugin-dir" || arg.starts_with("--plugin-dir="))
    {
        return None;
    }
    Some(Decision::deny(
        RuleId::ClaudePluginDir,
        "a `claude` session started here would run without headwork's hooks and tools: pass the plugin folder headwork \
         wrote, `--plugin-dir \"$HEADWORK_PLUGIN_DIR\"`",
    ))
}

/// The decision for the command when it starts a `claude` session.
pub(super) fn claude_command(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    (!scope.plugin_machine_wide && command.program_name() == "claude")
        .then(|| check_claude_args(command.args()))
        .flatten()
}
