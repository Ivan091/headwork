//! What keeps a sandbox home's commands inside its store and an eval home's inside its folder (`docs/operations.md`,
//! "Sandbox homes" and "Eval homes").
//!
//! The command line refuses every command that acts outside the store before it runs; these are the second line, for
//! the operations that would start or end something outside the store if a path to them was missed.

use std::path::Path;

use anyhow::Result;

use super::hook::{Git, GitProbe};
use super::refusal::Refusal;
use crate::home::Home;
use headwork_adapters::forge::LocalGit;
use headwork_adapters::git::{GitHost as _, PrState};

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

/// Refuses `what` over a sandbox or an eval home.
///
/// It changes what belongs to the machine or to the real headwork (a release, the installed build, the migration notes, a
/// desk), which neither may reach.
///
/// # Errors
///
/// A [`Refusal`] over a confined home; nothing otherwise.
pub fn refuse_machine(home: &Home, what: &str) -> Result<()> {
    refuse_outside(home, what)?;
    if home.is_eval() {
        return Err(Refusal::guard(format!(
            "{what} acts on this machine's own headwork, so it does not run over the eval home {}",
            home.root().display()
        ))
        .into());
    }
    Ok(())
}

/// The MCP tools an eval home runs, for the worker and the console alike; every other one is refused there, a new one too.
///
/// They read and change the home's store, or act for its own tasks. What the command line refuses over an eval home is not
/// here either (`headwork backlog unblock` and `item_unblock`, `headwork clean` and `clean`).
pub const EVAL_TOOLS: &[&str] = &[
    "analysis_brief",
    "analysis_finish",
    "analysis_split",
    "answer",
    "await_input",
    "backlog_add",
    "backlog_block",
    "backlog_cancel",
    "backlog_depend",
    "backlog_done",
    "backlog_edit",
    "backlog_later",
    "backlog_list",
    "backlog_order",
    "backlog_read",
    "backlog_relate",
    "backlog_reopen",
    "backlog_start",
    "backlog_undepend",
    "board",
    "comment_list",
    "config_show",
    "digest",
    "done",
    "helper_tab",
    "inbox",
    "item_block",
    "item_output_add",
    "item_output_list",
    "item_output_show",
    "item_show",
    "job_status",
    "limit",
    "log",
    "loop_cycle",
    "numbers",
    "part_drop",
    "part_spawn",
    "plan_add",
    "plan_cancel",
    "plan_depend",
    "plan_edit",
    "plan_finish",
    "plan_list",
    "plan_undepend",
    "pr_reply",
    "proposals",
    "reap",
    "recap",
    "recap_show",
    "report",
    "review_deliver",
    "review_finish",
    "review_next",
    "review_node_done",
    "review_resolve",
    "review_show",
    "review_start",
    "review_verdict",
    "snapshot",
    "status",
    "task_cancel",
    "task_close",
    "task_drop",
    "task_keep",
    "usage",
    "worktree_add",
];

/// Refuses the MCP tool `name` over an eval home unless it is one of [`EVAL_TOOLS`].
///
/// # Errors
///
/// A [`Refusal`] over an eval home for any other tool; nothing otherwise.
pub fn refuse_tool(home: &Home, name: &str) -> Result<()> {
    if home.is_eval() && !EVAL_TOOLS.contains(&name) {
        return Err(Refusal::guard(format!(
            "the `{name}` tool is not part of the lifecycle an eval home runs, so it does not run over {}",
            home.root().display()
        ))
        .into());
    }
    Ok(())
}

/// Refuses `path`, given as `what`, over an eval home it lies outside of.
///
/// # Errors
///
/// A [`Refusal`] over an eval home for a path outside it; nothing otherwise.
pub fn refuse_path(home: &Home, what: &str, path: &Path) -> Result<()> {
    if home.is_eval() && !home.contains(path) {
        return Err(Refusal::guard(format!(
            "{what} at {} lies outside the eval home {}",
            path.display(),
            home.root().display()
        ))
        .into());
    }
    Ok(())
}

