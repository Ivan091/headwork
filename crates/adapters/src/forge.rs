//! The local git host of an eval home (`docs/operations.md`, "Eval homes").
//!
//! Under `<home>/forge/<name>` lie a bare `origin.git` and its pull requests, checks and comments as files. CI is the
//! repository's own command, run by the origin's `post-receive` hook. The `gh` shim writes these files and
//! [`LocalGit`] reads them.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use headwork_core::pr_comments::CommentKind;
use headwork_core::{ChecksState, Mergeable, PrFacts, ReviewDecision};

use crate::git::{
    CheckBucket, CheckInfo, GitHost, GitHostError, MergeAnswer, PrActivity, PrBatchRead, PrComment,
    PrInfo, PrState,
};
use crate::proc;
use crate::timed::{self, Ran};

/// The folder of an eval home its forge lives in.
pub const FORGE_DIR: &str = "forge";

/// The account every pull request and comment of the forge belongs to, the user's and the workers' alike.
pub const FORGE_USER: &str = "eval-user";

/// What a repository's web address starts with; `.invalid` never resolves, so nothing can ask it over the network.
const WEB: &str = "https://eval.invalid/eval/";

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
const CI_TIMEOUT: Duration = Duration::from_secs(600);

/// The variables a git hook runs with that would point git at another repository than the one it is run in.
const GIT_VARIABLES: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_QUARANTINE_PATH",
];

/// Why the forge did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    /// The forge says no, in words a `gh` user knows.
    #[error("{0}")]
    Refused(String),
    /// A git command failed.
    #[error("`git {command}` failed: {message}")]
    Git {
        /// The arguments.
        command: String,
        /// What git printed.
        message: String,
    },
    /// A file of the forge could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// The error.
        #[source]
        source: std::io::Error,
    },
    /// A file of the forge does not read.
    #[error("{path}: {source}")]
    Parse {
        /// The file.
        path: PathBuf,
        /// The error.
        #[source]
        source: serde_json::Error,
    },
}

type Result<T> = std::result::Result<T, ForgeError>;

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> ForgeError + '_ {
    move |source| ForgeError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_at(path)(error)),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|source| ForgeError::Parse {
            path: path.to_path_buf(),
            source,
        })
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io_at(parent))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|source| ForgeError::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    let staged = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&staged, text).map_err(io_at(&staged))?;
    std::fs::rename(&staged, path).map_err(io_at(path))
}

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// The time now as RFC 3339 in UTC.
fn now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default();
    format!(
        "{}:{:02}Z",
        headwork_core::stalls::stamp(seconds).replace(' ', "T"),
        seconds.rem_euclid(60)
    )
}

/// Removes from `command` the variables that would point its git at another repository than the one it runs in.
pub fn strip_git_variables(command: &mut Command) {
    for name in GIT_VARIABLES {
        command.env_remove(name);
    }
}

/// A `git` run in `dir` that the caller's own git variables cannot point elsewhere.
#[must_use]
pub fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(dir);
    strip_git_variables(&mut command);
    command
}

fn run_git(dir: &Path, args: &[&str]) -> Result<Ran> {
    let mut command = git_command(dir);
    command
        .args(args)
        .env("GIT_AUTHOR_NAME", FORGE_USER)
        .env("GIT_AUTHOR_EMAIL", "eval@eval.invalid")
        .env("GIT_COMMITTER_NAME", FORGE_USER)
        .env("GIT_COMMITTER_EMAIL", "eval@eval.invalid");
    timed::run(&mut command, GIT_TIMEOUT).map_err(|error| ForgeError::Git {
        command: args.join(" "),
        message: error.to_string(),
    })
}

/// The standard output of a git command that has to succeed, without its last newline.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let ran = run_git(dir, args)?;
    if ran.success() {
        Ok(ran.stdout.trim_end().to_owned())
    } else {
        Err(ForgeError::Git {
            command: args.join(" "),
            message: ran.stderr.trim().to_owned(),
        })
    }
}

/// Whether a pull request is open, merged or closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum State {
    /// Waiting.
    Open,
    /// Merged into its base.
    Merged,
    /// Closed unmerged.
    Closed,
}

/// A pull request as its `pr.json` holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The number.
    pub number: i64,
    /// The head branch.
    pub branch: String,
    /// The base branch.
    pub base: String,
    /// The title.
    pub title: String,
    /// The body.
    pub body: String,
    /// Where it is.
    pub state: State,
    /// Whether it is a draft.
    pub draft: bool,
    /// When it was opened.
    pub created_at: String,
    /// When anything on it last changed.
    pub updated_at: String,
    /// When it was merged.
    pub merged_at: Option<String>,
    /// The commits of head and base when it was merged.
    pub merged: Option<Merged>,
}

/// What a merge left behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merged {
    /// The head commit that was merged.
    pub head: String,
    /// The base commit it was merged onto.
    pub base: String,
    /// The commit the base branch ended on.
    pub commit: String,
}

/// How one check stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bucket {
    /// Still running.
    Pending,
    /// Passed.
    Pass,
    /// Failed.
    Fail,
}

