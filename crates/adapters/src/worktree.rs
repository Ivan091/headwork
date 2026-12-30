//! Task worktrees, made and removed by the project's configured command or by git itself (`builtin`).

pub mod kept;

use crate::branches::{again_while_ref_lost, lost_ref_race};
use crate::spawn::Logged;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use headwork_core::config::{TaskVars, TemplateProblem, WorktreeCommand};
use headwork_core::removal::HALF_REMOVED;

/// Why a worktree command failed.
#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    /// The template names a placeholder a task has no value for.
    #[error("the worktree command template: {0}")]
    Template(#[from] TemplateProblem),
    /// The program did not start.
    #[error("running `{program}`: {source}")]
    Run {
        /// The program.
        program: String,
        /// The OS error.
        #[source]
        source: std::io::Error,
    },
    /// The command ran longer than its timeout and was ended, with whatever it printed by then.
    #[error(
        "`{command}` timed out after {seconds} s and was ended (waiting on a prompt?): {output}"
    )]
    TimedOut {
        /// The command.
        command: String,
        /// The timeout.
        seconds: u64,
        /// What it printed.
        output: String,
    },
    /// The command exited with a failure.
    #[error("`{command}` failed: {output}")]
    Failed {
        /// The command.
        command: String,
        /// What it printed.
        output: String,
    },
    /// Git approved a removal and stopped halfway, and the rest of the folder could not be deleted.
    #[error("{}: {path}: {source}", HALF_REMOVED)]
    HalfRemoved {
        /// The folder.
        path: String,
        /// The OS error.
        #[source]
        source: std::io::Error,
    },
    /// What a kept worktree holds cannot be told, or shows it must stay.
    #[error("{0}")]
    Unsure(String),
}

impl WorktreeError {
    /// Whether git ran and may have deleted part of a folder: it exited with a failure or was ended at its timeout.
    const fn may_stop_halfway(&self) -> bool {
        matches!(self, Self::Failed { .. } | Self::TimedOut { .. })
    }
}

/// What became of a task's branch once its worktree was removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchEnd {
    /// It held no commits beyond the main checkout's `HEAD` or its upstream, and was deleted.
    Deleted,
    /// There was no such branch, for instance because the remove command deleted it.
    Absent,
    /// It holds commits that neither the main checkout's `HEAD` nor its upstream has, so it stays.
    Kept,
}

/// How long one worktree command may run before it is ended: a script waiting on a prompt fails instead of hanging.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

/// Runs worktree commands for one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktrees {
    shell: PathBuf,
    main: PathBuf,
    timeout: Duration,
    ssh: OnceLock<String>,
}

impl Worktrees {
    /// Commands run in `main` with no input and at most [`COMMAND_TIMEOUT`] each; templates run through `shell -c`.
    #[must_use]
    pub fn new(shell: impl Into<PathBuf>, main: impl Into<PathBuf>) -> Self {
        Self {
            shell: shell.into(),
            main: main.into(),
            timeout: COMMAND_TIMEOUT,
            ssh: OnceLock::new(),
        }
    }

    /// The same, with another timeout per command.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Makes the task's worktree: `git worktree add -b <branch> <worktree>` for `builtin`, else the template.
    ///
    /// A `builtin` worktree tries a new branch first. When git refuses because the branch exists, the worktree reuses a branch
    /// an earlier task left when it is empty (no commits beyond the main checkout's `HEAD` or its upstream): it is reset to
    /// `HEAD` with `-B`. A branch with commits of its own is never reset; git refuses to make the worktree then.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when the template is bad or the command fails.
    pub fn create(
        &self,
        command: &WorktreeCommand,
        vars: &TaskVars<'_>,
    ) -> Result<(), WorktreeError> {
        match command {
            WorktreeCommand::Builtin => {
                let add = |flag| vec!["worktree", "add", flag, vars.branch, vars.worktree];
                match self.git(&add("-b")) {
                    Err(refused @ WorktreeError::Failed { .. }) => {
                        if self.branch_exists(vars.branch)? && self.branch_is_empty(vars.branch)? {
                            self.git(&["worktree", "prune"])?;
                            self.git(&add("-B"))
                        } else {
                            Err(refused)
                        }
                    }
                    other => other,
                }
            }
            WorktreeCommand::Command(template) => self.script(&vars.expand(template)?),
        }
    }

