//! A repository checkout read for its migration notes (`docs/migrations.md`).
//!
//! The notes are read from the default branch's remote ref with `git show`, never from the working tree, so a machine
//! sees a note before it pulls and whatever branch its checkout is on. The fetch never prompts: ssh runs in batch mode
//! ([`crate::ssh::batch_command_in`]).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use crate::gitfiles;
use crate::spawn::Logged;
use crate::timed::{self, TimedError};

/// The folder of notes, at a repository's root.
pub const NOTES_DIR: &str = "migrations";

/// How long a git call may run before it is ended.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a note's command may run before it is ended.
pub const STEP_TIMEOUT: Duration = Duration::from_secs(600);

/// Why a repository could not be read.
#[derive(Debug, thiserror::Error)]
pub enum NotesError {
    /// The program did not start or ran too long.
    #[error(transparent)]
    Timed(#[from] TimedError),
    /// A command exited with a failure.
    #[error("`{command}` failed: {output}")]
    Failed {
        /// The command.
        command: String,
        /// What it printed.
        output: String,
    },
    /// The repository has no remote default branch to read.
    #[error("{} has no origin/main or origin/master to read the notes from", .0.display())]
    NoDefaultBranch(PathBuf),
}

/// What a note's command printed and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRun {
    /// Whether it exited with 0.
    pub success: bool,
    /// Standard error and output, trimmed.
    pub output: String,
}

/// A checkout.
#[derive(Debug, Clone)]
pub struct NoteRepo {
    dir: PathBuf,
}

impl NoteRepo {
    /// The checkout at `dir`.
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The checkout's folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether the folder is a git checkout.
    #[must_use]
    pub fn exists(&self) -> bool {
        self.dir.join(".git").exists()
    }

    /// Whether the checkout has a remote named `origin`; one without has no notes to read.
    #[must_use]
    pub fn has_origin(&self) -> bool {
        match gitfiles::dirs(&self.dir).map(|dirs| dirs.remote_url("origin")) {
            Some(Ok(url)) => url.is_some(),
            Some(Err(_)) | None => self.git(&["remote", "get-url", "origin"]).is_ok(),
        }
    }

    /// The remote ref of the default branch, such as `origin/master`: what `origin/HEAD` points at, else `origin/main`
    /// or `origin/master`, whichever exists.
    ///
    /// # Errors
    ///
    /// Fails when git cannot run or no such ref exists.
    pub fn default_ref(&self) -> Result<String, NotesError> {
        if let Some(dirs) = gitfiles::dirs(&self.dir) {
            if let Some(target) = dirs.symbolic_target("refs/remotes/origin/HEAD")
                && let Some(short) = target.strip_prefix("refs/remotes/")
                && !short.is_empty()
            {
                return Ok(short.to_owned());
            }
            for candidate in ["origin/main", "origin/master"] {
                if dirs.ref_sha(&format!("refs/remotes/{candidate}")).is_some() {
                    return Ok(candidate.to_owned());
                }
            }
            return Err(NotesError::NoDefaultBranch(self.dir.clone()));
        }
        if let Ok(head) = self.git(&["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"]) {
            let head = head.trim();
            if !head.is_empty() {
                return Ok(head.to_owned());
            }
        }
        for candidate in ["origin/main", "origin/master"] {
            if self
                .git(&["rev-parse", "--verify", "--quiet", candidate])
                .is_ok()
            {
                return Ok(candidate.to_owned());
            }
        }
        Err(NotesError::NoDefaultBranch(self.dir.clone()))
    }

