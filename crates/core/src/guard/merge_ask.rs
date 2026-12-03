//! The rule `merge-ask-unanswered`: a task whose merge mode is `ask` does not run `gh pr merge` before the user answered
//! its `Review` ask, so the asks that remain once most tasks merge by themselves stay real.

use super::shell::SimpleCommand;
use super::{Decision, MergeAsk, RuleId, Scope};

/// The refusal of a `gh pr merge` that the user's `Review` answer has not released.
pub(super) fn check_merge_ask(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    if command.program_name() != "gh" {
        return None;
    }
    let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
    super::merge_pr_arg(&args)?;
    match &scope.merge_ask {
        MergeAsk::Clear => None,
        MergeAsk::Unanswered => Some(Decision::deny(
            RuleId::MergeAskUnanswered,
            "this task's merge mode is `ask`: ask the user with a `Review` question and merge only after they answer",
        )),
        MergeAsk::Unread(error) => Some(Decision::deny(
            RuleId::MergeAskUnanswered,
            format!("could not read whether the `Review` ask is answered: {error}"),
        )),
    }
}