    /// The main checkout the commands run in.
    #[must_use]
    pub fn main(&self) -> &Path {
        &self.main
    }

    /// Deletes `branch` when it holds no commits beyond the main checkout's `HEAD` or that branch's upstream, so its
    /// slug can be used again; a branch with work of its own is kept. A merged pull request lands on the remote first,
    /// and the main checkout follows only when someone pulls, so the upstream counts as much as `HEAD`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails, for instance because the branch is still checked out somewhere.
    pub fn delete_empty_branch(&self, branch: &str) -> Result<BranchEnd, WorktreeError> {
        if !self.branch_exists(branch)? {
            return Ok(BranchEnd::Absent);
        }
        if !self.branch_is_empty(branch)? {
            return Ok(BranchEnd::Kept);
        }
        if self.git(&["branch", "-D", branch]).is_err() {
            self.git(&["worktree", "prune"])?;
            self.git(&["branch", "-D", branch])?;
        }
        Ok(BranchEnd::Deleted)
    }

    /// The branch checked out in the worktree at `dir`, none when its `HEAD` is detached.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot read it.
    pub fn current_branch(&self, dir: &Path) -> Result<Option<String>, WorktreeError> {
        if let Some(head) = crate::gitfiles::dirs(dir).and_then(|dirs| dirs.head()) {
            return Ok(match head {
                crate::gitfiles::Head::Branch(branch) => Some(branch),
                crate::gitfiles::Head::Detached(_) => None,
            });
        }
        let output = self.output(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["branch", "--show-current"]),
            "git branch --show-current",
        )?;
        let name = output.trim();
        Ok((!name.is_empty()).then(|| name.to_owned()))
    }

    /// Removes the worktree at `path` with plain `git worktree remove`, which refuses one that holds changes.
    /// Returns whether it went.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run or times out, or [`WorktreeError::HalfRemoved`] when the folder is
    /// left half deleted.
    pub fn remove_plain(&self, path: &str) -> Result<bool, WorktreeError> {
        match self.git_remove(path, Force::No) {
            Ok(()) => Ok(true),
            Err(WorktreeError::Failed { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Whether the main checkout's repository has a local branch named `branch`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run.
    pub fn branch_exists(&self, branch: &str) -> Result<bool, WorktreeError> {
        let reference = format!("refs/heads/{branch}");
        self.succeeds(&["rev-parse", "--verify", "--quiet", &reference])
    }

    /// Tags `revision` as `name` so work a kept worktree holds stays reachable. A tag of that name on another commit is
    /// never moved: the new one gets the first seven characters of the commit appended. Returns the tag it made or
    /// found.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run or refuses the tag.
    pub fn backup_tag(&self, name: &str, revision: &str) -> Result<String, WorktreeError> {
        let commit = self.output(
            Command::new("git").args(["rev-parse", "--verify", &format!("{revision}^{{commit}}")]),
            "git rev-parse",
        )?;
        let commit = commit.trim();
        let existing = self.output(
            Command::new("git").args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/tags/{name}^{{commit}}"),
            ]),
            "git rev-parse tag",
        );
        let tag = match existing {
            Ok(found) if found.trim() == commit => return Ok(name.to_owned()),
            Ok(_) => format!("{name}-{}", commit.chars().take(7).collect::<String>()),
            Err(_) => name.to_owned(),
        };
        if self.succeeds(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/tags/{tag}"),
        ])? {
            return Ok(tag);
        }
        self.git(&["tag", &tag, commit])?;
        Ok(tag)
    }

    fn branch_is_empty(&self, branch: &str) -> Result<bool, WorktreeError> {
        self.contains(branch)
    }

    /// Whether the main checkout's `HEAD`, or the upstream of the branch it has checked out, contains `revision`.
    fn contains(&self, revision: &str) -> Result<bool, WorktreeError> {
        if self.succeeds(&["merge-base", "--is-ancestor", revision, "HEAD"])? {
            return Ok(true);
        }
        self.succeeds(&["merge-base", "--is-ancestor", revision, "@{upstream}"])
    }

    /// Fetches the remote the main checkout's branch tracks, so a pull request merged since the last fetch counts as
    /// landed. Returns `false`, fetching nothing, when that branch tracks no remote. The fetch never prompts: ssh runs
    /// in batch mode with the user's own ssh program ([`crate::ssh::batch_command_in`]). A fetch that lost a ref to
    /// another fetch of the repository ([`lost_ref_race`]) is run again.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails or times out, for instance without network.
    pub fn fetch_upstream(&self) -> Result<bool, WorktreeError> {
        let head = match crate::gitfiles::dirs(&self.main).and_then(|dirs| dirs.head()) {
            Some(crate::gitfiles::Head::Branch(branch)) => format!("refs/heads/{branch}"),
            Some(crate::gitfiles::Head::Detached(_)) => return Ok(false),
            None => match self.output(
                Command::new("git").args(["symbolic-ref", "-q", "HEAD"]),
                "git symbolic-ref HEAD",
            ) {
                Ok(head) => head,
                Err(_) => return Ok(false),
            },
        };
        let remote = self.output(
            Command::new("git").args([
                "for-each-ref",
                "--format=%(upstream:remotename)",
                head.trim(),
            ]),
            "git for-each-ref",
        )?;
        let remote = remote.trim();
        if remote.is_empty() {
            return Ok(false);
        }
        let shown = format!("git fetch --quiet {remote}");
        again_while_ref_lost(
            || {
                self.output(
                    Command::new("git")
                        .args(["fetch", "--quiet", remote])
                        .env("GIT_TERMINAL_PROMPT", "0")
                        .env("GIT_SSH_COMMAND", self.ssh_command()),
                    &shown,
                )
            },
            |ran| matches!(ran, Err(WorktreeError::Failed { output, .. }) if lost_ref_race(output)),
        )?;
        Ok(true)
    }

    pub(crate) fn ssh_command(&self) -> String {
        self.ssh
            .get_or_init(|| crate::ssh::batch_command_in(&self.main))
            .clone()
    }

    pub(crate) fn succeeds(&self, args: &[&str]) -> Result<bool, WorktreeError> {
        let shown = format!("git {}", args.join(" "));
        match self.output(Command::new("git").args(args), &shown) {
            Ok(_) => Ok(true),
            Err(WorktreeError::Failed { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Removes the task's worktree: `git worktree remove <worktree>` for `builtin`, which refuses a dirty one, else
    /// the template.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when the template is bad or the command fails.
    pub fn remove(
        &self,
        command: &WorktreeCommand,
        vars: &TaskVars<'_>,
    ) -> Result<(), WorktreeError> {
        match command {
            WorktreeCommand::Builtin => self.git_remove(vars.worktree, Force::No),
            WorktreeCommand::Command(template) => self.script(&vars.expand(template)?),
        }
    }

    /// Removes the task's worktree with `git worktree remove`, without force, when it holds no work: its branch has no
    /// commits beyond the main checkout's `HEAD` or its upstream, and git refuses a worktree with changes or untracked files. Returns
    /// whether it was removed. This is the fallback for a remove script that keeps worktrees it cannot see merged,
    /// which a task that never started also is.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run or times out, or [`WorktreeError::HalfRemoved`] when the folder is
    /// left half deleted.
    pub fn remove_if_pristine(&self, vars: &TaskVars<'_>) -> Result<bool, WorktreeError> {
        if !self.branch_exists(vars.branch)? || !self.branch_is_empty(vars.branch)? {
            return Ok(false);
        }
        match self.git_remove(vars.worktree, Force::No) {
            Ok(()) => Ok(true),
            Err(WorktreeError::Failed { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Removes the task's worktree even when it holds changes: `git worktree remove --force` for `builtin`, else the
    /// template, which decides for itself.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when the template is bad or the command fails.
    pub fn remove_forced(
        &self,
        command: &WorktreeCommand,
        vars: &TaskVars<'_>,
    ) -> Result<(), WorktreeError> {
        match command {
            WorktreeCommand::Builtin => self.git_remove(vars.worktree, Force::Yes),
            WorktreeCommand::Command(template) => self.script(&vars.expand(template)?),
        }
    }

    /// The worktrees git knows for the main checkout, with their branches.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn list(&self) -> Result<Vec<(PathBuf, Option<String>)>, WorktreeError> {
        let output = self.output(
            Command::new("git").args(["worktree", "list", "--porcelain"]),
            "git worktree list",
        )?;
        Ok(parse_porcelain(&output))
    }

    /// The worktrees git knows for the main checkout, with their branches and locks, the main checkout first.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn entries(&self) -> Result<Vec<WorktreeEntry>, WorktreeError> {
        let output = self.output(
            Command::new("git").args(["worktree", "list", "--porcelain"]),
            "git worktree list",
        )?;
        Ok(parse_entries(&output))
    }

    /// Whether the worktree at `path` holds uncommitted changes or untracked files.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot read it.
    pub fn is_dirty(&self, path: &Path) -> Result<bool, WorktreeError> {
        let output = self.output(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(["status", "--porcelain"]),
            "git status --porcelain",
        )?;
        Ok(!output.trim().is_empty())
    }

    /// Whether the main checkout's `HEAD`, or the upstream of its branch, contains `revision`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot run.
    pub fn is_merged(&self, revision: &str) -> Result<bool, WorktreeError> {
        self.contains(revision)
    }

    /// Whether every commit `branch` holds beyond the main checkout's `HEAD` has a commit of the same subject in
    /// `HEAD`, as a squash merge or a re-applied commit leaves it.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn is_superseded(&self, branch: &str) -> Result<bool, WorktreeError> {
        let range = format!("HEAD..{branch}");
        let own = self.output(
            Command::new("git").args(["log", "--format=%s", &range]),
            "git log HEAD..<branch>",
        )?;
        let own: Vec<&str> = own.lines().filter(|line| !line.trim().is_empty()).collect();
        if own.is_empty() {
            return Ok(true);
        }
        let landed = self.output(
            Command::new("git").args(["log", "--format=%s", "HEAD"]),
            "git log HEAD",
        )?;
        let landed: std::collections::HashSet<&str> = landed.lines().collect();
        Ok(own.iter().all(|subject| landed.contains(subject)))
    }

    /// Whether `branch` tracks a remote branch that no longer exists.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn upstream_gone(&self, branch: &str) -> Result<bool, WorktreeError> {
        let reference = format!("refs/heads/{branch}");
        let output = self.output(
            Command::new("git").args(["for-each-ref", "--format=%(upstream:track)", &reference]),
            "git for-each-ref",
        )?;
        Ok(output.trim() == "[gone]")
    }

    /// Unlocks the worktree at `path`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn unlock(&self, path: &str) -> Result<(), WorktreeError> {
        self.git(&["worktree", "unlock", path])
    }

    /// Removes the worktree at `path` without force: git refuses one with changes or untracked files.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git refuses or fails.
    pub fn remove_path(&self, path: &str) -> Result<(), WorktreeError> {
        self.git_remove(path, Force::No)
    }

    /// Makes a detached worktree at `path` on `revision`, with no branch: the read-only checkout a review reads.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git refuses or fails.
    pub fn add_detached(&self, path: &str, revision: &str) -> Result<(), WorktreeError> {
        self.git(&["worktree", "add", "--detach", path, revision])
    }

    /// Removes the detached worktree at `path`, changes and all: a review's checkout holds nothing of its own.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git refuses or fails.
    pub fn remove_detached(&self, path: &str) -> Result<(), WorktreeError> {
        self.git_remove(path, Force::Yes)
    }

    /// Moves the detached worktree at `path` to `revision`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git refuses or fails.
    pub fn move_detached(&self, path: &str, revision: &str) -> Result<(), WorktreeError> {
        self.git(&["-C", path, "checkout", "--detach", revision])
    }

    /// The commit `revision` names in the repository at `dir`, in full.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git cannot resolve it.
    pub fn resolve(&self, dir: &Path, revision: &str) -> Result<String, WorktreeError> {
        let output = self.output(
            Command::new("git").arg("-C").arg(dir).args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{revision}^{{commit}}"),
            ]),
            "git rev-parse",
        )?;
        Ok(output.trim().to_owned())
    }

    /// The merge base of two revisions in the repository at `dir`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git finds none or fails.
    pub fn merge_base(&self, dir: &Path, one: &str, other: &str) -> Result<String, WorktreeError> {
        let output = self.output(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["merge-base", one, other]),
            "git merge-base",
        )?;
        Ok(output.trim().to_owned())
    }

    /// The commit `branch` was created at, read from the oldest entry of its reflog; none when that entry is not the
    /// branch's creation (the reflog is gone or was trimmed) or git cannot read it.
    #[must_use]
    pub fn branch_start(&self, dir: &Path, branch: &str) -> Option<String> {
        let output = self
            .output(
                Command::new("git").arg("-C").arg(dir).args([
                    "reflog",
                    "show",
                    "--format=%H %gs",
                    &format!("refs/heads/{branch}"),
                ]),
                "git reflog show",
            )
            .ok()?;
        let oldest = output
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())?;
        let (sha, subject) = oldest.split_once(' ')?;
        subject
            .starts_with("branch: Created")
            .then(|| sha.to_owned())
    }

    /// Whether `ancestor` is an ancestor of `descendant` (or the same commit) in the repository at `dir`.
    #[must_use]
    pub fn is_ancestor(&self, dir: &Path, ancestor: &str, descendant: &str) -> bool {
        self.output(
            Command::new("git").arg("-C").arg(dir).args([
                "merge-base",
                "--is-ancestor",
                ancestor,
                descendant,
            ]),
            "git merge-base --is-ancestor",
        )
        .is_ok()
    }

    /// The merge commit that brought `rev` into `into`: the oldest first-parent commit of `into` that contains `rev` as
    /// its second parent's history. None when `rev` is not in `into`, or got there by a fast-forward.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn first_parent_merge_of(
        &self,
        dir: &Path,
        rev: &str,
        into: &str,
    ) -> Result<Option<String>, WorktreeError> {
        let output = self.output(
            Command::new("git").arg("-C").arg(dir).args([
                "rev-list",
                "--first-parent",
                "--ancestry-path",
                &format!("{rev}..{into}"),
            ]),
            "git rev-list",
        )?;
        let Some(oldest) = output.lines().map(str::trim).rfind(|line| !line.is_empty()) else {
            return Ok(None);
        };
        let Ok(second) = self.resolve(dir, &format!("{oldest}^2")) else {
            return Ok(None);
        };
        let shared = self.merge_base(dir, rev, &second)?;
        let head = self.resolve(dir, rev)?;
        Ok((shared == head).then(|| oldest.to_owned()))
    }

    /// The files that differ between two revisions in the repository at `dir`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn changed_files(
        &self,
        dir: &Path,
        base: &str,
        head: &str,
    ) -> Result<Vec<String>, WorktreeError> {
        let output = self.output(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["diff", "--name-only", base, head]),
            "git diff --name-only",
        )?;
        Ok(output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Forgets the worktrees whose folder is gone.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn prune(&self) -> Result<(), WorktreeError> {
        self.git(&["worktree", "prune"])
    }

    /// Deletes `branch` when the main checkout's `HEAD` or its upstream contains it ([`Self::is_merged`]); refuses
    /// any other. `git branch -d` would refuse a branch only the upstream contains, so the check is made here.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when the branch is not contained, or git refuses or fails.
    pub fn delete_merged_branch(&self, branch: &str) -> Result<(), WorktreeError> {
        if !self.contains(branch)? {
            return Err(WorktreeError::Failed {
                command: format!("git branch -D {branch}"),
                output: "neither the main checkout nor its upstream contains it".to_owned(),
            });
        }
        self.git(&["branch", "-D", branch])
    }

    /// Runs plain `git gc` in the main checkout, with git's default prune window, and with no timeout of its own.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn gc(&self) -> Result<(), WorktreeError> {
        let shown = "git gc";
        let output = Command::new("git")
            .args(["gc", "--quiet"])
            .current_dir(&self.main)
            .stdin(Stdio::null())
            .output_logged()
            .map_err(|source| WorktreeError::Run {
                program: "git".to_owned(),
                source,
            })?;
        if output.status.success() {
            return Ok(());
        }
        Err(WorktreeError::Failed {
            command: shown.to_owned(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stderr).trim(),
                String::from_utf8_lossy(&output.stdout).trim()
            ),
        })
    }

    /// Whether git counts `path` as a worktree of the main checkout, after forgetting the ones whose folder is gone.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails.
    pub fn is_registered(&self, path: &Path) -> Result<bool, WorktreeError> {
        self.git(&["worktree", "prune"])?;
        Ok(self
            .list()?
            .iter()
            .any(|(listed, _)| same_path(listed, path)))
    }

    /// Runs `git worktree remove` and finishes a deletion git had approved and left halfway: git listed the worktree
    /// just before the call and no longer lists it after the failure. Any other failure deletes nothing, since a refusal
    /// of a worktree git never listed (another repository's, or one without its `.git` file) checked no files.
    fn git_remove(&self, path: &str, force: Force) -> Result<(), WorktreeError> {
        let listed = self.is_registered(Path::new(path))?;
        let removed = match force {
            Force::No => self.git(&["worktree", "remove", path]),
            Force::Yes => self.git(&["worktree", "remove", "--force", path]),
        };
        match removed {
            Err(stopped) if stopped.may_stop_halfway() => {
                if listed && matches!(self.is_registered(Path::new(path)), Ok(false)) {
                    delete_rest(path)
                } else {
                    Err(stopped)
                }
            }
            other => other,
        }
    }

    fn git(&self, args: &[&str]) -> Result<(), WorktreeError> {
        let shown = format!("git {}", args.join(" "));
        self.output(Command::new("git").args(args), &shown)
            .map(drop)
    }

    fn script(&self, line: &str) -> Result<(), WorktreeError> {
        self.output(Command::new(&self.shell).args(["-c", line]), line)
            .map(drop)
    }

    pub(crate) fn output(
        &self,
        command: &mut Command,
        shown: &str,
    ) -> Result<String, WorktreeError> {
        let finished = self.finished(command, shown, Stdio::null())?;
        if finished.status.success() {
            Ok(finished.stdout.unwrap_or_default())
        } else {
            Err(finished.failed(shown))
        }
    }

    /// Runs `command` in the main checkout with `input` to its end, whatever its exit code.
    fn finished(
        &self,
        command: &mut Command,
        shown: &str,
        input: Stdio,
    ) -> Result<Finished, WorktreeError> {
        let program = command.get_program().to_string_lossy().into_owned();
        let run_error = |source| WorktreeError::Run {
            program: program.clone(),
            source,
        };
        let mut child = command
            .current_dir(&self.main)
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_logged()
            .map_err(run_error)?;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(run_error)? {
                break Some(status);
            }
            if started.elapsed() >= self.timeout {
                drop(crate::proc::kill_tree(child.id()));
                drop(child.kill());
                drop(child.wait());
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let grace = Duration::from_secs(2);
        let finished = |status| Finished {
            status,
            stdout: stdout.recv_timeout(grace).ok(),
            stderr: stderr.recv_timeout(grace).unwrap_or_default(),
        };
        if let Some(status) = status {
            return Ok(finished(status));
        }
        Err(WorktreeError::TimedOut {
            command: shown.to_owned(),
            seconds: self.timeout.as_secs(),
            output: finished(ExitStatus::default()).printed(),
        })
    }
}

