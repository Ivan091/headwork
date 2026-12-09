//! The files a branch adds against its base, for the tick's one-store-migration-per-epic check.

use crate::spawn::Logged;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::shell::default_shell;
use crate::worktree::Worktrees;

/// Which files a worktree's branch adds.
pub trait BranchDiff: fmt::Debug {
    /// Fetches `origin` in the main checkout `main`, once for all the worktrees of its project: the fetch never prompts and
    /// has a timeout.
    ///
    /// # Errors
    ///
    /// Returns the failure to run git, its own error, or the timeout.
    fn fetch(&self, main: &Path) -> io::Result<()>;

    /// The files under `folder` that the branch checked out in `worktree` adds against `origin/<base>` as last fetched.
    /// It only reads.
    ///
    /// # Errors
    ///
    /// Returns the failure to run git, or git's own error.
    fn added_files(&self, worktree: &Path, base: &str, folder: &str) -> io::Result<Vec<String>>;

    /// The files under `folder` that `origin/<branch>` adds against `origin/<default branch>` as last fetched, read in the
    /// main checkout `main`, filtered as [`BranchDiff::added_files`] is. It only reads.
    ///
    /// # Errors
    ///
    /// Returns the failure to run git, or git's own error.
    fn branch_added_files(
        &self,
        main: &Path,
        branch: &str,
        folder: &str,
    ) -> io::Result<Vec<String>>;
}

/// Git on the machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemBranchDiff;

fn git(worktree: &Path, args: &[&str]) -> io::Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(args)
        .stdin(Stdio::null())
        .output_logged()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl BranchDiff for SystemBranchDiff {
    fn fetch(&self, main: &Path) -> io::Result<()> {
        Worktrees::new(default_shell(), main)
            .fetch_origin()
            .map_err(|error| io::Error::other(error.to_string()))
    }

    fn added_files(&self, worktree: &Path, base: &str, folder: &str) -> io::Result<Vec<String>> {
        added_between(worktree, &format!("origin/{base}...HEAD"), folder)
    }

    fn branch_added_files(
        &self,
        main: &Path,
        branch: &str,
        folder: &str,
    ) -> io::Result<Vec<String>> {
        let default = Worktrees::new(default_shell(), main)
            .default_branch()
            .map_err(|error| io::Error::other(error.to_string()))?;
        added_between(main, &format!("origin/{default}...origin/{branch}"), folder)
    }
}

fn added_between(dir: &Path, range: &str, folder: &str) -> io::Result<Vec<String>> {
    let out = git(
        dir,
        &[
            "diff",
            "--name-only",
            "--diff-filter=A",
            range,
            "--",
            folder,
        ],
    )?;
    let on_default = default_branch_files(dir, folder)?;
    Ok(out
        .lines()
        .filter(|file| !on_default.contains(*file))
        .map(str::to_owned)
        .collect())
}

/// The files under `folder` that `origin/<default branch>` has, as last fetched: a file a branch took from the default
/// branch (a merge of it) is not one the branch adds.
///
/// # Errors
///
/// Fails when the default branch cannot be found or its files cannot be read, so the caller never counts a file the
/// default branch has as added.
fn default_branch_files(worktree: &Path, folder: &str) -> io::Result<BTreeSet<String>> {
    let default = Worktrees::new(default_shell(), worktree)
        .default_branch()
        .map_err(|error| io::Error::other(error.to_string()))?;
    let revision = format!("origin/{default}");
    git(
        worktree,
        &["ls-tree", "-r", "--name-only", &revision, "--", folder],
    )
    .map(|out| out.lines().map(str::to_owned).collect())
}

/// Added files in memory: a worktree maps to what it adds, or to an error.
#[derive(Debug, Default)]
pub struct FakeBranchDiff {
    added: RefCell<BTreeMap<PathBuf, Result<Vec<String>, String>>>,
    fetched: RefCell<Vec<PathBuf>>,
    fetch_failure: RefCell<Option<String>>,
    branches: RefCell<BTreeMap<String, Result<Vec<String>, String>>>,
    on_fetch: RefCell<Vec<(String, Vec<String>)>>,
}

impl FakeBranchDiff {
    /// A fake that reports nothing added until told.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the files `worktree`'s branch adds.
    pub fn add(&self, worktree: &Path, files: &[&str]) {
        self.added.borrow_mut().insert(
            worktree.to_path_buf(),
            Ok(files.iter().map(|file| (*file).to_owned()).collect()),
        );
    }

    /// Sets the files `origin/<branch>` adds against its base.
    pub fn add_branch(&self, branch: &str, files: &[&str]) {
        self.branches.borrow_mut().insert(
            branch.to_owned(),
            Ok(files.iter().map(|file| (*file).to_owned()).collect()),
        );
    }

    /// Queues the files `origin/<branch>` adds once the next fetch has run, as a push that lands on `origin` meanwhile; until
    /// then reads return what they did.
    pub fn add_branch_on_fetch(&self, branch: &str, files: &[&str]) {
        self.on_fetch.borrow_mut().push((
            branch.to_owned(),
            files.iter().map(|file| (*file).to_owned()).collect(),
        ));
    }

    /// Makes the read of `origin/<branch>` fail with `message`.
    pub fn fail_branch(&self, branch: &str, message: &str) {
        self.branches
            .borrow_mut()
            .insert(branch.to_owned(), Err(message.to_owned()));
    }

    /// Makes every fetch fail with `message`.
    pub fn fail_fetch(&self, message: &str) {
        *self.fetch_failure.borrow_mut() = Some(message.to_owned());
    }

    /// The main checkouts fetched so far, in order.
    #[must_use]
    pub fn fetched(&self) -> Vec<PathBuf> {
        self.fetched.borrow().clone()
    }

    /// Makes the read of `worktree` fail with `message`.
    pub fn fail(&self, worktree: &Path, message: &str) {
        self.added
            .borrow_mut()
            .insert(worktree.to_path_buf(), Err(message.to_owned()));
    }
}

impl BranchDiff for FakeBranchDiff {
    fn fetch(&self, main: &Path) -> io::Result<()> {
        self.fetched.borrow_mut().push(main.to_path_buf());
        for (branch, files) in self.on_fetch.borrow_mut().drain(..) {
            self.branches.borrow_mut().insert(branch, Ok(files));
        }
        self.fetch_failure
            .borrow()
            .as_ref()
            .map_or(Ok(()), |message| Err(io::Error::other(message.clone())))
    }

    fn added_files(&self, worktree: &Path, _base: &str, folder: &str) -> io::Result<Vec<String>> {
        match self.added.borrow().get(worktree) {
            Some(Ok(files)) => Ok(files
                .iter()
                .filter(|file| file.starts_with(folder))
                .cloned()
                .collect()),
            Some(Err(message)) => Err(io::Error::other(message.clone())),
            None => Ok(Vec::new()),
        }
    }

    fn branch_added_files(
        &self,
        _main: &Path,
        branch: &str,
        folder: &str,
    ) -> io::Result<Vec<String>> {
        match self.branches.borrow().get(branch) {
            Some(Ok(files)) => Ok(files
                .iter()
                .filter(|file| file.starts_with(folder))
                .cloned()
                .collect()),
            Some(Err(message)) => Err(io::Error::other(message.clone())),
            None => Ok(Vec::new()),
        }
    }
}