    /// The commits of `reference` since `since` whose message looks like a revert or the merge of a pull request, newest
    /// first, each as its hash, its commit time in seconds since the Unix epoch and its whole message.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn merges_and_reverts(
        &self,
        reference: &str,
        since: &str,
    ) -> Result<Vec<(String, i64, String)>, NotesError> {
        let since = format!("--since={since}");
        let log = self.git(&[
            "log",
            "--format=%H%x1f%ct%x1f%B%x1e",
            &since,
            "--grep=^Revert ",
            "--grep=^Merge pull request #",
            "--grep=(#[0-9][0-9]*)",
            reference,
            "--",
        ])?;
        Ok(log
            .split('\u{1e}')
            .filter_map(|entry| {
                let mut fields = entry.trim_start().splitn(3, '\u{1f}');
                let sha = fields.next()?.to_owned();
                let at = fields.next()?.parse().ok()?;
                Some((sha, at, fields.next()?.to_owned()))
            })
            .collect())
    }

    /// The commit a remote ref such as `origin/main` points at, read from the repository's files.
    #[must_use]
    pub fn sha_of(&self, reference: &str) -> Option<String> {
        gitfiles::dirs(&self.dir)?.ref_sha(&format!("refs/remotes/{reference}"))
    }

    /// The commit `HEAD` points at, read from the repository's files.
    #[must_use]
    pub fn head_sha(&self) -> Option<String> {
        let dirs = gitfiles::dirs(&self.dir)?;
        match dirs.head()? {
            gitfiles::Head::Branch(branch) => dirs.ref_sha(&format!("refs/heads/{branch}")),
            gitfiles::Head::Detached(sha) => Some(sha),
        }
    }

    /// Fetches the default branch from `origin`.
    ///
    /// # Errors
    ///
    /// Fails when git fails or times out, for instance without network.
    pub fn fetch(&self) -> Result<(), NotesError> {
        let reference = self.default_ref()?;
        let branch = reference.strip_prefix("origin/").unwrap_or(&reference);
        let mut command = Command::new("git");
        command
            .args(["fetch", "--quiet", "origin", branch])
            .current_dir(&self.dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_COMMAND", crate::ssh::batch_command_in(&self.dir));
        let ran = timed::run(&mut command, GIT_TIMEOUT)?;
        if ran.success() {
            Ok(())
        } else {
            Err(NotesError::Failed {
                command: format!("git fetch origin {branch}"),
                output: ran.printed(),
            })
        }
    }

    /// The paths of the `*.toml` files in `migrations/` at `reference`, sorted.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn list(&self, reference: &str) -> Result<Vec<String>, NotesError> {
        let tree = format!("{NOTES_DIR}/");
        let listing = self.git(&["ls-tree", "--name-only", reference, &tree])?;
        let mut files: Vec<String> = listing
            .lines()
            .map(str::trim)
            .filter(|line| {
                Path::new(line)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            })
            .map(str::to_owned)
            .collect();
        files.sort();
        Ok(files)
    }

    /// Every `*.toml` file in `migrations/` at `reference`, sorted by path, with its text and whether the same path is in
    /// `HEAD`, all read through one `git cat-file --batch` process.
    ///
    /// With `installed`, the commit the running build was made from, each file also says whether that commit's tree holds
    /// it ([`NoteFile::in_build`]); a commit this checkout does not have answers `None` for every file.
    ///
    /// # Errors
    ///
    /// Fails when git does not start or answers in a form this reader does not know.
    pub fn read_all(
        &self,
        reference: &str,
        installed: Option<&str>,
    ) -> Result<Vec<NoteFile>, NotesError> {
        let failed = |output: String| NotesError::Failed {
            command: "git cat-file --batch".to_owned(),
            output,
        };
        let mut command = Command::new("git");
        command
            .args(["cat-file", "--batch"])
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command
            .spawn_logged()
            .map_err(|source| failed(source.to_string()))?;
        let result = match (child.stdin.take(), child.stdout.take()) {
            (Some(stdin), Some(stdout)) => {
                batch_notes(stdin, BufReader::new(stdout), reference, installed)
            }
            _ => Err("no pipes".to_owned()),
        };
        if result.is_err() {
            drop(child.kill());
        }
        drop(child.wait());
        result.map_err(failed)
    }

    /// The text of `path` at `reference`.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn show(&self, reference: &str, path: &str) -> Result<String, NotesError> {
        self.git(&["show", &format!("{reference}:{path}")])
    }

    /// Whether `path` exists in the checkout's `HEAD`.
    #[must_use]
    pub fn in_head(&self, path: &str) -> bool {
        self.git(&["cat-file", "-e", &format!("HEAD:{path}")])
            .is_ok()
    }

    /// Whether the working tree has changes.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn dirty(&self) -> Result<bool, NotesError> {
        Ok(!self.git(&["status", "--porcelain"])?.trim().is_empty())
    }

    /// The checked-out branch's name; `HEAD` when detached.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn branch(&self) -> Result<String, NotesError> {
        if let Some(branch) = gitfiles::dirs(&self.dir).and_then(|dirs| dirs.abbrev_head()) {
            return Ok(branch);
        }
        Ok(self
            .git(&["rev-parse", "--abbrev-ref", "HEAD"])?
            .trim()
            .to_owned())
    }

    /// Runs `line` with `shell -c` in the checkout.
    ///
    /// # Errors
    ///
    /// Fails when the shell does not start or the command runs past [`STEP_TIMEOUT`].
    pub fn run_line(&self, shell: &Path, line: &str) -> Result<StepRun, NotesError> {
        let mut command = Command::new(shell);
        command.args(["-c", line]).current_dir(&self.dir);
        let ran = timed::run(&mut command, STEP_TIMEOUT)?;
        Ok(StepRun {
            success: ran.success(),
            output: ran.printed(),
        })
    }

    fn git(&self, args: &[&str]) -> Result<String, NotesError> {
        let mut command = Command::new("git");
        command.args(args).current_dir(&self.dir);
        let ran = timed::run(&mut command, GIT_TIMEOUT)?;
        if ran.success() {
            Ok(ran.stdout)
        } else {
            Err(NotesError::Failed {
                command: format!("git {}", args.join(" ")),
                output: ran.printed(),
            })
        }
    }
}