/// A command that ran to its end.
#[derive(Debug)]
struct Finished {
    status: ExitStatus,
    /// What it printed; none when something still held the pipe, so the text may be cut.
    stdout: Option<String>,
    stderr: String,
}

impl Finished {
    fn printed(&self) -> String {
        format!(
            "{}{}",
            self.stderr.trim(),
            self.stdout.as_deref().unwrap_or_default().trim()
        )
    }

    fn failed(&self, shown: &str) -> WorktreeError {
        WorktreeError::Failed {
            command: shown.to_owned(),
            output: self.printed(),
        }
    }

    /// The whole output of a success; unlike [`Worktrees::output`], a cut one is an error.
    fn whole(self, shown: &str) -> Result<String, WorktreeError> {
        self.whole_or(0, shown)
    }

    /// The same, with `code` counting as a success too.
    fn whole_or(self, code: i32, shown: &str) -> Result<String, WorktreeError> {
        if !self.status.success() && self.status.code() != Some(code) {
            return Err(self.failed(shown));
        }
        self.stdout
            .ok_or_else(|| WorktreeError::Unsure(format!("`{shown}` did not finish its answer")))
    }
}

/// Whether `git worktree remove` takes a worktree that holds changes.
#[derive(Debug, Clone, Copy)]
enum Force {
    No,
    Yes,
}

