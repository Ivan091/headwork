//! Remote branches the epic runner needs: fetching `origin`, the default branch, and creating a branch on `origin` from the
//! default branch (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 2).
//!
//! These are methods of [`Worktrees`], which runs git in the project's main checkout.

use std::path::Path;
use std::process::Command;

use crate::worktree::{WorktreeError, Worktrees};

/// The committer name used for a merge in a checkout that has none.
pub const FALLBACK_NAME: &str = "headwork";

/// The committer email used for a merge in a checkout that has none: the reserved `.invalid` top level domain, so it can
/// never belong to a real account.
pub const FALLBACK_EMAIL: &str = "headwork@headwork.invalid";

/// What [`Worktrees::ensure_remote_branch`] found or made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsuredBranch {
    /// `origin/<branch>` existed: left alone.
    Existing,
    /// It was created from the default branch and pushed.
    Created,
}

/// What [`Worktrees::sync_branch_with_default`] found or made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncedBranch {
    /// `origin/<default>` was an ancestor of `origin/<branch>` already: nothing changed.
    Current,
    /// `origin/<default>` was merged into the branch and pushed; the new head.
    Merged(String),
    /// The merge conflicted: it was aborted and `origin/<branch>` is unchanged.
    Conflict,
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

    /// Brings `origin/<default>` into `origin/<branch>` when it is not an ancestor of it: after a fetch, the merge is made in
    /// a detached worktree at `scratch`, pushed to `<branch>` (never forced) and the worktree removed, whatever the outcome.
    /// A merge that conflicts is aborted and leaves `origin` as it was. The merge commit takes the identity of the
    /// checkout's own git config; a name or an email it lacks is replaced by [`FALLBACK_NAME`] and [`FALLBACK_EMAIL`].
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when the fetch, a git step other than a conflicting merge (a missing committer identity
    /// among them), or the push fails, or `scratch` is in the way.
    pub fn sync_branch_with_default(
        &self,
        branch: &str,
        default: &str,
        scratch: &Path,
    ) -> Result<SyncedBranch, WorktreeError> {
        self.fetch_origin()?;
        let (remote, upstream) = (format!("origin/{branch}"), format!("origin/{default}"));
        if self.succeeds(&["merge-base", "--is-ancestor", &upstream, &remote])? {
            return Ok(SyncedBranch::Current);
        }
        let shown = scratch.to_string_lossy().replace('\\', "/");
        if scratch.exists() {
            drop(self.remove_detached(&shown));
            drop(self.prune());
        }
        self.add_detached(&shown, &remote)?;
        let path = scratch;
        let merged = self.merge_and_push(path, &upstream, branch);
        drop(self.remove_detached(&shown));
        drop(self.prune());
        merged
    }

    fn fallback_identity(&self, path: &Path) -> Vec<String> {
        let mut args = Vec::new();
        for (key, fallback) in [("user.name", FALLBACK_NAME), ("user.email", FALLBACK_EMAIL)] {
            let configured = self
                .output(
                    Command::new("git")
                        .arg("-C")
                        .arg(path)
                        .args(["config", "--get", key]),
                    &format!("git config --get {key}"),
                )
                .is_ok_and(|value| !value.trim().is_empty());
            if !configured {
                args.push("-c".to_owned());
                args.push(format!("{key}={fallback}"));
            }
        }
        args
    }

    fn merge_and_push(
        &self,
        path: &Path,
        upstream: &str,
        branch: &str,
    ) -> Result<SyncedBranch, WorktreeError> {
        let merge = self.output(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(self.fallback_identity(path))
                .args(["merge", "--no-edit", upstream]),
            &format!("git merge --no-edit {upstream}"),
        );
        if let Err(error) = merge {
            let unmerged = self.output(
                Command::new("git").arg("-C").arg(path).args([
                    "diff",
                    "--name-only",
                    "--diff-filter=U",
                ]),
                "git diff --diff-filter=U",
            )?;
            if unmerged.trim().is_empty() {
                return Err(error);
            }
            drop(
                self.output(
                    Command::new("git")
                        .arg("-C")
                        .arg(path)
                        .args(["merge", "--abort"]),
                    "git merge --abort",
                ),
            );
            return Ok(SyncedBranch::Conflict);
        }
        let refspec = format!("HEAD:refs/heads/{branch}");
        self.output(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(["push", "--quiet", "origin", &refspec])
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_SSH_COMMAND", crate::ssh::batch_command_in(self.main())),
            &format!("git push origin {refspec}"),
        )?;
        let head = self.resolve(path, "HEAD")?;
        self.fetch_origin()?;
        Ok(SyncedBranch::Merged(head))
    }
}