/// One note file as read from the remote ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteFile {
    /// Its path in the repository, such as `migrations/a.toml`.
    pub path: String,
    /// Its text, or why it could not be read.
    pub text: Result<String, String>,
    /// Whether the same path exists in the checkout's `HEAD`.
    pub in_head: bool,
    /// Whether the installed build's commit holds the same path; `None` when there is no such commit to ask.
    pub in_build: Option<bool>,
}

/// One reply of `git cat-file --batch`: the header's words, and the body unless the object is missing.
fn batch_reply(
    reader: &mut BufReader<ChildStdout>,
) -> Result<(Vec<String>, Option<Vec<u8>>), String> {
    let mut header = String::new();
    if reader.read_line(&mut header).map_err(|e| e.to_string())? == 0 {
        return Err("git ended early".to_owned());
    }
    let words: Vec<String> = header.split_whitespace().map(str::to_owned).collect();
    if words.get(1).map(String::as_str) == Some("missing") {
        return Ok((words, None));
    }
    let size: usize = words
        .get(2)
        .and_then(|size| size.parse().ok())
        .ok_or_else(|| format!("unknown reply `{}`", header.trim()))?;
    let mut body = vec![0_u8; size + 1];
    reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    body.truncate(size);
    Ok((words, Some(body)))
}

fn batch_ask(
    stdin: &mut ChildStdin,
    reader: &mut BufReader<ChildStdout>,
    object: &str,
) -> Result<(Vec<String>, Option<Vec<u8>>), String> {
    writeln!(stdin, "{object}").map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())?;
    batch_reply(reader)
}

fn tree_entries(tree: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut entries = Vec::new();
    let mut rest = tree;
    while !rest.is_empty() {
        let space = rest.iter().position(|b| *b == b' ').ok_or("bad tree")?;
        let nul = rest.iter().position(|b| *b == 0).ok_or("bad tree")?;
        let mode = String::from_utf8_lossy(rest.get(..space).ok_or("bad tree")?).into_owned();
        let name =
            String::from_utf8_lossy(rest.get(space + 1..nul).ok_or("bad tree")?).into_owned();
        let raw = rest.get(nul + 1..nul + 21).ok_or("bad tree")?;
        let sha = raw
            .iter()
            .fold(String::new(), |hex, byte| format!("{hex}{byte:02x}"));
        if mode.starts_with("100") {
            entries.push((name, sha));
        }
        rest = rest.get(nul + 21..).ok_or("bad tree")?;
    }
    Ok(entries)
}

