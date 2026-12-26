//! The rules `merge-ask-unanswered` and `merge-auto-comment`: a task whose merge mode is `ask` does not merge before the
//! user answered its `Merge` ask, and a task on `merge: auto` does not merge while a comment of the user's on its pull
//! requests has no `pr_reply`, so the asks that remain once every task merges by itself stay real. A merge is a
//! `gh pr merge`, a `headwork wait --merge` or a run of the project's own delivery command (`scripts/ship.sh`) without
//! `--no-merge`. A fact that cannot be read refuses the merge. The rule `merge-loop-unchecked` blocks every merge of an
//! improvement loop but `headwork wait --merge`, which reads the pull request in hand.

use super::shell::SimpleCommand;
use super::{Decision, MergeAsk, RuleId, Scope, is_wait_merge};
use crate::vocabulary::MergeMode;

const NO_MERGE_FLAG: &str = "--no-merge";

const SCRIPT_LAUNCHERS: [&str; 3] = ["bash", "sh", "zsh"];

/// Whether a task's merge waits on the user's `Merge` answer.
///
/// `answered` is whether a `Merge` ask of the task has the user's answer; `unanswered_comments` is how many comments
/// of the user's on the task's pull requests have no `pr_reply` yet; they hold an `auto` task whatever a `Merge` answer
/// said before, and a failed read of them holds it too. An answered ask releases every other merge.
#[must_use]
pub fn merge_ask(
    mode: MergeMode,
    answered: Result<bool, String>,
    unanswered_comments: Result<usize, String>,
) -> MergeAsk {
    if mode == MergeMode::Auto {
        match unanswered_comments {
            Err(error) => return MergeAsk::CommentsUnread(error),
            Ok(count) if count > 0 => return MergeAsk::Comments(count),
            Ok(_) => {}
        }
    }
    match (mode, answered) {
        (MergeMode::Auto, _) | (_, Ok(true)) => MergeAsk::Clear,
        (MergeMode::Ask, Ok(false)) => MergeAsk::Unanswered,
        (MergeMode::Ask, Err(error)) => MergeAsk::Unread(error),
    }
}

/// Whether `command` runs the project's delivery command `deliver` and so merges: the script, run directly or through a
/// shell, without `--no-merge`.
#[must_use]
pub fn runs_delivery_merge(command: &SimpleCommand, deliver: &str) -> bool {
    let Some(script) = deliver.split_whitespace().next().map(normalized) else {
        return false;
    };
    let words = command.args();
    let launched = SCRIPT_LAUNCHERS.contains(&command.program_name().as_str());
    let named = if launched {
        words.iter().find(|word| !word.starts_with('-'))
    } else {
        None
    };
    let target = named.map_or_else(|| normalized(command.program()), |word| normalized(word));
    let runs = target == script || target.ends_with(&format!("/{script}"));
    runs && !words.iter().any(|word| word == NO_MERGE_FLAG)
}

fn normalized(path: &str) -> String {
    let slashed = path.replace('\\', "/");
    slashed.strip_prefix("./").unwrap_or(&slashed).to_owned()
}

/// Whether a `gh` command's arguments (after the program) are `pr merge`, after any global `-R`/`--repo` option.
fn is_pr_merge(args: &[&str]) -> bool {
    let mut rest = args;
    loop {
        rest = match rest {
            ["-R" | "--repo", _, tail @ ..] => tail,
            [flag, tail @ ..] if flag.starts_with("--repo=") || flag.starts_with("-R=") => tail,
            _ => break,
        };
    }
    matches!(rest, ["pr", "merge", ..])
}

