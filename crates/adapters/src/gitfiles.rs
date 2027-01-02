//! Reads of a repository's own files (`HEAD`, `config`, loose refs, `packed-refs`) in place of short-lived `git` processes.
//!
//! Each read answers `None` when the layout is not one it understands (`GIT_DIR` set, reftable, a missing file), so a
//! caller falls back to the git call it replaces. A linked worktree is followed through its `.git` file: its `HEAD` is in
//! its own git folder, everything else in the common one.

use std::path::{Path, PathBuf};

/// The git folders of a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDirs {
    /// Holds this checkout's `HEAD`.
    pub git_dir: PathBuf,
    /// Holds `config`, `refs` and `packed-refs`; the same as `git_dir` except in a linked worktree.
    pub common: PathBuf,
}

/// Where the repository files of the checkout at `dir` are, or `None` when they cannot be read plainly.
#[must_use]
pub fn dirs(dir: &Path) -> Option<GitDirs> {
    if std::env::var_os("GIT_DIR").is_some() {
        return None;
    }
    let dot = dir.join(".git");
    let git_dir = if dot.is_dir() {
        dot
    } else {
        let text = std::fs::read_to_string(&dot).ok()?;
        let target = text.trim().strip_prefix("gitdir:")?.trim();
        let target = Path::new(target);
        if target.is_absolute() {
            target.to_path_buf()
        } else {
            dir.join(target)
        }
    };
    let common = std::fs::read_to_string(git_dir.join("commondir")).map_or_else(
        |_| git_dir.clone(),
        |text| {
            let path = Path::new(text.trim());
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                git_dir.join(path)
            }
        },
    );
    if std::fs::read_to_string(common.join("config"))
        .ok()?
        .lines()
        .any(|line| line.trim().to_ascii_lowercase().starts_with("refstorage"))
    {
        return None;
    }
    Some(GitDirs { git_dir, common })
}

/// The branch a stopped rebase returns to, in the checkout `dir` lies in; `None` when there is none or it cannot be read.
#[must_use]
pub fn rebasing(dir: &Path) -> Option<String> {
    let checkout = dir
        .ancestors()
        .find(|folder| folder.join(".git").exists())?;
    dirs(checkout)?.rebasing()
}

/// The files do not settle the question: ask git.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NeedsGit;

/// What `HEAD` holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// A branch, by short name.
    Branch(String),
    /// A commit, the `HEAD` of a detached checkout.
    Detached(String),
}

impl GitDirs {
    /// What `HEAD` holds.
    #[must_use]
    pub fn head(&self) -> Option<Head> {
        let text = std::fs::read_to_string(self.git_dir.join("HEAD")).ok()?;
        let text = text.trim();
        if let Some(target) = text.strip_prefix("ref:") {
            let branch = target.trim().strip_prefix("refs/heads/")?;
            return (!branch.is_empty() && branch != ".invalid")
                .then(|| Head::Branch(branch.to_owned()));
        }
        (text.len() >= 40 && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| Head::Detached(text.to_owned()))
    }

    /// The branch a stopped rebase of this checkout returns to.
    #[must_use]
    pub fn rebasing(&self) -> Option<String> {
        ["rebase-merge", "rebase-apply"].iter().find_map(|state| {
            let text = std::fs::read_to_string(self.git_dir.join(state).join("head-name")).ok()?;
            text.trim().strip_prefix("refs/heads/").map(str::to_owned)
        })
    }

    /// The branch `git rev-parse --abbrev-ref HEAD` names: the checked-out branch when it has commits, `HEAD` when
    /// detached; `None` for an unborn branch, which git reports as an error.
    #[must_use]
    pub fn abbrev_head(&self) -> Option<String> {
        match self.head()? {
            Head::Branch(branch) => self
                .ref_sha(&format!("refs/heads/{branch}"))
                .map(|_| branch),
            Head::Detached(_) => Some("HEAD".to_owned()),
        }
    }

    /// The commit `reference` (a full name such as `refs/remotes/origin/main`) points at, following a loose symbolic ref.
    #[must_use]
    pub fn ref_sha(&self, reference: &str) -> Option<String> {
        if let Ok(text) = std::fs::read_to_string(self.common.join(reference)) {
            let text = text.trim();
            return text.strip_prefix("ref:").map_or_else(
                || (!text.is_empty()).then(|| text.to_owned()),
                |target| self.ref_sha(target.trim()),
            );
        }
        let packed = std::fs::read_to_string(self.common.join("packed-refs")).ok()?;
        packed.lines().find_map(|line| {
            let (sha, name) = line.split_once(' ')?;
            (name == reference && !line.starts_with(['#', '^'])).then(|| sha.to_owned())
        })
    }