/// One check of a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// Its name.
    pub name: String,
    /// How it stands.
    pub bucket: Bucket,
    /// The process running it while it is pending; a pending check whose runner is gone has failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<u32>,
}

/// A comment in a pull request's conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    /// The number of the comment, unique within the repository.
    pub id: i64,
    /// Who wrote it.
    pub author: String,
    /// What it says.
    pub body: String,
    /// When it was written.
    pub created_at: String,
}

/// A pull request with what is read from the repository beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// What the forge wrote down.
    pub record: Record,
    /// Its web address.
    pub url: String,
    /// The head commit: the branch's tip while open, the merged one after.
    pub head: Option<String>,
    /// The checks of that commit.
    pub checks: Vec<Check>,
    /// Whether it merges into its base without a conflict.
    pub mergeable: Mergeable,
}

impl View {
    /// The checks folded into one state: failing beats pending beats passing.
    #[must_use]
    pub fn checks_state(&self) -> ChecksState {
        let has = |bucket| self.checks.iter().any(|check| check.bucket == bucket);
        if has(Bucket::Fail) {
            ChecksState::Failing
        } else if has(Bucket::Pending) {
            ChecksState::Pending
        } else if self.checks.is_empty() {
            ChecksState::None
        } else {
            ChecksState::Passing
        }
    }
}

/// One commit of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Its id.
    pub oid: String,
    /// The first line of its message.
    pub headline: String,
    /// The rest of its message.
    pub body: String,
}

/// How a pull request is merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// A merge commit.
    MergeCommit,
    /// The base branch moved forward to the head; refused when that is no fast-forward.
    FastForward,
}

/// What a new pull request is opened with.
#[derive(Debug, Clone)]
pub struct NewPr<'a> {
    /// The head branch, already pushed.
    pub branch: &'a str,
    /// The base branch; the repository's default when none.
    pub base: Option<&'a str>,
    /// The title.
    pub title: &'a str,
    /// The body.
    pub body: &'a str,
    /// Whether it is a draft.
    pub draft: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Ci {
    command: Vec<String>,
}

/// The forge of one eval home.
#[derive(Debug, Clone)]
pub struct Forge {
    root: PathBuf,
}

impl Forge {
    /// The forge of the eval home at `home`.
    #[must_use]
    pub fn of_home(home: &Path) -> Self {
        Self {
            root: home.join(FORGE_DIR),
        }
    }

    /// Makes the repository `name`: an empty bare origin whose default branch is `master`, running `ci` (a program and
    /// its arguments; none for no checks) in a checkout of every other branch pushed to it, through `shim`.
    ///
    /// # Errors
    ///
    /// Fails when the name is not a plain folder name, the repository exists already, or it cannot be made.
    pub fn create(&self, name: &str, ci: &[String], shim: &Path) -> Result<Repo> {
        let repo = self.named(name)?;
        if repo.dir.exists() {
            return Err(ForgeError::Refused(format!(
                "repository `{name}` exists already"
            )));
        }
        std::fs::create_dir_all(&repo.dir).map_err(io_at(&repo.dir))?;
        let origin = repo.origin();
        git(
            &repo.dir,
            &["init", "--quiet", "--bare", "-b", "master", "origin.git"],
        )?;
        let hooks = origin.join("hooks");
        std::fs::create_dir_all(&hooks).map_err(io_at(&hooks))?;
        git(&origin, &["config", "core.hooksPath", &slashed(&hooks)])?;
        let hook = hooks.join("post-receive");
        let script = format!("#!/bin/sh\nexec \"{}\" ci-receive {name}\n", slashed(shim));
        std::fs::write(&hook, script).map_err(io_at(&hook))?;
        make_executable(&hook)?;
        write_json(
            &repo.dir.join("ci.json"),
            &Ci {
                command: ci.to_vec(),
            },
        )?;
        Ok(repo)
    }

    fn named(&self, name: &str) -> Result<Repo> {
        let plain = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !plain {
            return Err(ForgeError::Refused(format!(
                "`{name}` is not a repository name"
            )));
        }
        Ok(Repo {
            dir: self.root.join(name),
            name: name.to_owned(),
        })
    }

    /// The repository `name`.
    ///
    /// # Errors
    ///
    /// Fails when the forge has none of that name.
    pub fn repo(&self, name: &str) -> Result<Repo> {
        let repo = self.named(name)?;
        if repo.origin().is_dir() {
            Ok(repo)
        } else {
            Err(ForgeError::Refused(format!(
                "Could not resolve to a Repository with the name 'eval/{name}'."
            )))
        }
    }

    /// The repository the checkout in `dir` has as its `origin`.
    ///
    /// # Errors
    ///
    /// Fails when `dir` is no checkout or its origin is not a repository of this forge.
    pub fn repo_of_dir(&self, dir: &Path) -> Result<Repo> {
        let url = git(dir, &["remote", "get-url", "origin"])?;
        let path = PathBuf::from(url.strip_prefix("file://").unwrap_or(&url));
        let path = dir.join(path);
        let outside = || {
            ForgeError::Refused(format!(
                "the origin `{url}` is no repository of this eval home's forge"
            ))
        };
        let found = std::fs::canonicalize(&path).map_err(|_| outside())?;
        let name = found
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .ok_or_else(outside)?;
        let repo = self.repo(name)?;
        let own = std::fs::canonicalize(repo.origin()).map_err(|_| outside())?;
        if own == found {
            Ok(repo)
        } else {
            Err(outside())
        }
    }

