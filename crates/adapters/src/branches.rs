//! Remote branches the epic runner needs: fetching `origin`, the default branch, and creating a branch on `origin` from the
//! default branch (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 2).
//!
//! These are methods of [`Worktrees`], which runs git in the project's main checkout.

use std::process::Command;

use crate::worktree::{WorktreeError, Worktrees};

/// What [`Worktrees::ensure_remote_branch`] found or made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsuredBranch {
    /// `origin/<branch>` existed: left alone.
    Existing,
    /// It was created from the default branch and pushed.
    Created,
}

impl Worktrees {
    /// Fetches `origin` in the main checkout. The fetch never prompts: ssh runs in batch mode with the user's own ssh
    /// program.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails or times out, for instance without network or an `origin` remote.
    pub fn fetch_origin(&self) -> Result<(), WorktreeError> {
        self.remote_git(&["fetch", "--quiet", "origin"])
    }

    /// The default branch of `origin`: the target of `origin/HEAD`, else the first of `master` and `main` that exists on
    /// `origin`, as last fetched.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run, or `origin` has neither branch and no `HEAD`.
    pub fn default_branch(&self) -> Result<String, WorktreeError> {
        if let Ok(target) = self.output(
            Command::new("git").args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]),
            "git symbolic-ref origin/HEAD",
        ) && let Some(name) = target.trim().strip_prefix("origin/")
            && !name.is_empty()
        {
            return Ok(name.to_owned());
        }
        for name in ["master", "main"] {
            if self.remote_branch_exists(name)? {
                return Ok(name.to_owned());
            }
        }
        Err(WorktreeError::Failed {
            command: "git symbolic-ref origin/HEAD".to_owned(),
            output: "origin has no HEAD, master or main".to_owned(),
        })
    }

    /// Whether `origin/<branch>` exists, as last fetched.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run.
    pub fn remote_branch_exists(&self, branch: &str) -> Result<bool, WorktreeError> {
        let reference = format!("refs/remotes/origin/{branch}");
        self.succeeds(&["rev-parse", "--verify", "--quiet", &reference])
    }

    /// Makes sure `branch` exists on `origin`: after a fetch, a branch that exists is left alone; a missing one is created
    /// from `origin/<default branch>` and pushed (never forced), then fetched so `origin/<branch>` is known locally.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when the fetch, the default branch lookup or the push fails.
    pub fn ensure_remote_branch(&self, branch: &str) -> Result<EnsuredBranch, WorktreeError> {
        self.fetch_origin()?;
        if self.remote_branch_exists(branch)? {
            return Ok(EnsuredBranch::Existing);
        }
        let default = self.default_branch()?;
        let refspec = format!("refs/remotes/origin/{default}:refs/heads/{branch}");
        self.remote_git(&["push", "--quiet", "origin", &refspec])?;
        self.fetch_origin()?;
        Ok(EnsuredBranch::Created)
    }

    fn remote_git(&self, args: &[&str]) -> Result<(), WorktreeError> {
        let shown = format!("git {}", args.join(" "));
        self.output(
            Command::new("git")
                .args(args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_SSH_COMMAND", crate::ssh::batch_command_in(self.main())),
            &shown,
        )
        .map(drop)
    }
}
