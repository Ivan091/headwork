//! The rule `epic-merge-hold`: a part of an integration epic opens its pull request against the epic branch and does not
//! merge it while its dependencies are not done (`docs/decisions/2026-11-29-epic-integration-branch.md`, points 3 and 6).

use super::shell::SimpleCommand;
use super::{Decision, EpicPr, RuleId, Scope};

/// The refusal of a `gh pr merge` held back by the part's hold, or of a `gh pr create` that does not target its base.
pub(super) fn check_epic_pr(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    if command.program_name() != "gh" {
        return None;
    }
    let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
    match (&scope.epic_pr, args.as_slice()) {
        (EpicPr::Unread(error), ["pr", "merge" | "create", ..]) => Some(Decision::deny(
            RuleId::EpicMergeHold,
            format!("could not read the epic facts: {error}"),
        )),
        (EpicPr::Part { hold, .. }, ["pr", "merge", ..]) => hold.as_ref().map(|reason| {
            Decision::deny(
                RuleId::EpicMergeHold,
                format!("`gh pr merge` is held: {reason}"),
            )
        }),
        (EpicPr::Part { base, .. }, ["pr", "create", rest @ ..]) => {
            let base = base.as_deref()?;
            (!names_base(rest, base)).then(|| {
                Decision::deny(
                    RuleId::EpicMergeHold,
                    format!(
                        "a part of an integration epic opens its pull request against the epic branch: run `gh pr create --base {base}`"
                    ),
                )
            })
        }
        _ => None,
    }
}

fn names_base(args: &[&str], base: &str) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let value = match *arg {
            "--base" | "-B" => iter.next().copied(),
            other => other
                .strip_prefix("--base=")
                .or_else(|| other.strip_prefix("-B=")),
        };
        if value == Some(base) {
            return true;
        }
    }
    false
}
