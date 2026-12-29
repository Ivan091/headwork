//! What a kept worktree's folder holds, and saving it before the folder goes.
//!
//! Every look goes through an index of its own in a scratch folder, so no branch moves, no hook runs and no flag set in the
//! folder's index (`assume-unchanged`, `skip-worktree`) hides a file. Whatever git or the file system does not answer is an
//! error, which callers read as "it holds work".

use std::collections::HashSet;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use headwork_core::kept::{Holding, is_backup_of};
use tempfile::TempDir;

use super::{Finished, Force, WorktreeEntry, WorktreeError, Worktrees, delete_rest, same_path};
use crate::gitfiles;

/// The files of a git folder that show an operation somebody has not finished.
const IN_PROGRESS: [(&str, &str); 7] = [
    ("rebase-merge", "a rebase"),
    ("rebase-apply", "a rebase"),
    ("MERGE_HEAD", "a merge"),
    ("CHERRY_PICK_HEAD", "a cherry-pick"),
    ("REVERT_HEAD", "a revert"),
    ("BISECT_LOG", "a bisect"),
    ("sequencer", "a cherry-pick"),
];

/// Folders of build output: a repository a build or a test run made there holds nobody's work.
const BUILD_OUTPUT: [&str; 2] = ["target", "node_modules"];

const SUBMODULE_MODE: &str = "160000";

/// What a look at a kept worktree's folder found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// What it holds.
    pub holding: Holding,
    /// The commit checked out, or for a folder git forgot the one it was compared with.
    pub commit: Option<String>,
    /// Git lists the folder as a worktree.
    pub registered: bool,
}

impl Found {
    fn unsure(why: impl Into<String>) -> Self {
        Self {
            holding: Holding::Unsure { why: why.into() },
            commit: None,
            registered: false,
        }
    }
}

/// The files of a kept worktree as one tagged commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The tag.
    pub tag: String,
    /// The commit it names.
    pub commit: String,
    trees: Trees,
}

/// The trees a worktree stands for: what is checked out, what is staged and what the folder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Trees {
    head: String,
    head_tree: String,
    staged: String,
    folder: String,
}

/// Where new git objects go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Objects {
    Repository,
    Scratch,
}

/// A worktree git lists, with an index of its own that holds what is staged there.
struct Bench<'a> {
    worktrees: &'a Worktrees,
    folder: &'a Path,
    git_dir: PathBuf,
    common: PathBuf,
    objects: Objects,
    scratch: TempDir,
}

impl<'a> Bench<'a> {
    fn new(
        worktrees: &'a Worktrees,
        folder: &'a Path,
        git_dir: PathBuf,
        common: PathBuf,
        objects: Objects,
    ) -> Result<Self, WorktreeError> {
        let scratch = tempfile::Builder::new()
            .prefix("headwork-kept-")
            .tempdir_in(&common)
            .map_err(|error| unsure(&common, &error))?;
        let made = scratch.path().join("objects");
        std::fs::create_dir(&made).map_err(|error| unsure(&made, &error))?;
        Ok(Self {
            worktrees,
            folder,
            git_dir,
            common,
            objects,
            scratch,
        })
    }

    fn command(&self, index: &str, work_tree: &Path, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(work_tree)
            .arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(work_tree);
        for setting in [
            "core.longpaths=true",
            "core.fsmonitor=false",
            "core.untrackedCache=false",
            "core.sparseCheckout=false",
            "core.safecrlf=false",
            "add.ignoreErrors=false",
        ] {
            command.args(["-c", setting]);
        }
        let absent = self.scratch.path().join("absent");
        command
            .arg("-c")
            .arg(format!("core.hooksPath={}", absent.display()))
            .args(args)
            .env("GIT_INDEX_FILE", self.scratch.path().join(index))
            .env("GIT_OPTIONAL_LOCKS", "0");
        if self.objects == Objects::Scratch {
            command
                .env("GIT_OBJECT_DIRECTORY", self.scratch.path().join("objects"))
                .env(
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                    self.common.join("objects"),
                );
        }
        command
    }

