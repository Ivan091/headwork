//! The rules `merge-ask-unanswered`, `merge-auto-deletes` and `merge-auto-comment`: a task whose merge mode is `ask`, or
//! a task on `merge: auto` whose pull request deletes files or has an unanswered comment, does not run `gh pr merge`
//! before the user answered its `Review` ask, so the asks that remain once most tasks merge by themselves stay real. A
//! fact that cannot be read refuses the merge under the rule it belongs to: the `Review` answer of an `ask` task under
//! `merge-ask-unanswered`, the deleted files of an `auto` task under `merge-auto-deletes`.

use super::shell::SimpleCommand;
use super::{Decision, MergeAsk, RuleId, Scope};
use crate::vocabulary::MergeMode;

/// How many deleted files a refusal names before it says how many more there are.
const NAMED_DELETIONS: usize = 5;

/// What a merge's pull request deletes: `None` when the command merges nothing, else the files or why they could not be
/// read.
pub type DeletedFiles = Option<Result<Vec<String>, String>>;

/// Whether a task's `gh pr merge` waits on the user's `Review` answer.
///
/// `answered` is whether a `Review` ask of the task has the user's answer; `unanswered_comments` is how many comments
/// of the user's on the task's pull requests have no `pr_reply` yet; they hold an `auto` task whatever a `Review` answer
/// said before, and a failed read of them holds it too. `deleted` reads the files the merged pull request deletes. An
/// answered ask releases every other merge, and `deleted` is read only for an `auto` task whose ask is not known to be
/// answered, so a failed read never outlasts the user's answer.
pub fn merge_ask(
    mode: MergeMode,
    answered: Result<bool, String>,
    unanswered_comments: Result<usize, String>,
    deleted: impl FnOnce() -> DeletedFiles,
) -> MergeAsk {
    if mode == MergeMode::Auto {
        match unanswered_comments {
            Err(error) => return MergeAsk::CommentsUnread(error),
            Ok(count) if count > 0 => return MergeAsk::Comments(count),
            Ok(_) => {}
        }
    }
    match (mode, answered) {
        (_, Ok(true)) => MergeAsk::Clear,
        (MergeMode::Ask, Ok(false)) => MergeAsk::Unanswered,
        (MergeMode::Ask, Err(error)) => MergeAsk::Unread(error),
        (MergeMode::Auto, answered) => match (deleted(), answered) {
            (None, _) => MergeAsk::Clear,
            (Some(Ok(files)), _) if files.is_empty() => MergeAsk::Clear,
            (Some(Ok(files)), Ok(_)) => MergeAsk::Deletes(files),
            (Some(Ok(_)), Err(error)) => MergeAsk::DeletionsUnread(format!(
                "the pull request deletes files and whether the `Review` ask is answered could not be read: {error}"
            )),
            (Some(Err(error)), _) => MergeAsk::DeletionsUnread(format!(
                "the files the pull request deletes could not be read: {error}"
            )),
        },
    }
}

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
        MergeAsk::Deletes(files) => Some(Decision::deny(
            RuleId::MergeAutoDeletes,
            format!(
                "this pull request deletes {}: deletion work keeps the `Review` ask even on `merge: auto`; ask the user \
                 with a `Review` question and merge only after they answer",
                named(files)
            ),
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
                "could not read whether comments of the user's are unanswered: {error}; read them with `item_show` and \
                 answer each with `pr_reply`"
            ),
        )),
        MergeAsk::Unread(error) => Some(Decision::deny(
            RuleId::MergeAskUnanswered,
            format!(
                "could not read whether the `Review` ask is answered: {error}; ask the user with a `Review` question"
            ),
        )),
        MergeAsk::DeletionsUnread(error) => Some(Decision::deny(
            RuleId::MergeAutoDeletes,
            format!(
                "{error}; ask the user with a `Review` question and merge only after they answer"
            ),
        )),
    }
}

fn named(files: &[String]) -> String {
    let shown: Vec<String> = files
        .iter()
        .take(NAMED_DELETIONS)
        .map(|file| format!("`{file}`"))
        .collect();
    let more = files.len().saturating_sub(NAMED_DELETIONS);
    if more == 0 {
        shown.join(", ")
    } else {
        format!("{} and {more} more", shown.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn the_decision_reads_the_diff_only_when_it_can_matter() {
        use MergeMode::{Ask, Auto};
        let gone = || Some(Ok(files(&["a.rs"])));
        let broken = || Some(Err("HTTP 406".to_owned()));
        let locked = || Err("locked".to_owned());
        let table: Vec<(MergeMode, Result<bool, String>, DeletedFiles, MergeAsk)> = vec![
            (Ask, Ok(true), gone(), MergeAsk::Clear),
            (Ask, Ok(false), gone(), MergeAsk::Unanswered),
            (Ask, locked(), None, MergeAsk::Unread("locked".to_owned())),
            (Auto, Ok(true), broken(), MergeAsk::Clear),
            (Auto, Ok(false), None, MergeAsk::Clear),
            (Auto, Ok(false), Some(Ok(files(&[]))), MergeAsk::Clear),
            (
                Auto,
                Ok(false),
                gone(),
                MergeAsk::Deletes(vec!["a.rs".to_owned()]),
            ),
            (Auto, locked(), Some(Ok(files(&[]))), MergeAsk::Clear),
        ];
        for (mode, answered, diff, want) in table {
            let label = format!("{mode} {answered:?} {diff:?}");
            assert_eq!(merge_ask(mode, answered, Ok(0), || diff), want, "{label}");
        }
        assert!(
            matches!(merge_ask(Auto, Ok(false), Ok(0), broken), MergeAsk::DeletionsUnread(text) if text.contains("406")),
            "an unread diff is the deletion rule's"
        );
        assert!(
            matches!(merge_ask(Auto, locked(), Ok(0), gone), MergeAsk::DeletionsUnread(text) if text.contains("locked")),
            "deletions with an unread answer stay held"
        );
        let mut asked = false;
        let held = merge_ask(Ask, Ok(false), Ok(0), || {
            asked = true;
            gone()
        });
        assert_eq!(held, MergeAsk::Unanswered, "an ask task waits");
        assert!(!asked, "an ask task never reads the diff");
        let released = merge_ask(Auto, Ok(true), Ok(0), || {
            asked = true;
            gone()
        });
        assert_eq!(released, MergeAsk::Clear, "an answer releases");
        assert!(!asked, "an answered ask releases without reading the diff");
        let commented = merge_ask(Auto, Ok(false), Ok(2), gone);
        assert_eq!(
            commented,
            MergeAsk::Comments(2),
            "unanswered comments hold auto"
        );
        assert_eq!(
            merge_ask(Auto, Ok(true), Ok(2), gone),
            MergeAsk::Comments(2),
            "a Review answer does not release them"
        );
        assert_eq!(
            merge_ask(Auto, Ok(false), Err("locked".to_owned()), gone),
            MergeAsk::CommentsUnread("locked".to_owned()),
            "an unread count holds"
        );
        assert_eq!(
            merge_ask(Auto, locked(), Ok(2), || Some(Ok(files(&["a.rs"])))),
            MergeAsk::Comments(2),
            "comments come before deletions and an unreadable answer"
        );
        assert_eq!(
            merge_ask(Ask, Ok(false), Ok(2), gone),
            MergeAsk::Unanswered,
            "ask stays the ask rule's"
        );
    }
}