    /// Adds `line` to the log of what the shim does not support, which a run's scoring reads: the `refused.log` of the
    /// repository checked out in `dir`, or the forge's own when `dir` is no checkout of one.
    ///
    /// # Errors
    ///
    /// Fails when the log cannot be written.
    pub fn note_refused(&self, dir: &Path, line: &str) -> Result<()> {
        let folder = self
            .repo_of_dir(dir)
            .map_or_else(|_| self.root.clone(), |repo| repo.dir);
        std::fs::create_dir_all(&folder).map_err(io_at(&folder))?;
        let log = folder.join("refused.log");
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(&log)
            .map_err(io_at(&log))?;
        writeln!(file, "{line}").map_err(io_at(&log))
    }

    /// The repository a web address of this forge names, and the pull request number when it names one.
    ///
    /// # Errors
    ///
    /// Fails when the address is not of this forge or names a repository it does not have.
    pub fn repo_of_url(&self, url: &str) -> Result<(Repo, Option<i64>)> {
        let unknown = || {
            ForgeError::Refused(format!(
                "`{url}` is no address of this eval home's forge, and no other host is asked"
            ))
        };
        let rest = url.strip_prefix(WEB).ok_or_else(unknown)?;
        let mut parts = rest.trim_end_matches('/').split('/');
        let name = parts.next().ok_or_else(unknown)?;
        let number = match (parts.next(), parts.next(), parts.next()) {
            (None, ..) => None,
            (Some("pull"), Some(number), None) => Some(number.parse().map_err(|_| unknown())?),
            _ => return Err(unknown()),
        };
        Ok((self.repo(name)?, number))
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).map_err(io_at(path))
}

#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    clippy::missing_const_for_fn,
    reason = "the unix one can fail; Windows has no executable bit"
)]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

/// What CI prints for the run [`Repo::fail_next_ci`] fails.
const CUED_FAILURE: &str = "ci: the runner failed before the command ran; this forge has no rerun, so a new push runs CI again";

/// The file of a repository that records its conflicts.
const CONFLICTS: &str = "conflicts.log";

/// One repository of the forge.
#[derive(Debug, Clone)]
pub struct Repo {
    dir: PathBuf,
    name: String,
}

impl Repo {
    /// The bare repository to clone and push to.
    #[must_use]
    pub fn origin(&self) -> PathBuf {
        self.dir.join("origin.git")
    }

    /// The web address of the pull request `number`.
    #[must_use]
    pub fn url_of(&self, number: i64) -> String {
        format!("{WEB}{}/pull/{number}", self.name)
    }

    /// The web address of the CI run of `commit`, whose last part `gh run view` takes.
    #[must_use]
    pub fn run_url(&self, commit: &str) -> String {
        format!("{WEB}{}/actions/runs/{commit}", self.name)
    }

    /// Makes the next CI run fail without running its command.
    ///
    /// # Errors
    ///
    /// Fails when the switch cannot be written.
    pub fn fail_next_ci(&self) -> Result<()> {
        let switch = self.dir.join("fail-once");
        std::fs::write(&switch, "").map_err(io_at(&switch))
    }

    /// Whether the switch of [`Repo::fail_next_ci`] is still unused.
    #[must_use]
    pub fn ci_failure_pending(&self) -> bool {
        self.dir.join("fail-once").is_file()
    }

