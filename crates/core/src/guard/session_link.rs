//! The `session-link-attribution` rule: a commit or pull request text carries no claude.ai session link.
//!
//! Claude Code's harness reminds every session to end commit messages with a `Claude-Session:` trailer and pull request
//! bodies with the session URL. The user's rules forbid attribution, and the auto-mode classifier refuses the push of a
//! public repository's change that carries the link as a sensitive information leak, so the delivery stalls.

use super::shell::SimpleCommand;
use super::{Decision, RuleId, git_subcommand};

/// The marks of the attribution, compared in lower case.
const MARKS: &[&str] = &["claude.ai/code/session_", "claude-session:"];

/// The refusal's text.
const HINT: &str = "remove the Claude-Session line and the claude.ai session link: the user's rules forbid attribution, and \
                    auto mode refuses a push that carries it; then run the same command again";

/// Refuses a `git commit` or `gh pr create` / `gh pr edit` on a line that carries an attribution mark anywhere, here-document
/// bodies included: `line` is the whole command line, `commands` its simple commands.
pub(super) fn check_session_link(commands: &[SimpleCommand], line: &str) -> Option<Decision> {
    let lower = line.to_ascii_lowercase();
    (MARKS.iter().any(|mark| lower.contains(mark)) && commands.iter().any(writes_text))
        .then(|| Decision::deny(RuleId::SessionLinkAttribution, HINT))
}

/// `git commit`, or `gh pr create` and `gh pr edit`.
fn writes_text(command: &SimpleCommand) -> bool {
    match command.program_name().as_str() {
        "git" => git_subcommand(command).is_some_and(|(sub, _)| sub == "commit"),
        "gh" => matches!(
            command.args(),
            [group, action, ..] if group == "pr" && (action == "create" || action == "edit")
        ),
        _ => false,
    }
}
