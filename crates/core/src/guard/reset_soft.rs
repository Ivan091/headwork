//! The `reset-soft-moving` rule: `git reset --soft` onto a remote-tracking ref.
//!
//! A remote-tracking ref moves whenever anything in the clone fetches (a gate run, headwork, another worktree), while a
//! soft reset keeps the index. A squash written as `git reset --soft origin/master` therefore commits the tree the branch
//! had before the fetch on top of the new master, deleting whatever landed in between.

use super::Decision;
use super::RuleId;

/// Remote names a worker's soft reset target is read against, besides `refs/remotes/`.
const REMOTES: &[&str] = &["origin", "upstream", "fork"];

/// The refusal's text.
const HINT: &str = "`git reset --soft` onto a remote-tracking ref moves with every fetch and keeps your old index, so it can \
                    commit a stale tree over what master gained: squash onto the fork point instead: \
                    `git reset --soft \"$(git merge-base HEAD origin/master)\"`";

/// Refuses `git reset --soft <remote-tracking ref>`; `args` are the words after `reset`.
pub(super) fn check_reset_soft(args: &[String]) -> Option<Decision> {
    let soft = args.iter().any(|word| word == "--soft");
    (soft && args.iter().any(|word| is_remote_ref(word)))
        .then(|| Decision::deny(RuleId::ResetSoftMoving, HINT))
}

/// `origin/...`, `refs/remotes/...`, `@{u}`, `@{upstream}` or `<branch>@{u}`, with an optional `~n` or `^` suffix.
fn is_remote_ref(word: &str) -> bool {
    if word.starts_with('-') {
        return false;
    }
    let lower = word.to_ascii_lowercase();
    lower.contains("@{u}")
        || lower.contains("@{upstream}")
        || lower.contains("@{push}")
        || lower.starts_with("refs/remotes/")
        || REMOTES.iter().any(|remote| {
            word.strip_prefix(remote)
                .is_some_and(|rest| rest.starts_with('/'))
        })
}