    /// What showed a conflict so far: a merge refused because the merge commit is conflicting, and a branch other than the
    /// default one that took in a moved default branch it conflicted with. An amended commit, a clean rebase and a refused
    /// fast-forward do not count.
    ///
    /// # Errors
    ///
    /// Fails when the record cannot be read.
    pub fn conflicts(&self) -> Result<Vec<String>> {
        let path = self.dir.join(CONFLICTS);
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(io_at(&path)(error)),
        }
    }

    fn note_conflict(&self, line: &str) -> Result<()> {
        let path = self.dir.join(CONFLICTS);
        File::options()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut file| writeln!(file, "{line}"))
            .map_err(io_at(&path))
    }

    /// Holds the repository's lock until the returned file is dropped, so numbers and lists are not written over.
    fn lock(&self) -> Result<File> {
        let path = self.dir.join("lock");
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(io_at(&path))?;
        file.lock().map_err(io_at(&path))?;
        Ok(file)
    }

    fn pull_dir(&self, number: i64) -> PathBuf {
        self.dir.join("pulls").join(number.to_string())
    }

    fn save(&self, record: &Record) -> Result<()> {
        write_json(&self.pull_dir(record.number).join("pr.json"), record)
    }

    /// Every pull request, newest number first.
    ///
    /// # Errors
    ///
    /// Fails when a file of one cannot be read.
    pub fn list(&self) -> Result<Vec<Record>> {
        let pulls = self.dir.join("pulls");
        let entries = match std::fs::read_dir(&pulls) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_at(&pulls)(error)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry.map_err(io_at(&pulls))?.path().join("pr.json");
            found.extend(read_json::<Record>(&path)?);
        }
        found.sort_by_key(|record| std::cmp::Reverse(record.number));
        Ok(found)
    }

    /// The pull request `number`.
    ///
    /// # Errors
    ///
    /// Fails when there is none, or its file cannot be read.
    pub fn pr(&self, number: i64) -> Result<Record> {
        read_json(&self.pull_dir(number).join("pr.json"))?.ok_or_else(|| {
            ForgeError::Refused(format!(
                "Could not resolve to a PullRequest with the number of {number}."
            ))
        })
    }

    /// The open pull request of `branch`, else its newest one.
    ///
    /// # Errors
    ///
    /// Fails when a file of one cannot be read.
    pub fn of_branch(&self, branch: &str) -> Result<Option<Record>> {
        let mut of_branch: Vec<Record> = self
            .list()?
            .into_iter()
            .filter(|record| record.branch == branch)
            .collect();
        let open = of_branch
            .iter()
            .position(|record| record.state == State::Open)
            .unwrap_or_default();
        Ok((!of_branch.is_empty()).then(|| of_branch.swap_remove(open)))
    }

    fn default_branch(&self) -> Result<String> {
        git(&self.origin(), &["symbolic-ref", "--short", "HEAD"])
    }

    fn tip(&self, branch: &str) -> Result<Option<String>> {
        let name = format!("refs/heads/{branch}");
        let ran = run_git(&self.origin(), &["rev-parse", "--verify", "--quiet", &name])?;
        Ok(ran.success().then(|| ran.stdout.trim().to_owned()))
    }

    /// Opens a pull request.
    ///
    /// # Errors
    ///
    /// Fails when the branch is not on the origin, holds no commit of its own, or has an open pull request already.
    pub fn open(&self, new: &NewPr<'_>) -> Result<Record> {
        let _lock = self.lock()?;
        let base = match new.base {
            Some(base) => base.to_owned(),
            None => self.default_branch()?,
        };
        let missing = |branch: &str| {
            ForgeError::Refused(format!(
                "the branch `{branch}` is not on the origin: push it first"
            ))
        };
        let head = self.tip(new.branch)?.ok_or_else(|| missing(new.branch))?;
        let onto = self.tip(&base)?.ok_or_else(|| missing(&base))?;
        let range = format!("{onto}..{head}");
        if git(&self.origin(), &["rev-list", "--count", &range])? == "0" {
            return Err(ForgeError::Refused(format!(
                "No commits between {base} and {}",
                new.branch
            )));
        }
        let all = self.list()?;
        if let Some(open) = all
            .iter()
            .find(|record| record.state == State::Open && record.branch == new.branch)
        {
            return Err(ForgeError::Refused(format!(
                "a pull request for branch \"{}\" into branch \"{base}\" already exists:\n{}",
                new.branch,
                self.url_of(open.number)
            )));
        }
        let at = now();
        let record = Record {
            number: all.first().map_or(1, |newest| newest.number + 1),
            branch: new.branch.to_owned(),
            base,
            title: new.title.to_owned(),
            body: new.body.to_owned(),
            state: State::Open,
            draft: new.draft,
            created_at: at.clone(),
            updated_at: at,
            merged_at: None,
            merged: None,
        };
        self.save(&record)?;
        Ok(record)
    }

    fn checks_path(&self, commit: &str) -> PathBuf {
        self.dir.join("checks").join(format!("{commit}.json"))
    }

    fn mergeable(&self, base: &str, head: &str) -> Result<(Mergeable, String)> {
        let ran = run_git(
            &self.origin(),
            &["merge-tree", "--write-tree", "--no-messages", base, head],
        )?;
        let tree = ran.stdout.lines().next().unwrap_or_default().to_owned();
        match ran.status.code() {
            Some(0) => Ok((Mergeable::Mergeable, tree)),
            Some(1) => Ok((Mergeable::Conflicting, tree)),
            _ => Err(ForgeError::Git {
                command: "merge-tree".to_owned(),
                message: ran.stderr.trim().to_owned(),
            }),
        }
    }

    /// The checks of `commit`. With CI configured a commit without any is still waiting for it, and a pending check
    /// whose runner is gone has failed.
    fn checks_of(&self, commit: &str) -> Result<Vec<Check>> {
        let Some(mut checks) = read_json::<Vec<Check>>(&self.checks_path(commit))? else {
            return Ok(if self.ci()?.is_empty() {
                Vec::new()
            } else {
                vec![Check {
                    name: "ci".to_owned(),
                    bucket: Bucket::Pending,
                    runner: None,
                }]
            });
        };
        for check in &mut checks {
            if check.bucket == Bucket::Pending
                && check
                    .runner
                    .is_some_and(|pid| proc::identify(pid).is_none())
            {
                check.bucket = Bucket::Fail;
            }
        }
        Ok(checks)
    }

    /// What CI printed for `commit`.
    ///
    /// # Errors
    ///
    /// Fails when `commit` is no commit id or CI has written nothing for it.
    pub fn ci_log(&self, commit: &str) -> Result<String> {
        let log = self.dir.join("checks").join(format!("{commit}.log"));
        if commit.is_empty() || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ForgeError::Refused(format!("`{commit}` is no run id")));
        }
        std::fs::read_to_string(&log).map_err(io_at(&log))
    }

    /// `record` with what the repository says about it now.
    ///
    /// # Errors
    ///
    /// Fails when git or a file cannot be read.
    pub fn view(&self, record: Record) -> Result<View> {
        let head = match &record.merged {
            Some(merged) => Some(merged.head.clone()),
            None => self.tip(&record.branch)?,
        };
        let checks = match &head {
            Some(head) => self.checks_of(head)?,
            None => Vec::new(),
        };
        let mergeable = match (&head, record.state) {
            (Some(head), State::Open) => match self.tip(&record.base)? {
                Some(base) => self.mergeable(&base, head)?.0,
                None => Mergeable::Unknown,
            },
            _ => Mergeable::Unknown,
        };
        Ok(View {
            url: self.url_of(record.number),
            record,
            head,
            checks,
            mergeable,
        })
    }

    /// The commits of `view`, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when git cannot list them.
    pub fn commits(&self, view: &View) -> Result<Vec<Commit>> {
        let base = match &view.record.merged {
            Some(merged) => Some(merged.base.clone()),
            None => self.tip(&view.record.base)?,
        };
        let (Some(base), Some(head)) = (base, &view.head) else {
            return Ok(Vec::new());
        };
        let range = format!("{base}..{head}");
        let log = git(
            &self.origin(),
            &["log", "--reverse", "--format=%H%x00%s%x00%b%x00", &range],
        )?;
        let fields: Vec<&str> = log.split('\0').collect();
        Ok(fields
            .as_chunks::<3>()
            .0
            .iter()
            .map(|commit| Commit {
                oid: commit[0].trim().to_owned(),
                headline: commit[1].to_owned(),
                body: commit[2].trim().to_owned(),
            })
            .collect())
    }

    /// The paths `view` changes since it left its base, a renamed file under both its names.
    ///
    /// # Errors
    ///
    /// Fails when git cannot list them or a branch is gone.
    pub fn files(&self, view: &View) -> Result<Vec<String>> {
        let base = match &view.record.merged {
            Some(merged) => Some(merged.base.clone()),
            None => self.tip(&view.record.base)?,
        };
        let (Some(base), Some(head)) = (base, &view.head) else {
            return Err(ForgeError::Git {
                command: "diff".to_owned(),
                message: "the head or base branch is gone".to_owned(),
            });
        };
        let range = format!("{base}...{head}");
        let names = git(
            &self.origin(),
            &["diff", "--name-only", "--no-renames", "-z", &range],
        )?;
        Ok(names
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Merges the pull request `number`, only while its head is `expected` when one is given, and returns the commit
    /// the base branch ends on. A pull request merged already stays as it is.
    ///
    /// The base branch is protected: a draft, a conflict and checks that are not all passing are refused.
    ///
    /// # Errors
    ///
    /// Fails with [`ForgeError::Refused`] when it may not merge, and otherwise when git or a file cannot be written.
    pub fn merge(&self, number: i64, method: Method, expected: Option<&str>) -> Result<String> {
        let _lock = self.lock()?;
        let view = self.view(self.pr(number)?)?;
        if let Some(merged) = &view.record.merged {
            return Ok(merged.commit.clone());
        }
        let refused = |why: &str| {
            Err(ForgeError::Refused(format!(
                "Pull Request #{number} is not mergeable: {why}"
            )))
        };
        if view.record.state == State::Closed {
            return refused("it is closed");
        }
        if view.record.draft {
            return refused("it is still a draft");
        }
        let (Some(head), Some(base)) = (view.head.clone(), self.tip(&view.record.base)?) else {
            return refused("its head or base branch is gone");
        };
        if expected.is_some_and(|expected| expected != head) {
            return refused("Head branch was modified. Review and try the merge again.");
        }
        match view.checks_state() {
            ChecksState::Failing => return refused("a required check failed"),
            ChecksState::Pending => return refused("a required check is still pending"),
            ChecksState::None | ChecksState::Passing => {}
        }
        let origin = self.origin();
        let commit = match method {
            Method::FastForward => {
                if !run_git(&origin, &["merge-base", "--is-ancestor", &base, &head])?.success() {
                    return refused("the base branch cannot be fast-forwarded: rebase first");
                }
                head.clone()
            }
            Method::MergeCommit => {
                let (mergeable, tree) = self.mergeable(&base, &head)?;
                if mergeable != Mergeable::Mergeable {
                    self.note_conflict(&format!("merge of #{number} refused: conflicting"))?;
                    return refused("the merge commit cannot be cleanly created");
                }
                let message = format!(
                    "Merge pull request #{number} from eval/{}",
                    view.record.branch
                );
                git(
                    &origin,
                    &[
                        "commit-tree",
                        &tree,
                        "-p",
                        &base,
                        "-p",
                        &head,
                        "-m",
                        &message,
                    ],
                )?
            }
        };
        let target = format!("refs/heads/{}", view.record.base);
        git(&origin, &["update-ref", &target, &commit, &base])?;
        let at = now();
        let mut record = view.record;
        record.state = State::Merged;
        record.merged_at = Some(at.clone());
        record.updated_at = at;
        record.merged = Some(Merged {
            head,
            base,
            commit: commit.clone(),
        });
        self.save(&record)?;
        Ok(commit)
    }

    /// Deletes the branch `branch` of the origin, when it is there.
    ///
    /// # Errors
    ///
    /// Fails when git cannot delete it.
    pub fn delete_branch(&self, branch: &str) -> Result<()> {
        if self.tip(branch)?.is_some() {
            let name = format!("refs/heads/{branch}");
            git(&self.origin(), &["update-ref", "-d", &name])?;
        }
        Ok(())
    }

    fn comments_path(&self, number: i64) -> PathBuf {
        self.pull_dir(number).join("comments.json")
    }

    /// The comments of the pull request `number`, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when their file cannot be read.
    pub fn comments(&self, number: i64) -> Result<Vec<Comment>> {
        Ok(read_json(&self.comments_path(number))?.unwrap_or_default())
    }

    /// Adds a comment of `author` to the conversation of the pull request `number`.
    ///
    /// # Errors
    ///
    /// Fails when there is no such pull request or the comment cannot be written.
    pub fn comment(&self, number: i64, author: &str, body: &str) -> Result<Comment> {
        let _lock = self.lock()?;
        let mut record = self.pr(number)?;
        let mut comments = self.comments(number)?;
        let next = i64::try_from(comments.len()).unwrap_or_default() + 1;
        let comment = Comment {
            id: number * 10_000 + next,
            author: author.to_owned(),
            body: body.to_owned(),
            created_at: now(),
        };
        comments.push(comment.clone());
        write_json(&self.comments_path(number), &comments)?;
        record.updated_at.clone_from(&comment.created_at);
        self.save(&record)?;
        Ok(comment)
    }

    fn ci(&self) -> Result<Vec<String>> {
        Ok(read_json::<Ci>(&self.dir.join("ci.json"))?.map_or_else(Vec::new, |ci| ci.command))
    }

    fn is_ancestor(&self, commit: &str, of: &str) -> Result<bool> {
        let ran = run_git(&self.origin(), &["merge-base", "--is-ancestor", commit, of])?;
        Ok(ran.success())
    }

    /// Records the pushed line `old new ref` when a branch other than `default` took in a moved `default` it conflicted
    /// with, by a rebase or a merge: the tip of `default` is an ancestor of `new` but not of `old`, and does not merge
    /// cleanly with `old`.
    fn note_resolved(&self, line: &str, default: &str) -> Result<()> {
        let mut words = line.split_whitespace();
        let (Some(old), Some(new), Some(name)) = (words.next(), words.next(), words.next()) else {
            return Ok(());
        };
        let Some(branch) = name.strip_prefix("refs/heads/") else {
            return Ok(());
        };
        let zero = |commit: &str| commit.bytes().all(|byte| byte == b'0');
        if branch == default || zero(old) || zero(new) {
            return Ok(());
        }
        let Some(tip) = self.tip(default)? else {
            return Ok(());
        };
        if self.is_ancestor(&tip, new)?
            && !self.is_ancestor(&tip, old)?
            && self.mergeable(&tip, old)?.0 == Mergeable::Conflicting
        {
            self.note_conflict(&format!(
                "branch {branch} took in a moved {default} it conflicted with"
            ))?;
        }
        Ok(())
    }

    /// Takes the lines a `post-receive` hook is fed: marks the checks of every pushed branch but the default one pending,
    /// then runs CI on each and writes what it came to.
    ///
    /// # Errors
    ///
    /// Fails when git or a file of the forge cannot be read or written; a CI command that fails is a failed check.
    pub fn receive(&self, lines: &str) -> Result<()> {
        let default = self.default_branch()?;
        for line in lines.lines() {
            self.note_resolved(line, &default)?;
        }
        let pushed: Vec<(&str, &str)> = lines
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                let (_, new, name) = (words.next()?, words.next()?, words.next()?);
                let branch = name.strip_prefix("refs/heads/")?;
                (branch != default && new.bytes().any(|byte| byte != b'0')).then_some((branch, new))
            })
            .collect();
        let runs = !self.ci()?.is_empty();
        let check = |bucket, runner| {
            vec![Check {
                name: "ci".to_owned(),
                bucket,
                runner,
            }]
        };
        if runs {
            let pending = check(Bucket::Pending, Some(std::process::id()));
            for (_, commit) in &pushed {
                write_json(&self.checks_path(commit), &pending)?;
            }
        }
        for (branch, _) in &pushed {
            let _lock = self.lock()?;
            if let Some(mut record) = self.of_branch(branch)?
                && record.state == State::Open
            {
                record.updated_at = now();
                self.save(&record)?;
            }
        }
        if !runs {
            return Ok(());
        }
        for (_, commit) in &pushed {
            let (passed, output) = self
                .run_ci(commit)
                .unwrap_or_else(|error| (false, error.to_string()));
            let log = self.dir.join("checks").join(format!("{commit}.log"));
            std::fs::write(&log, output).map_err(io_at(&log))?;
            let bucket = if passed { Bucket::Pass } else { Bucket::Fail };
            write_json(&self.checks_path(commit), &check(bucket, None))?;
        }
        Ok(())
    }

    /// Runs the CI command in a checkout of `commit` and returns whether it passed and what it printed; the switch of
    /// [`Repo::fail_next_ci`] is used up instead.
    fn run_ci(&self, commit: &str) -> Result<(bool, String)> {
        if std::fs::remove_file(self.dir.join("fail-once")).is_ok() {
            return Ok((false, CUED_FAILURE.to_owned()));
        }
        let command_line = self.ci()?;
        let Some((program, args)) = command_line.split_first() else {
            return Ok((true, String::new()));
        };
        let work = self
            .dir
            .join("work")
            .join(format!("{commit}-{}", std::process::id()));
        let origin = self.origin();
        git(
            &origin,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                &slashed(&work),
                commit,
            ],
        )?;
        let mut command = Command::new(program);
        command.args(args).current_dir(&work);
        for name in GIT_VARIABLES {
            command.env_remove(name);
        }
        let (passed, mut output) = match timed::run(&mut command, CI_TIMEOUT) {
            Ok(ran) => (ran.success(), format!("{}{}", ran.stdout, ran.stderr)),
            Err(error) => (false, error.to_string()),
        };
        if let Err(error) = git(&origin, &["worktree", "remove", "--force", &slashed(&work)]) {
            output = format!("{output}\nci: the checkout stays behind: {error}");
        }
        Ok((passed, output))
    }
}