/// Deletes what `git worktree remove` left when it stopped halfway, [`retried`], never following links or junctions.
/// Only for a removal git had approved.
///
/// # Errors
///
/// Returns [`WorktreeError::HalfRemoved`] when the rest cannot be deleted.
pub fn delete_rest(path: &str) -> Result<(), WorktreeError> {
    retried(|| std::fs::remove_dir_all(path)).map_err(|source| WorktreeError::HalfRemoved {
        path: path.to_owned(),
        source,
    })
}

const DELETE_TRIES: u32 = 5;

/// Runs a deletion, retrying with a doubling wait while something briefly holds a file (a scanner, a shell that is
/// leaving); what is already gone counts as deleted.
///
/// # Errors
///
/// Returns the last error when every try failed.
pub fn retried(delete: impl Fn() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut wait = Duration::from_millis(100);
    let mut tries = 1;
    loop {
        match delete() {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if tries >= DELETE_TRIES => return Err(error),
            Err(_) => {
                std::thread::sleep(wait);
                wait *= 2;
                tries += 1;
            }
        }
    }
}

/// Reads a child's pipe to its end on a thread of its own, so a full pipe never blocks the child, and hands the text
/// over when the pipe closes.
fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (send, receive) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            drop(pipe.read_to_end(&mut bytes));
            drop(send.send(String::from_utf8_lossy(&bytes).into_owned()));
        });
    }
    receive
}