/// The system's temp folder, where Claude's scratchpad lives and the guard lets a session write.
#[must_use]
pub fn scratch_root() -> std::path::PathBuf {
    std::env::temp_dir()
}

/// The git facts the hooks, the MCP tools and `rule test` decide with, by the home's class.
#[must_use]
pub fn git_probe(home: &Home) -> Box<dyn GitProbe> {
    if home.is_sandbox() {
        Box::new(OfflineGit)
    } else if home.is_eval() {
        Box::new(EvalGit::of_home(home.root()))
    } else {
        Box::new(Git)
    }
}

/// The git facts of an eval home's hooks: git in its own checkouts, and its local forge as the only git host.
#[derive(Debug, Clone)]
pub struct EvalGit {
    forge: LocalGit,
}

impl EvalGit {
    /// The git facts over the eval home at `home`.
    #[must_use]
    pub fn of_home(home: &Path) -> Self {
        Self {
            forge: LocalGit::of_home(home),
        }
    }
}

impl GitProbe for EvalGit {
    fn branch(&self, dir: &str) -> Option<String> {
        Git.branch(dir)
    }

    fn remotes(&self, dir: &str) -> Vec<(String, String)> {
        Git.remotes(dir)
    }

    fn pr_merged(&self, url: &str) -> Result<bool, String> {
        self.forge
            .pr_by_url(url)
            .map(|pr| pr.is_some_and(|pr| pr.state == PrState::Merged))
            .map_err(|error| error.to_string())
    }
}

/// The git facts of a sandbox home's `rule test`: no branch, no remotes, and no `git` or `gh` run to learn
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

    use super::{refuse_machine, refuse_outside};
    use crate::home::Home;
    use crate::ops::actions::{ItemVerb, WriteAction};

    #[test]
    fn a_sandbox_home_refuses_what_acts_outside_and_keeps_claude_files_inside() {
        let dir = crate::test_tmp::tempdir();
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
    fn an_eval_home_runs_the_lifecycle_and_leaves_the_machine_alone() {
        let dir = crate::test_tmp::tempdir();
        let eval = Home::at(Some(dir.path().join("target/headwork-eval/demo"))).unwrap();
        assert!(eval.is_eval() && !eval.is_sandbox(), "eval by its path");
        assert_eq!(eval.eval_session().as_deref(), Some("hw-eval-demo"));
        assert!(refuse_outside(&eval, "spawning a task").is_ok(), "allowed");
        assert!(refuse_machine(&eval, "a release").is_err(), "refused");
        assert!(
            eval.claude_json().starts_with(eval.root())
                && eval.claude_dir().starts_with(eval.root()),
            "the user's Claude files are not its own"
        );
        let plain = Home::at(Some(dir.path().join("home"))).unwrap();
        assert!(!plain.is_eval() && plain.eval_session().is_none(), "plain");
        assert!(refuse_machine(&plain, "a release").is_ok(), "allowed");
        assert!(
            Home::at(Some(dir.path().join("target/headwork-eval/Not_Kebab"))).is_err(),
            "a misnamed one is not run as an ordinary home"
        );
    }

    #[test]
    fn the_writes_that_spawn_are_named() {
        let item = |verb| WriteAction::Item { id: 1, verb };
        let table = [
            (
                WriteAction::Analyze {
                    ids: vec![1],
                    note: None,
                    park: false,
                },
                true,
            ),
            (WriteAction::Reanalyze { id: 1, note: None }, true),
            (item(ItemVerb::Start), true),
            (item(ItemVerb::Unblock), true),
            (item(ItemVerb::Retry), true),
            (item(ItemVerb::Later), false),
            (item(ItemVerb::Reopen), false),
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
        ];
        for (action, spawns) in table {
            assert_eq!(action.spawns(), spawns, "{action:?}");
        }
    }
}