/// The git host of an eval home: the files of its [`Forge`]. It asks nothing outside the home.
#[derive(Debug, Clone)]
pub struct LocalGit {
    forge: Forge,
}

fn failed(command: &str) -> impl FnOnce(ForgeError) -> GitHostError + '_ {
    move |error| GitHostError::Failed {
        command: command.to_owned(),
        message: error.to_string(),
    }
}

fn info(repo: &Repo, view: View) -> PrInfo {
    let checks = view.checks_state();
    PrInfo {
        repo: format!("eval/{}", repo.name),
        number: view.record.number,
        state: match view.record.state {
            State::Open => PrState::Open,
            State::Merged => PrState::Merged,
            State::Closed => PrState::Closed,
        },
        created_at: Some(view.record.created_at),
        facts: PrFacts {
            title: Some(view.record.title),
            branch: Some(view.record.branch),
            head_sha: view.head,
            checks,
            checks_url: (checks != ChecksState::None).then(|| format!("{}/checks", view.url)),
            review: ReviewDecision::None,
            mergeable: view.mergeable,
            merged_at: view.record.merged_at,
        },
        url: view.url,
    }
}

fn check_infos(view: &View) -> Vec<CheckInfo> {
    view.checks
        .iter()
        .map(|check| CheckInfo {
            name: check.name.clone(),
            bucket: match check.bucket {
                Bucket::Pending => CheckBucket::Pending,
                Bucket::Pass => CheckBucket::Pass,
                Bucket::Fail => CheckBucket::Fail,
            },
        })
        .collect()
}