/// The refusal of a merge that the user's `Merge` answer has not released.
pub(super) fn check_merge_ask(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    let merges_with_gh = command.program_name() == "gh" && {
        let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
        is_pr_merge(&args)
    };
    let merges_with_delivery = scope
        .deliver_command
        .as_deref()
        .is_some_and(|deliver| runs_delivery_merge(command, deliver));
    if !merges_with_gh && !merges_with_delivery && !is_wait_merge(command) {
        return None;
    }
    match &scope.merge_ask {
        MergeAsk::Clear => None,
        MergeAsk::LoopUnchecked if is_wait_merge(command) => None,
        MergeAsk::LoopUnchecked => Some(Decision::deny(
            RuleId::MergeLoopUnchecked,
            "an improvement loop merges only with `headwork wait --checks <url> --merge`, which holds a pull request that \
             changes a path of `[loop] ask_paths`; with a delivery script, run it with `--no-merge` first",
        )),
        MergeAsk::Unanswered => Some(Decision::deny(
            RuleId::MergeAskUnanswered,
            "this task's merge mode is `ask`: ask the user with a `Merge` question and merge only after they answer",
        )),
        MergeAsk::Comments(count) => Some(Decision::deny(
            RuleId::MergeAutoComment,
            format!(
                "{count} comment(s) of the user on this task's pull requests are not answered: answer each with `pr_reply` before you merge"
            ),
        )),
        MergeAsk::CommentsUnread(error) => Some(Decision::deny(
            RuleId::MergeAutoComment,
            format!(
                "could not read whether comments of the user's are unanswered: {error}; read them with `item_show` (include \
                 `comments`) and \
                 answer each with `pr_reply`"
            ),
        )),
        MergeAsk::Unread(error) => Some(Decision::deny(
            RuleId::MergeAskUnanswered,
            format!(
                "could not read whether the `Merge` ask is answered: {error}; ask the user with a `Merge` question"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::shell::commands;

    fn command(line: &str) -> SimpleCommand {
        commands(line).remove(0)
    }

    #[test]
    fn only_an_ask_task_waits_and_an_answer_releases_it() {
        use MergeMode::{Ask, Auto};
        let locked = || Err("locked".to_owned());
        let table = [
            (Ask, Ok(true), MergeAsk::Clear),
            (Ask, Ok(false), MergeAsk::Unanswered),
            (Ask, locked(), MergeAsk::Unread("locked".to_owned())),
            (Auto, Ok(true), MergeAsk::Clear),
            (Auto, Ok(false), MergeAsk::Clear),
            (Auto, locked(), MergeAsk::Clear),
        ];
        for (mode, answered, want) in table {
            let label = format!("{mode} {answered:?}");
            assert_eq!(merge_ask(mode, answered, Ok(0)), want, "{label}");
        }
        assert_eq!(
            merge_ask(Auto, Ok(false), Ok(2)),
            MergeAsk::Comments(2),
            "unanswered comments hold auto"
        );
        assert_eq!(
            merge_ask(Auto, Ok(true), Ok(2)),
            MergeAsk::Comments(2),
            "a Review answer does not release them"
        );
        assert_eq!(
            merge_ask(Auto, Ok(false), Err("locked".to_owned())),
            MergeAsk::CommentsUnread("locked".to_owned()),
            "an unread count holds"
        );
        assert_eq!(
            merge_ask(Ask, Ok(false), Ok(2)),
            MergeAsk::Unanswered,
            "ask stays the ask rule's"
        );
    }

    #[test]
    fn an_unchecked_loop_merges_only_through_the_wait() {
        let scope = Scope {
            merge_ask: MergeAsk::LoopUnchecked,
            deliver_command: Some("scripts/ship.sh".to_owned()),
            ..Scope::default()
        };
        let table = [
            ("headwork wait --checks 5 --merge", false),
            ("gh pr merge 5 --merge", true),
            ("bash scripts/ship.sh msg", true),
            ("bash scripts/ship.sh --no-merge msg", false),
        ];
        for (line, denied) in table {
            assert_eq!(
                check_merge_ask(&scope, &command(line)).is_some(),
                denied,
                "{line}"
            );
        }
    }

    #[test]
    fn the_delivery_command_without_no_merge_is_a_merge() {
        let table = [
            ("scripts/ship.sh \"feat: x\"", true),
            ("./scripts/ship.sh \"feat: x\"", true),
            ("bash scripts/ship.sh \"feat: x\"", true),
            ("bash ./scripts/ship.sh", true),
            ("bash S:/Code/me-sim/me-sim/scripts/ship.sh msg", true),
            ("scripts/ship.sh --no-merge \"feat: x\"", false),
            ("bash scripts/ship.sh --no-merge msg", false),
            ("bash scripts/other.sh", false),
            ("cargo build", false),
            ("echo scripts/ship.sh", false),
        ];
        for (line, merges) in table {
            assert_eq!(
                runs_delivery_merge(&command(line), "scripts/ship.sh"),
                merges,
                "{line}"
            );
        }
        assert!(!runs_delivery_merge(&command("bash scripts/ship.sh"), ""));
    }
}
