//! Remote branches the epic runner needs: fetching `origin`, the default branch, and creating a branch on `origin` from the
//! default branch (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 2).
//!
//! These are methods of [`Worktrees`], which runs git in the project's main checkout.

use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::worktree::{WorktreeError, Worktrees};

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
    /// a temporary detached worktree under `scratch`, pushed to `<branch>` (never forced) and the worktree removed. A merge
    /// that conflicts is aborted and leaves `origin` as it was.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when the fetch, a git step other than a conflicting merge, or the push fails.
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
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = scratch.join(format!("headwork-epic-sync-{}-{nanos}", std::process::id()));
        let shown = path.to_string_lossy().into_owned();
        self.add_detached(&shown, &remote)?;
        let merged = self.merge_and_push(&path, &upstream, branch);
        drop(self.remove_detached(&shown));
        drop(self.prune());
        merged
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
                .args(["merge", "--no-edit", upstream])
                .envs(IDENTITY),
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

/// The identity of the merge commit headwork makes on an epic branch.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "headwork"),
    ("GIT_AUTHOR_EMAIL", "headwork@users.noreply.github.com"),
    ("GIT_COMMITTER_NAME", "headwork"),
    ("GIT_COMMITTER_EMAIL", "headwork@users.noreply.github.com"),
];