/// Parses `git worktree list --porcelain` into paths and branch names.
#[must_use]
pub fn parse_porcelain(text: &str) -> Vec<(PathBuf, Option<String>)> {
    let mut out = Vec::new();
    let mut current: Option<(PathBuf, Option<String>)> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            out.extend(current.take());
            current = Some((PathBuf::from(path), None));
        } else if let (Some(branch), Some((_, slot))) =
            (line.strip_prefix("branch "), current.as_mut())
        {
            *slot = Some(branch.trim_start_matches("refs/heads/").to_owned());
        }
    }
    out.extend(current);
    out
}

/// One worktree as `git worktree list --porcelain` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    /// The folder.
    pub path: PathBuf,
    /// The branch checked out; absent when detached.
    pub branch: Option<String>,
    /// The commit checked out.
    pub head: Option<String>,
    /// The lock's reason, when locked (empty for a lock without one).
    pub locked: Option<String>,
    /// Git found its folder gone.
    pub prunable: bool,
}

/// Parses `git worktree list --porcelain` into entries.
#[must_use]
pub fn parse_entries(text: &str) -> Vec<WorktreeEntry> {
    let mut out = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            out.extend(current.take());
            current = Some(WorktreeEntry {
                path: PathBuf::from(path),
                branch: None,
                head: None,
                locked: None,
                prunable: false,
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if let Some(branch) = line.strip_prefix("branch ") {
            entry.branch = Some(branch.trim_start_matches("refs/heads/").to_owned());
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = Some(head.to_owned());
        } else if line == "locked" {
            entry.locked = Some(String::new());
        } else if let Some(reason) = line.strip_prefix("locked ") {
            entry.locked = Some(reason.to_owned());
        } else if line == "prunable" || line.starts_with("prunable ") {
            entry.prunable = true;
        }
    }
    out.extend(current);
    out
}

/// Whether two paths name the same folder, ignoring case and separators, as Windows does.
///
/// When both exist they are compared in canonical form, so a short `RUNNER~1` name matches its long name.
#[must_use]
pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let text = p.to_string_lossy().replace('\\', "/");
        text.trim_start_matches("//?/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    if norm(a) == norm(b) {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => norm(&a) == norm(&b),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_git_that_ran_may_have_stopped_halfway() {
        let table = [
            (
                WorktreeError::Failed {
                    command: String::new(),
                    output: String::new(),
                },
                true,
            ),
            (
                WorktreeError::TimedOut {
                    command: String::new(),
                    seconds: 1,
                    output: String::new(),
                },
                true,
            ),
            (
                WorktreeError::Run {
                    program: String::new(),
                    source: std::io::Error::other("no git"),
                },
                false,
            ),
        ];
        for (error, expected) in table {
            assert_eq!(error.may_stop_halfway(), expected, "{error}");
        }
    }
}
