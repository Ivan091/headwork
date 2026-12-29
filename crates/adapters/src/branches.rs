//! Remote facts about the main checkout's `origin`: fetching it.
//!
//! These are methods of [`Worktrees`], which runs git in the project's main checkout.

use std::process::Command;

use crate::worktree::{WorktreeError, Worktrees};

/// How many times a fetch that keeps losing a ref to another fetch is run in all.
const FETCH_ATTEMPTS: u32 = 3;

/// Whether git's complaint `said` is a ref that moved between git reading and locking it.
///
/// Two fetches of one repository that overlap end this way. The other one wrote the ref, so this one can run again.
#[must_use]
pub fn lost_ref_race(said: &str) -> bool {
    said.lines().any(|line| {
        line.contains("cannot lock ref ")
            && line.contains(": is at ")
            && line.contains(" but expected ")
    })
}

/// Runs `fetch`, and again while `lost` says its ref went to another fetch, at most three times in all.
/// Returns what the last run returned.
pub fn again_while_ref_lost<T>(mut fetch: impl FnMut() -> T, lost: impl Fn(&T) -> bool) -> T {
    let mut ran = fetch();
    for _ in 1..FETCH_ATTEMPTS {
        if !lost(&ran) {
            break;
        }
        ran = fetch();
    }
    ran
}

impl Worktrees {
    /// Fetches `origin` in the main checkout. The fetch never prompts: ssh runs in batch mode with the user's own ssh
    /// program.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails or times out, for instance without network or an `origin` remote.
    pub fn fetch_origin(&self) -> Result<(), WorktreeError> {
        self.output(
            Command::new("git")
                .args(["fetch", "--quiet", "origin"])
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_SSH_COMMAND", self.ssh_command()),
            "git fetch --quiet origin",
        )
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOST: &str = "error: cannot lock ref 'refs/remotes/origin/master': is at ebd7b52 but expected a972875\n \
                        ! a972875..ebd7b52  master     -> origin/master  (unable to update local ref)";

    #[test]
    fn only_a_ref_that_moved_is_a_lost_race() {
        assert!(lost_ref_race(LOST), "the ref moved");
        for said in [
            "error: cannot lock ref 'refs/remotes/origin/a': Unable to create 'a.lock': File exists.",
            "fatal: Could not read from remote repository.",
            "",
        ] {
            assert!(!lost_ref_race(said), "{said}");
        }
    }

    #[test]
    fn a_fetch_is_run_again_only_while_it_loses_and_at_most_three_times() {
        for (outcomes, runs) in [
            (["ok", "ok", "ok"], 1),
            (["other", "ok", "ok"], 1),
            (["lost", "ok", "ok"], 2),
            (["lost", "lost", "lost"], 3),
        ] {
            let mut ran = 0;
            let last = again_while_ref_lost(
                || {
                    let outcome = outcomes[ran];
                    ran += 1;
                    outcome
                },
                |outcome| *outcome == "lost",
            );
            assert_eq!((ran, last), (runs, outcomes[runs - 1]), "{outcomes:?}");
        }
    }
}
