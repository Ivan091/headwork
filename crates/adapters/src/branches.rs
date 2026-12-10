//! Remote facts about the main checkout's `origin`: fetching it, its default branch and its URL.
//!
//! These are methods of [`Worktrees`], which runs git in the project's main checkout.

use std::process::Command;

use crate::worktree::{WorktreeError, Worktrees};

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
            let reference = format!("refs/remotes/origin/{name}");
            if self.succeeds(&["rev-parse", "--verify", "--quiet", &reference])? {
                return Ok(name.to_owned());
            }
        }
        Err(WorktreeError::Failed {
            command: "git symbolic-ref origin/HEAD".to_owned(),
            output: "origin has no HEAD, master or main".to_owned(),
        })
    }

    /// The URL of the `origin` remote of the main checkout.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run or there is no `origin` remote.
    pub fn origin_url(&self) -> Result<String, WorktreeError> {
        self.output(
            Command::new("git").args(["remote", "get-url", "origin"]),
            "git remote get-url origin",
        )
        .map(|url| url.trim().to_owned())
    }
}