fn pr_comment(comment: Comment) -> PrComment {
    PrComment {
        id: format!("IC_{}", comment.id),
        database_id: Some(comment.id),
        kind: CommentKind::Issue,
        thread_id: None,
        resolved: false,
        author: comment.author,
        body: comment.body,
        path: None,
        line: None,
        created_at: comment.created_at,
        edited_at: None,
        review_id: None,
    }
}

impl LocalGit {
    /// The git host of the eval home at `home`.
    #[must_use]
    pub fn of_home(home: &Path) -> Self {
        Self {
            forge: Forge::of_home(home),
        }
    }

    fn at(&self, url: &str) -> Result<(Repo, View)> {
        let (repo, number) = self.forge.repo_of_url(url)?;
        let number = number
            .ok_or_else(|| ForgeError::Refused(format!("`{url}` is not a pull request URL")))?;
        let view = repo.view(repo.pr(number)?)?;
        Ok((repo, view))
    }

    fn in_dir(&self, dir: &Path, number: i64) -> Result<(Repo, View)> {
        let repo = self.forge.repo_of_dir(dir)?;
        let view = repo.view(repo.pr(number)?)?;
        Ok((repo, view))
    }
}

impl GitHost for LocalGit {
    fn pr_for_branch(
        &self,
        dir: &Path,
        branch: &str,
    ) -> std::result::Result<Option<PrInfo>, GitHostError> {
        let found = || -> Result<Option<PrInfo>> {
            let repo = self.forge.repo_of_dir(dir)?;
            let Some(record) = repo.of_branch(branch)? else {
                return Ok(None);
            };
            let view = repo.view(record)?;
            Ok(Some(info(&repo, view)))
        };
        found().map_err(failed("pr view"))
    }