    fn finish(&self, mut command: Command, args: &[&str]) -> Result<Finished, WorktreeError> {
        self.worktrees
            .finished(&mut command, &shown(args), Stdio::null())
    }

    fn git(&self, args: &[&str]) -> Result<String, WorktreeError> {
        self.finish(self.command("index", self.folder, args), args)?
            .whole(&shown(args))
    }

    /// The tree of what is staged, with this bench's index set to it.
    fn staged(&self) -> Result<String, WorktreeError> {
        let theirs = self.git_dir.join("index");
        let copy = self.scratch.path().join("theirs");
        std::fs::copy(&theirs, copy).map_err(|error| unsure(&theirs, &error))?;
        let args = ["write-tree"];
        let tree = self
            .finish(self.command("theirs", self.folder, &args), &args)?
            .whole(&shown(&args))?
            .trim()
            .to_owned();
        self.git(&["read-tree", &tree])?;
        Ok(tree)
    }

    fn refuse_submodules(&self) -> Result<(), WorktreeError> {
        let listed = self.git(&["ls-files", "-s", "-z"])?;
        listed
            .split('\0')
            .find(|entry| entry.starts_with(SUBMODULE_MODE))
            .map_or(Ok(()), |entry| {
                let name = entry.split_once('\t').map_or(entry, |(_, name)| name);
                Err(WorktreeError::Unsure(format!(
                    "it holds another repository or a submodule: {name}"
                )))
            })
    }

    /// The files that differ from the checked-out commit in the folder or in what is staged; the index must hold what is
    /// staged.
    fn changes(&self) -> Result<Vec<String>, WorktreeError> {
        let status = self.git(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--ignore-submodules=none",
        ])?;
        status
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let name = entry
                    .get(3..)
                    .ok_or_else(|| WorktreeError::Unsure(format!("git status said `{entry}`")))?;
                if name.ends_with('/') {
                    return Err(WorktreeError::Unsure(format!(
                        "it holds another repository: {name}"
                    )));
                }
                Ok(name.to_owned())
            })
            .collect()
    }

    fn trees(&self) -> Result<Trees, WorktreeError> {
        let head = self.git(&["rev-parse", "--verify", "HEAD^{commit}"])?;
        let head_tree = self.git(&["rev-parse", "--verify", "HEAD^{tree}"])?;
        let staged = self.staged()?;
        self.git(&["add", "--all"])?;
        self.refuse_submodules()?;
        let folder = self.git(&["write-tree"])?;
        Ok(Trees {
            head: head.trim().to_owned(),
            head_tree: head_tree.trim().to_owned(),
            staged,
            folder: folder.trim().to_owned(),
        })
    }

    /// Whether a staged file differs from both the checked-out commit and the folder, so neither holds its content.
    fn only_staged(&self, trees: &Trees) -> Result<bool, WorktreeError> {
        let differing = |one: &str, other: &str| {
            self.git(&[
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
                one,
                other,
            ])
        };
        let staged = differing(&trees.head_tree, &trees.staged)?;
        let since = differing(&trees.staged, &trees.folder)?;
        let since: HashSet<&str> = since.split('\0').filter(|name| !name.is_empty()).collect();
        Ok(staged.split('\0').any(|name| since.contains(name)))
    }

    /// Commits `tree` on `parent` as headwork, dated like the checked-out commit, so saving the same files twice gives the
    /// same commit.
    fn commit(&self, tree: &str, parent: &str, message: &str) -> Result<String, WorktreeError> {
        let date = self.git(&["show", "-s", "--no-show-signature", "--format=%ct", parent])?;
        let date = format!("@{} +0000", date.trim());
        let args = ["commit-tree", tree, "-p", parent, "-m", message];
        let mut command = self.command("index", self.folder, &args);
        for who in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{who}_NAME"), "headwork")
                .env(format!("GIT_{who}_EMAIL"), "headwork@localhost")
                .env(format!("GIT_{who}_DATE"), &date);
        }
        let commit = self.finish(command, &args)?.whole(&shown(&args))?;
        Ok(commit.trim().to_owned())
    }
}

