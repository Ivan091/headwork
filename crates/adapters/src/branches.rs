//! Remote facts about the main checkout's `origin`: fetching it.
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
}