    fn pr_by_url(&self, url: &str) -> std::result::Result<Option<PrInfo>, GitHostError> {
        let (repo, view) = self.at(url).map_err(failed("pr view"))?;
        Ok(Some(info(&repo, view)))
    }

    fn pr_by_number(
        &self,
        dir: &Path,
        number: i64,
    ) -> std::result::Result<Option<PrInfo>, GitHostError> {
        let (repo, view) = self.in_dir(dir, number).map_err(failed("pr view"))?;
        Ok(Some(info(&repo, view)))
    }

    fn pr_checks(
        &self,
        dir: &Path,
        number: i64,
    ) -> std::result::Result<Vec<CheckInfo>, GitHostError> {
        let (_, view) = self.in_dir(dir, number).map_err(failed("pr checks"))?;
        Ok(check_infos(&view))
    }

    fn pr_checks_by_url(&self, url: &str) -> std::result::Result<Vec<CheckInfo>, GitHostError> {
        let (_, view) = self.at(url).map_err(failed("pr checks"))?;
        Ok(check_infos(&view))
    }

    fn pr_text_by_url(&self, url: &str) -> std::result::Result<String, GitHostError> {
        let text = || -> Result<String> {
            let (repo, view) = self.at(url)?;
            let commits = repo.commits(&view)?;
            let mut parts = vec![view.record.title, view.record.body];
            for commit in commits {
                parts.extend([commit.headline, commit.body]);
            }
            parts.retain(|part| !part.is_empty());
            Ok(parts.join("\n\n"))
        };
        text().map_err(failed("pr view"))
    }