fn batch_notes(
    mut stdin: ChildStdin,
    mut reader: BufReader<ChildStdout>,
    reference: &str,
    installed: Option<&str>,
) -> Result<Vec<NoteFile>, String> {
    let installed = match installed {
        Some(commit) => {
            let (_, body) = batch_ask(&mut stdin, &mut reader, &format!("{commit}^{{commit}}"))?;
            body.map(|_| commit)
        }
        None => None,
    };
    let (_, tree) = batch_ask(&mut stdin, &mut reader, &format!("{reference}:{NOTES_DIR}"))?;
    let Some(tree) = tree else {
        return Ok(Vec::new());
    };
    let mut names: Vec<(String, String)> = tree_entries(&tree)?
        .into_iter()
        .filter(|(name, _)| {
            Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        })
        .collect();
    names.sort();
    let mut files = Vec::new();
    for (name, sha) in names {
        let path = format!("{NOTES_DIR}/{name}");
        let (_, body) = batch_ask(&mut stdin, &mut reader, &sha)?;
        let text = body
            .map(|body| String::from_utf8_lossy(&body).into_owned())
            .ok_or_else(|| format!("{path} is missing at {reference}"));
        let (_, head) = batch_ask(&mut stdin, &mut reader, &format!("HEAD:{path}"))?;
        let in_build = match installed {
            Some(commit) => {
                let (_, built) = batch_ask(&mut stdin, &mut reader, &format!("{commit}:{path}"))?;
                Some(built.is_some())
            }
            None => None,
        };
        files.push(NoteFile {
            path,
            text,
            in_head: head.is_some(),
            in_build,
        });
    }
    Ok(files)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;
    use crate::spawn::Logged;

    fn git(dir: &Path, args: &[&str]) {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(dir)
            .output_logged()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    }

    fn fixture() -> (tempfile::TempDir, NoteRepo) {
        let root = crate::test_tmp::tempdir();
        let origin = root.path().join("origin");
        std::fs::create_dir_all(origin.join("migrations")).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("migrations/a.toml"), "id = \"a\"\n").unwrap();
        std::fs::write(origin.join("migrations/readme.md"), "x").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", "first"]);
        let clone = root.path().join("clone");
        git(
            root.path(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        (root, NoteRepo::new(clone))
    }

    #[test]
    fn notes_are_listed_and_read_from_the_remote_ref() {
        let (_root, repo) = fixture();
        let reference = repo.default_ref().unwrap();
        assert_eq!(reference, "origin/main", "default ref");
        assert_eq!(
            repo.list(&reference).unwrap(),
            ["migrations/a.toml"],
            "only toml"
        );
        assert_eq!(
            repo.show(&reference, "migrations/a.toml").unwrap(),
            "id = \"a\"\n",
            "content"
        );
    }

    #[test]
    fn a_note_added_upstream_is_seen_after_the_fetch_and_before_the_pull() {
        let (root, repo) = fixture();
        let origin = root.path().join("origin");
        std::fs::write(origin.join("migrations/b.toml"), "id = \"b\"\n").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", "second"]);
        repo.fetch().unwrap();
        let reference = repo.default_ref().unwrap();
        assert_eq!(
            repo.list(&reference).unwrap(),
            ["migrations/a.toml", "migrations/b.toml"],
            "both notes"
        );
        assert!(repo.in_head("migrations/a.toml"), "a is in HEAD");
        assert!(!repo.in_head("migrations/b.toml"), "b is not pulled yet");
        assert!(!repo.dirty().unwrap(), "clean");
        assert_eq!(repo.branch().unwrap(), "main", "branch");
    }

    #[test]
    fn one_batch_reads_every_note_and_whether_it_is_in_head() {
        let (root, repo) = fixture();
        let origin = root.path().join("origin");
        std::fs::write(origin.join("migrations/b.toml"), "id = \"b\"\n").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", "second"]);
        repo.fetch().unwrap();
        let reference = repo.default_ref().unwrap();
        let files = repo.read_all(&reference, None).unwrap();
        let seen: Vec<(&str, Option<&str>, bool, Option<bool>)> = files
            .iter()
            .map(|file| {
                (
                    file.path.as_str(),
                    file.text.as_deref().ok(),
                    file.in_head,
                    file.in_build,
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("migrations/a.toml", Some("id = \"a\"\n"), true, None),
                ("migrations/b.toml", Some("id = \"b\"\n"), false, None),
            ],
            "sorted toml files, b not pulled yet"
        );
        assert_eq!(repo.sha_of(&reference).unwrap().len(), 40, "default sha");
        assert_ne!(repo.sha_of(&reference), repo.head_sha(), "head is behind");
        assert!(
            repo.read_all("origin/nowhere", None).unwrap().is_empty(),
            "no such ref"
        );
    }

    #[test]
    fn the_installed_commit_says_which_notes_the_build_carries() {
        let (root, repo) = fixture();
        let origin = root.path().join("origin");
        std::fs::write(origin.join("migrations/b.toml"), "id = \"b\"\n").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", "second"]);
        repo.fetch().unwrap();
        let reference = repo.default_ref().unwrap();
        let installed = repo.head_sha().unwrap();
        let built = |commit: &str| -> Vec<Option<bool>> {
            repo.read_all(&reference, Some(commit))
                .unwrap()
                .iter()
                .map(|file| file.in_build)
                .collect()
        };
        assert_eq!(
            built(&installed),
            [Some(true), Some(false)],
            "b was added after the installed commit"
        );
        assert_eq!(
            built(&repo.sha_of(&reference).unwrap()),
            [Some(true), Some(true)],
            "the newest commit carries both"
        );
        assert_eq!(
            built(&"0".repeat(40)),
            [None, None],
            "a commit this clone does not have"
        );
    }

    #[test]
    fn a_folder_without_origin_has_no_default_ref() {
        let root = crate::test_tmp::tempdir();
        git(root.path(), &["init", "-q", "-b", "main"]);
        let repo = NoteRepo::new(root.path());
        assert!(
            matches!(repo.default_ref(), Err(NotesError::NoDefaultBranch(_))),
            "no origin"
        );
    }
}
