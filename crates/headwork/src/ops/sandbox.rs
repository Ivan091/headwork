//! What keeps a sandbox home's commands inside its store (`docs/operations.md`, "Sandbox homes").
//!
//! The command line refuses every command that acts outside the store before it runs; these are the second line, for
//! the operations that would start or end something outside the store if a path to them was missed.

use anyhow::Result;
use headwork_core::wait::CheckFact;

use headwork_core::guard::MergeTarget;

use super::hook::GitProbe;
use super::refusal::Refusal;
use crate::home::Home;

/// Refuses `what` over a sandbox home: it would start or end something outside the store (a pane, a process, a
/// worktree).
///
/// # Errors
///
/// A [`Refusal`] over a sandbox home; nothing otherwise.
pub fn refuse_outside(home: &Home, what: &str) -> Result<()> {
    if home.is_sandbox() {
        return Err(Refusal::guard(format!(
            "{what} acts outside the store, so it does not run over the sandbox home {}",
            home.root().display()
        ))
        .into());
    }
    Ok(())
}

/// The git facts of a sandbox home's `rule test`: no branch, no remotes, no checks, and no `git` or `gh` run to learn
/// them.
#[derive(Debug, Clone, Copy, Default)]
pub struct OfflineGit;

impl GitProbe for OfflineGit {
    fn branch(&self, _dir: &str) -> Option<String> {
        None
    }

    fn remotes(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    fn pr_checks(&self, _dir: &str, _pr: Option<&str>) -> Result<Vec<CheckFact>, String> {
        Err("a sandbox home asks no git host".to_owned())
    }

    fn pr_deleted_files(&self, _dir: &str, _merge: &MergeTarget) -> Result<Vec<String>, String> {
        Err("a sandbox home asks no git host".to_owned())
    }

    fn pr_merged(&self, _url: &str) -> Result<bool, String> {
        Err("a sandbox home asks no git host".to_owned())
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::refuse_outside;
    use crate::home::Home;
    use crate::ops::dash_write::{ItemVerb, WriteAction};

    #[test]
    fn a_sandbox_home_refuses_what_acts_outside_and_keeps_claude_files_inside() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = Home::at(Some(dir.path().join("target/headwork-dev/demo"))).unwrap();
        assert!(sandbox.is_sandbox(), "a sandbox by its path");
        assert!(
            refuse_outside(&sandbox, "spawning a task").is_err(),
            "refused"
        );
        assert!(
            sandbox.claude_json().starts_with(sandbox.root()),
            "Claude Code's state file stays inside"
        );
        assert!(
            sandbox.claude_dir().starts_with(sandbox.root()),
            "the Claude folder stays inside"
        );
        let plain = Home::at(Some(dir.path().join("home"))).unwrap();
        assert!(!plain.is_sandbox(), "an ordinary home");
        assert!(refuse_outside(&plain, "spawning a task").is_ok(), "allowed");
    }

    #[test]
    fn the_dashboard_writes_that_spawn_are_named() {
        let item = |verb| WriteAction::Item { id: 1, verb };
        let table = [
            (
                WriteAction::Analyze {
                    ids: vec![1],
                    note: None,
                },
                true,
            ),
            (WriteAction::Reanalyze { id: 1, note: None }, true),
            (item(ItemVerb::Start), true),
            (item(ItemVerb::Unblock), true),
            (item(ItemVerb::Retry), true),
            (item(ItemVerb::Later), false),
            (item(ItemVerb::Reopen), false),
            (item(ItemVerb::Groom), false),
            (item(ItemVerb::DropCancelledDeps), false),
            (item(ItemVerb::Read), false),
            (item(ItemVerb::Unread), false),
            (
                WriteAction::Cancel {
                    ids: vec![1],
                    reason: None,
                },
                false,
            ),
            (WriteAction::CancelTask { id: 1 }, true),
            (WriteAction::ReopenFinding { id: 1, note: None }, false),
            (WriteAction::RereadOutput { item: 1, output: 2 }, false),
        ];
        for (action, spawns) in table {
            assert_eq!(action.spawns(), spawns, "{action:?}");
        }
    }
}