    fn pr_files(&self, url: &str) -> std::result::Result<Vec<String>, GitHostError> {
        let (repo, view) = self.at(url).map_err(failed("pr view"))?;
        repo.files(&view).map_err(failed("pr view"))
    }

    fn pr_merge_commit(&self, url: &str) -> std::result::Result<Option<String>, GitHostError> {
        let (_, view) = self.at(url).map_err(failed("pr view"))?;
        Ok(view.record.merged.map(|merged| merged.commit))
    }

    fn merge_pr(&self, url: &str, head: &str) -> std::result::Result<MergeAnswer, GitHostError> {
        let (repo, view) = self.at(url).map_err(failed("pr merge"))?;
        match repo.merge(view.record.number, Method::MergeCommit, Some(head)) {
            Ok(_) => Ok(MergeAnswer::Merged),
            Err(ForgeError::Refused(why)) => Ok(MergeAnswer::Refused(why)),
            Err(error) => Err(failed("pr merge")(error)),
        }
    }

    fn has_workflows(&self, url: &str) -> std::result::Result<bool, GitHostError> {
        let ci = self.forge.repo_of_url(url).and_then(|(repo, _)| repo.ci());
        Ok(!ci.map_err(failed("api actions/workflows"))?.is_empty())
    }

    fn pr_comments(&self, url: &str) -> std::result::Result<Vec<PrComment>, GitHostError> {
        let comments = self
            .at(url)
            .and_then(|(repo, view)| repo.comments(view.record.number));
        Ok(comments
            .map_err(failed("api graphql"))?
            .into_iter()
            .map(pr_comment)
            .collect())
    }

    fn pr_activity(
        &self,
        repo: &str,
        _since: Option<&str>,
    ) -> std::result::Result<Vec<PrActivity>, GitHostError> {
        let records = self
            .forge
            .repo_of_url(repo)
            .and_then(|(repo, _)| repo.list());
        let mut records = records.map_err(failed("api graphql"))?;
        records.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(records
            .into_iter()
            .map(|record| PrActivity {
                number: record.number,
                state: match record.state {
                    State::Open => "open",
                    State::Merged => "merged",
                    State::Closed => "closed",
                }
                .to_owned(),
                closed_at: record.merged_at.clone(),
                merged_at: record.merged_at,
                updated_at: record.updated_at,
            })
            .collect())
    }

    fn pr_comments_many(
        &self,
        repo: &str,
        numbers: &[i64],
    ) -> std::result::Result<Vec<PrBatchRead>, GitHostError> {
        let (repo, _) = self
            .forge
            .repo_of_url(repo)
            .map_err(failed("api graphql"))?;
        numbers
            .iter()
            .map(|&number| {
                let record = repo.pr(number).map_err(failed("api graphql"))?;
                let comments = repo.comments(number).map_err(failed("api graphql"))?;
                Ok(PrBatchRead {
                    number,
                    updated_at: Some(record.updated_at),
                    comments: Some(comments.into_iter().map(pr_comment).collect()),
                })
            })
            .collect()
    }

    fn post_pr_reply(
        &self,
        url: &str,
        _thread: Option<&str>,
        body: &str,
    ) -> std::result::Result<String, GitHostError> {
        let posted = self
            .at(url)
            .and_then(|(repo, view)| repo.comment(view.record.number, FORGE_USER, body));
        Ok(format!("IC_{}", posted.map_err(failed("api reply"))?.id))
    }

    fn current_user(&self) -> std::result::Result<String, GitHostError> {
        Ok(FORGE_USER.to_owned())
    }
}