    /// The target of a loose symbolic ref such as `refs/remotes/origin/HEAD`, as a full ref name.
    #[must_use]
    pub fn symbolic_target(&self, reference: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.common.join(reference)).ok()?;
        text.trim()
            .strip_prefix("ref:")
            .map(|target| target.trim().to_owned())
    }

    /// The URL of the remote `name`, `None` when the config names none.
    ///
    /// # Errors
    ///
    /// Returns [`NeedsGit`] when the answer would need git.
    pub fn remote_url(&self, name: &str) -> Result<Option<String>, NeedsGit> {
        Ok(self
            .remotes()?
            .into_iter()
            .find(|(remote, _)| remote == name)
            .map(|(_, url)| url))
    }

    /// Every remote and its URL, in config order.
    ///
    /// # Errors
    ///
    /// Returns [`NeedsGit`] when the config cannot be read or includes other files, which this reader does not follow.
    pub fn remotes(&self) -> Result<Vec<(String, String)>, NeedsGit> {
        let text = std::fs::read_to_string(self.common.join("config")).map_err(|_| NeedsGit)?;
        let mut current: Option<String> = None;
        let mut found = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if let Some(section) = line.strip_prefix('[') {
                let section = section.split(']').next().unwrap_or_default();
                if section.to_ascii_lowercase().starts_with("include") {
                    return Err(NeedsGit);
                }
                current = section
                    .strip_prefix("remote \"")
                    .and_then(|rest| rest.strip_suffix('"'))
                    .map(str::to_owned);
            } else if let Some(name) = &current
                && let Some((key, value)) = line.split_once('=')
                && key.trim().eq_ignore_ascii_case("url")
            {
                found.push((name.clone(), value.trim().trim_matches('"').to_owned()));
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn plain() -> (tempfile::TempDir, GitDirs) {
        let root = crate::test_tmp::tempdir();
        let git = root.path().join(".git");
        write(&git.join("HEAD"), "ref: refs/heads/feature\n");
        write(&git.join("refs/heads/feature"), &format!("{SHA}\n"));
        write(
            &git.join("config"),
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:o/r.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n",
        );
        let found = dirs(root.path()).unwrap();
        (root, found)
    }

    #[test]
    fn a_plain_repository_is_read_from_its_files() {
        let (_root, found) = plain();
        assert_eq!(
            found.head(),
            Some(Head::Branch("feature".to_owned())),
            "head"
        );
        assert_eq!(found.abbrev_head().as_deref(), Some("feature"), "abbrev");
        assert_eq!(
            found.remote_url("origin"),
            Ok(Some("git@github.com:o/r.git".to_owned())),
            "url"
        );
        assert_eq!(found.remote_url("other"), Ok(None), "no such remote");
    }

    #[test]
    fn a_stopped_rebase_names_the_branch_it_returns_to() {
        let (root, dirs) = plain();
        assert_eq!(dirs.rebasing(), None, "no rebase");
        write(
            &dirs.git_dir.join("rebase-merge").join("head-name"),
            "refs/heads/master\n",
        );
        assert_eq!(dirs.rebasing(), Some("master".to_owned()));
        let below = root.path().join("crates").join("core");
        std::fs::create_dir_all(&below).unwrap();
        assert_eq!(
            rebasing(&below),
            Some("master".to_owned()),
            "from a subfolder"
        );
        std::fs::remove_dir_all(dirs.git_dir.join("rebase-merge")).unwrap();
        write(
            &dirs.git_dir.join("rebase-apply").join("head-name"),
            "detached HEAD\n",
        );
        assert_eq!(
            dirs.rebasing(),
            None,
            "a detached rebase returns to no branch"
        );
    }

    #[test]
    fn an_unborn_branch_and_a_detached_head() {
        let (root, found) = plain();
        std::fs::remove_file(root.path().join(".git/refs/heads/feature")).unwrap();
        assert_eq!(found.abbrev_head(), None, "unborn");
        write(&root.path().join(".git/HEAD"), &format!("{SHA}\n"));
        assert_eq!(found.abbrev_head().as_deref(), Some("HEAD"), "detached");
        assert_eq!(
            found.head(),
            Some(Head::Detached(SHA.to_owned())),
            "detached head"
        );
    }

    #[test]
    fn packed_refs_and_a_symbolic_origin_head() {
        let (root, found) = plain();
        let git = root.path().join(".git");
        write(
            &git.join("packed-refs"),
            &format!(
                "# pack-refs with: peeled\n{SHA} refs/remotes/origin/main\n^{SHA}\n{SHA} refs/heads/packed\n"
            ),
        );
        write(
            &git.join("refs/remotes/origin/HEAD"),
            "ref: refs/remotes/origin/main\n",
        );
        assert_eq!(
            found.ref_sha("refs/remotes/origin/main").as_deref(),
            Some(SHA),
            "packed"
        );
        assert_eq!(
            found.ref_sha("refs/remotes/origin/HEAD").as_deref(),
            Some(SHA),
            "through the symref"
        );
        assert_eq!(
            found.symbolic_target("refs/remotes/origin/HEAD").as_deref(),
            Some("refs/remotes/origin/main")
        );
        assert_eq!(found.ref_sha("refs/remotes/origin/gone"), None, "absent");
    }

    #[test]
    fn a_linked_worktree_reads_its_own_head_and_the_common_config() {
        let (root, main) = plain();
        let linked = root.path().join("linked");
        let admin = root.path().join(".git/worktrees/linked");
        write(
            &linked.join(".git"),
            &format!("gitdir: {}\n", admin.display()),
        );
        write(&admin.join("HEAD"), "ref: refs/heads/other\n");
        write(&admin.join("commondir"), "../..\n");
        write(
            &root.path().join(".git/refs/heads/other"),
            &format!("{SHA}\n"),
        );
        let found = dirs(&linked).unwrap();
        assert_eq!(found.git_dir, admin, "own git dir");
        assert_eq!(
            found.abbrev_head().as_deref(),
            Some("other"),
            "branch of the worktree"
        );
        assert_eq!(
            found.remote_url("origin"),
            main.remote_url("origin"),
            "shared config"
        );
    }

    #[test]
    fn a_config_that_includes_files_or_reftable_is_left_to_git() {
        let (root, found) = plain();
        write(
            &root.path().join(".git/config"),
            "[include]\n\tpath = other\n",
        );
        assert_eq!(found.remote_url("origin"), Err(NeedsGit), "include");
        write(
            &root.path().join(".git/config"),
            "[extensions]\n\trefStorage = reftable\n",
        );
        assert_eq!(dirs(root.path()), None, "reftable");
        assert_eq!(dirs(&root.path().join("nowhere")), None, "no repository");
    }
}