impl Worktrees {
    /// What the folder of a kept worktree holds. Reads only: the scratch folder it uses in the git folder is deleted again.
    ///
    /// `slug` names its backup tags ([`headwork_core::kept::tag_slug`]) and `branch` is the recorded branch, empty for
    /// none.
    #[must_use]
    pub fn look_at_kept(&self, folder: &Path, slug: &str, branch: &str) -> Found {
        self.look(folder, slug, branch)
            .unwrap_or_else(|error| Found::unsure(error.to_string()))
    }

    fn look(&self, folder: &Path, slug: &str, branch: &str) -> Result<Found, WorktreeError> {
        match std::fs::symlink_metadata(folder) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self.look_missing(folder);
            }
            Err(error) => return Err(unsure(folder, &error)),
            Ok(data) if data.is_symlink() || !data.is_dir() => {
                return Ok(Found::unsure("its path is a link or a file"));
            }
            Ok(_) => {}
        }
        if same_path(folder, &self.main) || is_inside(&self.main, folder) {
            return Ok(Found::unsure("its path holds the main checkout"));
        }
        let entries = self.entries()?;
        if let Some(inner) = entries.iter().find(|entry| is_inside(&entry.path, folder)) {
            return Ok(Found::unsure(format!(
                "another worktree is inside it: {}",
                inner.path.display()
            )));
        }
        let entry = entries.iter().find(|entry| same_path(&entry.path, folder));
        if let Some(locked) = entry.and_then(locked) {
            return Ok(locked);
        }
        match entry {
            Some(WorktreeEntry {
                prunable: false, ..
            }) => self.look_registered(folder),
            Some(_) | None => self.look_forgotten(folder, slug, branch),
        }
    }

    /// A missing folder counts as gone only when the folder above it is there, so a volume that is not connected does not, and
    /// git has no lock on it.
    fn look_missing(&self, folder: &Path) -> Result<Found, WorktreeError> {
        if !folder.parent().is_some_and(Path::is_dir) {
            return Ok(Found::unsure(
                "neither it nor the folder above it can be reached",
            ));
        }
        let entries = self.entries()?;
        let entry = entries.iter().find(|entry| same_path(&entry.path, folder));
        Ok(entry.and_then(locked).unwrap_or(Found {
            holding: Holding::Gone,
            commit: None,
            registered: false,
        }))
    }

    /// Whether the folder of a kept worktree is gone for good, as [`Self::look_at_kept`] sees it.
    #[must_use]
    pub fn is_kept_gone(&self, folder: &Path) -> bool {
        matches!(
            std::fs::symlink_metadata(folder),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ) && self
            .look_missing(folder)
            .is_ok_and(|found| found.holding == Holding::Gone)
    }

    fn look_registered(&self, folder: &Path) -> Result<Found, WorktreeError> {
        let bench = self.bench(folder, Objects::Scratch)?;
        if let Some((_, what)) = IN_PROGRESS
            .iter()
            .find(|(file, _)| bench.git_dir.join(file).exists())
        {
            return Ok(Found::unsure(format!("{what} is in progress in it")));
        }
        refuse_nested(folder, Links::Refuse)?;
        let head = bench.git(&["rev-parse", "--verify", "HEAD^{commit}"])?;
        bench.staged()?;
        bench.refuse_submodules()?;
        let files = bench.changes()?;
        let holding = if files.is_empty() {
            Holding::Clean
        } else {
            Holding::Work {
                bytes: size_of(folder, &files)?,
                files,
            }
        };
        Ok(Found {
            holding,
            commit: Some(head.trim().to_owned()),
            registered: true,
        })
    }

    fn look_forgotten(
        &self,
        folder: &Path,
        slug: &str,
        branch: &str,
    ) -> Result<Found, WorktreeError> {
        if !is_link_dead(folder)? {
            return Ok(Found::unsure(
                "git does not list it, and its `.git` belongs to another repository",
            ));
        }
        refuse_nested(folder, Links::Pass)?;
        let common = self.common()?;
        let bench = Bench::new(self, folder, common.clone(), common, Objects::Scratch)?;
        let mut best: Option<(String, Vec<String>)> = None;
        for commit in self.backups(slug, branch)? {
            let extra = bench.not_in(&commit)?;
            if best
                .as_ref()
                .is_none_or(|(_, fewest)| extra.len() < fewest.len())
            {
                best = Some((commit, extra));
            }
            if best.as_ref().is_some_and(|(_, extra)| extra.is_empty()) {
                break;
            }
        }
        Ok(best.map_or_else(
            || {
                Found::unsure(
                    "git forgot it, and there is no backup tag or branch to compare it with",
                )
            },
            |(commit, extra)| Found {
                holding: Holding::Forgotten { extra },
                commit: Some(commit),
                registered: false,
            },
        ))
    }

    /// The commits the backup tags of `slug` and then `branch` name, each once.
    fn backups(&self, slug: &str, branch: &str) -> Result<Vec<String>, WorktreeError> {
        let args = ["for-each-ref", "--format=%(refname)", "refs/tags/backup/"];
        let listed = self
            .finished(Command::new("git").args(args), &shown(&args), Stdio::null())?
            .whole(&shown(&args))?;
        let mut names: Vec<String> = listed
            .lines()
            .filter(|name| {
                name.strip_prefix("refs/tags/")
                    .is_some_and(|tag| is_backup_of(slug, tag))
            })
            .map(str::to_owned)
            .collect();
        if !branch.is_empty() && self.branch_exists(branch)? {
            names.push(format!("refs/heads/{branch}"));
        }
        let mut commits = Vec::new();
        for name in names {
            let commit = self.resolve(&self.main, &name)?;
            if !commits.contains(&commit) {
                commits.push(commit);
            }
        }
        Ok(commits)
    }

    /// Tags `commit` as [`Self::backup_tag`] does and confirms the tag names it. Returns the tag.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails or the tag names another commit.
    pub fn confirmed_tag(&self, name: &str, commit: &str) -> Result<String, WorktreeError> {
        let tag = self.backup_tag(name, commit)?;
        let named = self.resolve(&self.main, &format!("refs/tags/{tag}"))?;
        if named == commit {
            Ok(tag)
        } else {
            Err(WorktreeError::Unsure(format!(
                "the tag {tag} names {named}, not {commit}"
            )))
        }
    }

    /// Whether [`Self::save_kept`] could save the folder's files. Writes nothing to the repository.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when it could not.
    pub fn check_save(&self, folder: &Path) -> Result<(), WorktreeError> {
        self.bench(folder, Objects::Scratch)?.trees().map(drop)
    }

    /// Saves what the worktree at `folder` holds beyond its checked-out commit as a commit on top of that one, tagged
    /// `backup/<slug>-work`. Staged content that differs from the folder's gets a commit of its own in between. No branch,
    /// index or file of the worktree changes, and nothing is pushed.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when git fails or the folder holds another repository.
    pub fn save_kept(&self, folder: &Path, slug: &str) -> Result<Saved, WorktreeError> {
        let bench = self.bench(folder, Objects::Repository)?;
        let trees = bench.trees()?;
        let mut parent = trees.head.clone();
        if bench.only_staged(&trees)? {
            parent = bench.commit(
                &trees.staged,
                &parent,
                "chore: save the staged content of a kept worktree",
            )?;
        }
        let commit = bench.commit(
            &trees.folder,
            &parent,
            "chore: save the uncommitted files of a kept worktree",
        )?;
        let tag = self.confirmed_tag(&format!("backup/{slug}-work"), &commit)?;
        Ok(Saved { tag, commit, trees })
    }

    /// Removes the worktree at `folder`, changes and all, once its files still are the ones `saved` holds.
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`] when something changed since the save, or git fails.
    pub fn remove_saved(&self, folder: &Path, saved: &Saved) -> Result<(), WorktreeError> {
        let now = self.bench(folder, Objects::Scratch)?.trees()?;
        if now != saved.trees {
            return Err(WorktreeError::Unsure(
                "its files changed while they were saved".to_owned(),
            ));
        }
        self.git_remove(&text_of(folder)?, Force::Yes)
    }

    /// Deletes a folder [`Self::look_at_kept`] found to be forgotten by git and to hold nothing of its own, never following
    /// links or junctions.
    ///
    /// # Errors
    ///
    /// Returns [`WorktreeError::HalfRemoved`] when a file cannot be deleted.
    pub fn delete_forgotten(&self, folder: &Path) -> Result<(), WorktreeError> {
        delete_rest(&text_of(folder)?)
    }

    fn bench<'a>(&'a self, folder: &'a Path, objects: Objects) -> Result<Bench<'a>, WorktreeError> {
        let common = self.common()?;
        let dirs = gitfiles::dirs(folder)
            .filter(|dirs| same_path(&dirs.common, &common))
            .ok_or_else(|| {
                WorktreeError::Unsure("its `.git` does not lead to the main checkout".to_owned())
            })?;
        Bench::new(self, folder, dirs.git_dir, common, objects)
    }

    fn common(&self) -> Result<PathBuf, WorktreeError> {
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let found = self
            .finished(Command::new("git").args(args), &shown(&args), Stdio::null())?
            .whole(&shown(&args))?;
        Ok(PathBuf::from(found.trim_end_matches(['\r', '\n'])))
    }
}

impl Bench<'_> {
    /// The files of the folder that differ from `commit` or are missing in it, other than those the commit's own
    /// `.gitignore` files ignore. Files the folder lacks do not count.
    fn not_in(&self, commit: &str) -> Result<Vec<String>, WorktreeError> {
        let listed = self.git(&["ls-tree", "-r", "-z", commit])?;
        let mut tracked = HashSet::new();
        let mut ignores = Vec::new();
        for entry in listed.split('\0').filter(|entry| !entry.is_empty()) {
            let (kind, name) = entry
                .split_once('\t')
                .ok_or_else(|| WorktreeError::Unsure(format!("git ls-tree said `{entry}`")))?;
            if kind.starts_with("100") && (name == ".gitignore" || name.ends_with("/.gitignore")) {
                ignores.push(name);
            }
            if !kind.starts_with(SUBMODULE_MODE) {
                tracked.insert(name.to_owned());
            }
        }
        let skeleton = tempfile::Builder::new()
            .prefix("skeleton-")
            .tempdir_in(self.scratch.path())
            .map_err(|error| unsure(self.scratch.path(), &error))?;
        for name in ignores {
            let text = self.git(&["cat-file", "blob", &format!("{commit}:{name}")])?;
            let file = skeleton.path().join(name);
            let made = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&file, text));
            made.map_err(|error| unsure(&file, &error))?;
        }
        let mut extra = self.untracked(&tracked, skeleton.path())?;
        extra.extend(self.differing(commit)?);
        extra.sort_unstable();
        extra.dedup();
        Ok(extra)
    }

    /// Walks the folder level by level, past what `skeleton`, a tree of only the commit's `.gitignore` files, ignores.
    fn untracked(
        &self,
        tracked: &HashSet<String>,
        skeleton: &Path,
    ) -> Result<Vec<String>, WorktreeError> {
        let mut extra = Vec::new();
        let mut level = vec![String::new()];
        while !level.is_empty() {
            let mut dirs = Vec::new();
            let mut files = Vec::new();
            for dir in level {
                for (name, is_dir) in children(self.folder, &dir)? {
                    if name == ".git" || tracked.contains(&name) {
                        continue;
                    }
                    let mirrored = skeleton.join(&name);
                    if is_dir {
                        std::fs::create_dir_all(&mirrored)
                            .map_err(|error| unsure(&mirrored, &error))?;
                        dirs.push(name);
                    } else if mirrored.exists() {
                        extra.push(name);
                    } else {
                        files.push(name);
                    }
                }
            }
            let asked: Vec<&String> = dirs.iter().chain(&files).collect();
            let ignored = self.ignored(&asked, skeleton)?;
            dirs.retain(|name| !ignored.contains(name));
            extra.extend(files.into_iter().filter(|name| !ignored.contains(name)));
            level = dirs;
        }
        Ok(extra)
    }

    /// The names a `.gitignore` of `skeleton` ignores; a match in the machine's or the clone's own exclude files does not
    /// count.
    fn ignored(
        &self,
        names: &[&String],
        skeleton: &Path,
    ) -> Result<HashSet<String>, WorktreeError> {
        if names.is_empty() {
            return Ok(HashSet::new());
        }
        let list = self.scratch.path().join("names");
        let input = File::create(&list)
            .and_then(|mut file| {
                for name in names {
                    write!(file, "{name}\0")?;
                }
                file.flush()
            })
            .and_then(|()| File::open(&list))
            .map_err(|error| unsure(&list, &error))?;
        let absent = format!(
            "core.excludesFile={}",
            self.scratch.path().join("absent").display()
        );
        let args = [
            "-c",
            &absent,
            "check-ignore",
            "--no-index",
            "--verbose",
            "--non-matching",
            "-z",
            "--stdin",
        ];
        let answer = self
            .worktrees
            .finished(
                &mut self.command("index", skeleton, &args),
                &shown(&args),
                Stdio::from(input),
            )?
            .whole_or(1, &shown(&args))?;
        let fields: Vec<&str> = answer.split('\0').collect();
        let (rows, _) = fields.as_chunks::<4>();
        if rows.len() != names.len() {
            return Err(WorktreeError::Unsure(format!(
                "git check-ignore answered {} of {} names",
                rows.len(),
                names.len()
            )));
        }
        Ok(rows
            .iter()
            .filter(|[source, _, pattern, _]| {
                let own = *source == ".gitignore"
                    || (source.ends_with("/.gitignore") && !Path::new(source).is_absolute());
                own && !pattern.starts_with('!')
            })
            .map(|[_, _, _, name]| (*name).to_owned())
            .collect())
    }

    /// The tracked files of `commit` the folder holds with other content, compared through git's filters.
    fn differing(&self, commit: &str) -> Result<Vec<String>, WorktreeError> {
        self.git(&["read-tree", commit])?;
        let refresh = ["update-index", "-q", "--really-refresh"];
        self.finish(self.command("index", self.folder, &refresh), &refresh)?
            .whole_or(1, &shown(&refresh))?;
        let differing = self.git(&["diff-files", "--name-status", "--no-renames", "-z"])?;
        let fields: Vec<&str> = differing.split('\0').collect();
        let (rows, _) = fields.as_chunks::<2>();
        Ok(rows
            .iter()
            .filter(|[status, name]| {
                *status != "D"
                    || !matches!(
                        std::fs::symlink_metadata(self.folder.join(name)),
                        Err(error) if matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        )
                    )
            })
            .map(|[_, name]| (*name).to_owned())
            .collect())
    }
}

fn shown(args: &[&str]) -> String {
    format!("git {}", args.join(" "))
}

fn unsure(path: &Path, error: &std::io::Error) -> WorktreeError {
    WorktreeError::Unsure(format!("{} cannot be read: {error}", path.display()))
}

fn text_of(folder: &Path) -> Result<String, WorktreeError> {
    folder
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| WorktreeError::Unsure(format!("{} is no plain text path", folder.display())))
}

/// The children of `dir`, a path below `folder`, as paths below `folder` with `/`, and whether each is a folder. A link is
/// none.
fn children(folder: &Path, dir: &str) -> Result<Vec<(String, bool)>, WorktreeError> {
    let path = if dir.is_empty() {
        folder.to_path_buf()
    } else {
        folder.join(dir)
    };
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&path).map_err(|error| unsure(&path, &error))? {
        let entry = entry.map_err(|error| unsure(&path, &error))?;
        let kind = entry
            .file_type()
            .map_err(|error| unsure(&entry.path(), &error))?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| {
            WorktreeError::Unsure(format!("{} is no plain text path", entry.path().display()))
        })?;
        let name = if dir.is_empty() {
            name.to_owned()
        } else {
            format!("{dir}/{name}")
        };
        out.push((name, kind.is_dir()));
    }
    Ok(out)
}

fn locked(entry: &WorktreeEntry) -> Option<Found> {
    let reason = entry.locked.as_deref()?;
    Some(Found::unsure(
        format!("git has it locked: {reason}")
            .trim_end_matches([' ', ':'])
            .to_owned(),
    ))
}

/// Whether a link to a folder outside the worktree keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Links {
    /// On Windows: `git worktree remove` follows a junction and deletes what it leads to.
    Refuse,
    /// The removal does not follow links.
    Pass,
}

/// Refuses a folder with a part that cannot be read, which git would pass over in silence, or with another repository in it,
/// ignored or not, except below a [`BUILD_OUTPUT`] folder.
fn refuse_nested(folder: &Path, links: Links) -> Result<(), WorktreeError> {
    let root = std::fs::canonicalize(folder).map_err(|error| unsure(folder, &error))?;
    let own_link = folder.join(".git");
    let mut waiting = vec![(folder.to_path_buf(), false)];
    while let Some((dir, is_built)) = waiting.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|error| unsure(&dir, &error))? {
            let entry = entry.map_err(|error| unsure(&dir, &error))?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|error| unsure(&path, &error))?;
            let name = entry.file_name();
            if name == ".git" && !is_built && path != own_link {
                return Err(WorktreeError::Unsure(format!(
                    "it holds another repository: {}",
                    dir.display()
                )));
            }
            if kind.is_dir() {
                let is_built = is_built || BUILD_OUTPUT.iter().any(|built| name == *built);
                waiting.push((path, is_built));
            } else if cfg!(windows) && links == Links::Refuse && kind.is_symlink() {
                match std::fs::canonicalize(&path) {
                    Ok(target) if target.starts_with(&root) || !target.is_dir() => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Ok(_) | Err(_) => {
                        return Err(WorktreeError::Unsure(format!(
                            "it holds a link to a folder outside it, which git would empty: {}",
                            path.display()
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Whether the folder has no `.git`, or only a file that points at a git folder that is gone.
fn is_link_dead(folder: &Path) -> Result<bool, WorktreeError> {
    let link = folder.join(".git");
    match std::fs::symlink_metadata(&link) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(unsure(&link, &error)),
        Ok(data) if !data.is_file() => return Ok(false),
        Ok(_) => {}
    }
    let text = std::fs::read_to_string(&link).map_err(|error| unsure(&link, &error))?;
    let Some(target) = text
        .strip_prefix("gitdir:")
        .map(str::trim)
        .filter(|target| !target.is_empty())
    else {
        return Ok(false);
    };
    Ok(matches!(folder.join(target).try_exists(), Ok(false)))
}

fn size_of(folder: &Path, files: &[String]) -> Result<u64, WorktreeError> {
    let mut bytes = 0_u64;
    for file in files {
        let path = folder.join(file);
        match std::fs::symlink_metadata(&path) {
            Ok(data) => bytes = bytes.saturating_add(data.len()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(unsure(&path, &error)),
        }
    }
    Ok(bytes)
}

/// Whether `path` lies below `folder`.
#[must_use]
pub fn is_inside(path: &Path, folder: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .any(|above| !above.as_os_str().is_empty() && same_path(above, folder))
}
