//! The git host (design section 4.2): the pull request of a task's branch. [`Gh`] asks the `gh` CLI;
//! [`FakeGit`] answers from memory for tests.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;

use crate::timed::{self, TimedError};

/// Why the git host could not answer.
#[derive(Debug, thiserror::Error)]
pub enum GitHostError {
    /// `gh` could not be run.
    #[error("running gh: {0}")]
    Run(#[source] std::io::Error),
    /// `gh` answered with a failure.
    #[error("`gh {command}` failed: {message}")]
    Failed {
        /// The arguments.
        command: String,
        /// What `gh` printed.
        message: String,
    },
    /// `gh`'s answer did not parse.
    #[error("`gh {command}` printed something unexpected: {source}")]
    Parse {
        /// The arguments.
        command: String,
        /// The parser's error.
        #[source]
        source: serde_json::Error,
    },
}

/// Where a pull request is: the one vocabulary the store and the graph use too.
pub use headwork_core::PullState as PrState;

pub use headwork_core::PrFacts;
use headwork_core::{ChecksState, Mergeable, ReviewDecision};

/// A pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrInfo {
    /// `owner/name`.
    pub repo: String,
    /// The number.
    pub number: i64,
    /// The URL.
    pub url: String,
    /// Where it is.
    pub state: PrState,
    /// When it was opened, as the host writes it (RFC 3339), when the host told.
    pub created_at: Option<String>,
    /// What the host says beyond the state: title, branch, checks, review, conflicts.
    pub facts: PrFacts,
}

/// How one check of a pull request stands, as the host buckets it.
pub use headwork_core::wait::CheckBucket;

/// One check of a pull request.
pub use headwork_core::wait::CheckFact as CheckInfo;

/// A git host that knows pull requests.
pub trait GitHost: fmt::Debug {
    /// Whether the host can be asked about a repository whose `origin` is `origin_url`.
    fn serves_origin(&self, origin_url: &str) -> bool {
        headwork_core::backlog::is_github_origin(origin_url)
    }

    /// The newest pull request whose head is `branch`, looked up from the repository checked out in `dir`.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer; a branch without a pull request is `Ok(None)`. A
    /// repository or pull request the host cannot resolve is an error, never `Ok(None)`.
    fn pr_for_branch(&self, dir: &Path, branch: &str) -> Result<Option<PrInfo>, GitHostError>;

    /// The pull request at `url`, as it stands now; the URL's host (github.com or a GitHub Enterprise one) picks where
    /// to ask.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer, including when it cannot resolve the URL's repository or
    /// pull request: a URL that once named a pull request and no longer resolves is something to look into, not a
    /// pull request that never was.
    fn pr_by_url(&self, url: &str) -> Result<Option<PrInfo>, GitHostError>;

    /// The pull request `number` of the repository checked out in `dir`, as it stands now.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer; a number the host does not know is an error too.
    fn pr_by_number(&self, dir: &Path, number: i64) -> Result<Option<PrInfo>, GitHostError>;

    /// The checks of pull request `number` of the repository checked out in `dir`; empty while none has reported.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer.
    fn pr_checks(&self, dir: &Path, number: i64) -> Result<Vec<CheckInfo>, GitHostError>;

    /// The checks of the pull request at `url`, whatever repository is checked out; empty while none has reported.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer.
    fn pr_checks_by_url(&self, url: &str) -> Result<Vec<CheckInfo>, GitHostError>;

    /// What the pull request at `url` says about itself: its title, its body and the messages of its commits, joined by
    /// blank lines; the text a `backlog #N` is looked for in.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer.
    fn pr_text_by_url(&self, url: &str) -> Result<String, GitHostError>;
}

/// How many pull requests of a repository one `gh pr list` of a snapshot reads.
const LIST_LIMIT: usize = 100;

const PR_FIELDS: &str = "number,state,url,createdAt,title,headRefName,headRefOid,statusCheckRollup,reviewDecision,mergeable,mergedAt";

/// What one `gh pr list` of a repository found.
#[derive(Debug, Clone)]
struct Listed {
    prs: Vec<PrInfo>,
    complete: bool,
}

type Snapshot = Arc<Mutex<BTreeMap<String, Option<Listed>>>>;

/// The `gh` CLI.
#[derive(Debug, Clone)]
pub struct Gh {
    program: String,
    snapshot: Option<Snapshot>,
}

impl Gh {
    /// Runs `program`, normally `gh`.
    #[must_use]
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            snapshot: None,
        }
    }

    /// Like [`Gh::default`], but answering [`GitHost::pr_for_branch`] and [`GitHost::pr_by_url`] from one `gh pr list` per
    /// github.com repository, kept as long as this value lives: for a program that makes many lookups at one moment, such as
    /// a tick. A pull request the list does not show (a list cut at its limit, a host other than github.com) is asked for
    /// with `gh pr view` as before.
    #[must_use]
    pub fn snapshotting() -> Self {
        Self {
            snapshot: Some(Arc::new(Mutex::new(BTreeMap::new()))),
            ..Self::default()
        }
    }

    fn listed(&self, repo: &str) -> Option<Listed> {
        let snapshot = self.snapshot.as_ref()?;
        let key = repo.to_ascii_lowercase();
        if let Ok(known) = snapshot.lock()
            && let Some(listed) = known.get(&key)
        {
            return listed.clone();
        }
        let listed = self.list(repo);
        if let Ok(mut known) = snapshot.lock() {
            known.insert(key, listed.clone());
        }
        listed
    }

    fn list(&self, repo: &str) -> Option<Listed> {
        let limit = LIST_LIMIT.to_string();
        let mut command = Command::new(&self.program);
        command.args([
            "pr", "list", "--repo", repo, "--state", "all", "--limit", &limit, "--json", PR_FIELDS,
        ]);
        let ran = timed::run(&mut command, GH_TIMEOUT).ok()?;
        if !ran.success() {
            return None;
        }
        let prs = parse_pr_list(&ran.stdout).ok()?;
        Some(Listed {
            complete: prs.len() < LIST_LIMIT,
            prs,
        })
    }

    fn listed_for_dir(&self, dir: &Path) -> Option<Listed> {
        self.snapshot.as_ref()?;
        let url = crate::gitfiles::dirs(dir)?.remote_url("origin").ok()??;
        if !url.contains("github.com") {
            return None;
        }
        self.listed(&headwork_core::guard::repo_from_url(&url)?)
    }
}

impl Default for Gh {
    fn default() -> Self {
        Self::new("gh")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPr {
    number: i64,
    state: String,
    url: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    head_ref_name: Option<String>,
    #[serde(default)]
    head_ref_oid: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<RollupEntry>>,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    mergeable: Option<String>,
    #[serde(default)]
    merged_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RollupEntry {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

/// Folds the `statusCheckRollup` of `gh pr view` into one state: failing beats pending beats passing; no entry is none.
fn checks_state_of(rollup: &[RollupEntry]) -> ChecksState {
    let mut state = ChecksState::None;
    for check in rollup {
        let word = |text: &Option<String>| text.as_deref().unwrap_or("").to_ascii_uppercase();
        let (status, conclusion, legacy) = (
            word(&check.status),
            word(&check.conclusion),
            word(&check.state),
        );
        let this = if matches!(
            conclusion.as_str(),
            "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
        ) || matches!(legacy.as_str(), "FAILURE" | "ERROR")
        {
            ChecksState::Failing
        } else if (!status.is_empty() && status != "COMPLETED")
            || matches!(legacy.as_str(), "PENDING" | "EXPECTED")
        {
            ChecksState::Pending
        } else {
            ChecksState::Passing
        };
        state = match (state, this) {
            (ChecksState::Failing, _) | (_, ChecksState::Failing) => ChecksState::Failing,
            (ChecksState::Pending, _) | (_, ChecksState::Pending) => ChecksState::Pending,
            _ => ChecksState::Passing,
        };
    }
    state
}

/// How long one `gh` call may take before it is ended and reported as a failure, so a hung `gh` never holds up the
/// tick or a close.
pub const GH_TIMEOUT: Duration = Duration::from_secs(60);

/// How long one `gh` call made inside a Claude Code hook may take.
///
/// A `gh pr merge` hook makes at most two such calls (the epic part's `gh pr checks` and the deletion rule's
/// `gh pr diff`), and both together stay under the 15 seconds `plugin/hooks/hooks.json` gives the hook, so a slow `gh`
/// ends as an error the guard refuses on, not as a killed hook that lets the call run.
pub const HOOK_GH_TIMEOUT: Duration = Duration::from_secs(6);

/// Turns what `gh pr view` left into the answer: the pull request, none when `gh` says there is none, or an error.
///
/// # Errors
///
/// Returns [`GitHostError::Failed`] when `gh` failed for any other reason and [`GitHostError::Parse`] when its JSON
/// does not read.
pub fn interpret_view(
    shown: &str,
    success: bool,
    stdout: &str,
    stderr: &str,
) -> Result<Option<PrInfo>, GitHostError> {
    if !success {
        let message = stderr.trim().to_owned();
        if means_no_pr(&message) {
            return Ok(None);
        }
        return Err(GitHostError::Failed {
            command: shown.to_owned(),
            message,
        });
    }
    parse_pr(stdout).map_or_else(
        |source| {
            Err(GitHostError::Parse {
                command: shown.to_owned(),
                source,
            })
        },
        |pr| Ok(Some(pr)),
    )
}

impl Gh {
    fn view(&self, dir: Option<&Path>, target: &str) -> Result<Option<PrInfo>, GitHostError> {
        let args = [
            "pr",
            "view",
            target,
            "--json",
            "number,state,url,createdAt,title,headRefName,headRefOid,statusCheckRollup,reviewDecision,mergeable,mergedAt",
        ];
        let shown = args.join(" ");
        let mut command = Command::new(&self.program);
        command.args(args);
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        let ran = timed::run(&mut command, GH_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => GitHostError::Run(source),
            TimedError::TimedOut { .. } => GitHostError::Failed {
                command: shown.clone(),
                message: error.to_string(),
            },
        })?;
        interpret_view(&shown, ran.success(), &ran.stdout, &ran.stderr)
    }
}

impl Gh {
    /// The checks of pull request `pr` (a number, URL or branch), or of the pull request of the branch checked out in `dir`
    /// when `pr` is `None`; empty while none has reported.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when `gh` cannot answer.
    pub fn checks(
        &self,
        dir: Option<&Path>,
        pr: Option<&str>,
    ) -> Result<Vec<CheckInfo>, GitHostError> {
        self.checks_within(dir, pr, GH_TIMEOUT)
    }

    /// [`Self::checks`], waiting at most `timeout`; a hook passes [`HOOK_GH_TIMEOUT`].
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when `gh` cannot answer in time.
    pub fn checks_within(
        &self,
        dir: Option<&Path>,
        pr: Option<&str>,
        timeout: Duration,
    ) -> Result<Vec<CheckInfo>, GitHostError> {
        let mut args = vec!["pr", "checks"];
        args.extend(pr);
        args.extend(["--json", "name,bucket"]);
        let shown = args.join(" ");
        let mut command = Command::new(&self.program);
        command.args(args);
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        let ran = timed::run(&mut command, timeout).map_err(|error| match error {
            TimedError::Start { source, .. } => GitHostError::Run(source),
            TimedError::TimedOut { .. } => GitHostError::Failed {
                command: shown.clone(),
                message: error.to_string(),
            },
        })?;
        interpret_checks(&shown, &ran.stdout, &ran.stderr)
    }
}

impl Gh {
    /// The files pull request `pr` (a number, URL or branch) deletes, or the pull request of the branch checked out in
    /// `dir` when `pr` is `None`, read from its diff; `repo` names another repository than the one in `dir`. It runs in
    /// a hook, so it waits at most [`HOOK_GH_TIMEOUT`].
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when `gh` cannot answer.
    pub fn deleted_files(
        &self,
        dir: Option<&Path>,
        pr: Option<&str>,
        repo: Option<&str>,
    ) -> Result<Vec<String>, GitHostError> {
        let mut args = vec!["pr", "diff"];
        args.extend(pr);
        if let Some(repo) = repo {
            args.extend(["--repo", repo]);
        }
        args.extend(["--color", "never"]);
        let shown = args.join(" ");
        let mut command = Command::new(&self.program);
        command.args(args);
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        let ran = timed::run(&mut command, HOOK_GH_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => GitHostError::Run(source),
            TimedError::TimedOut { .. } => GitHostError::Failed {
                command: shown.clone(),
                message: error.to_string(),
            },
        })?;
        if !ran.success() {
            return Err(GitHostError::Failed {
                command: shown,
                message: ran.stderr.trim().to_owned(),
            });
        }
        Ok(deleted_in_diff(&ran.stdout))
    }
}

/// The files a unified git diff deletes.
///
/// Each `diff --git` header followed by `deleted file mode` before the next header names one. A deleted file's two
/// paths are the same, so `a/<path> b/<path>` gives `<path>` even when it holds ` b/`; a header git quoted (a path with
/// non-ASCII bytes, a tab, a quote or a backslash) is named as git wrote it, so a deletion is never missed for its name.
#[must_use]
pub fn deleted_in_diff(diff: &str) -> Vec<String> {
    let mut deleted = Vec::new();
    let mut current: Option<&str> = None;
    for line in diff.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            current = Some(header);
        } else if line.starts_with("deleted file mode")
            && let Some(header) = current.take()
        {
            deleted.push(deleted_path(header));
        } else if line.starts_with("@@") {
            current = None;
        }
    }
    deleted
}

fn deleted_path(header: &str) -> String {
    let same = header.strip_prefix("a/").and_then(|rest| {
        let half = rest.len().checked_sub(3)? / 2;
        let (path, other) = (rest.get(..half)?, rest.get(half..)?);
        (other.strip_prefix(" b/")? == path).then_some(path)
    });
    same.unwrap_or(header).to_owned()
}

impl GitHost for Gh {
    fn pr_for_branch(&self, dir: &Path, branch: &str) -> Result<Option<PrInfo>, GitHostError> {
        if let Some(listed) = self.listed_for_dir(dir) {
            let mut named = listed
                .prs
                .iter()
                .filter(|pr| pr.facts.branch.as_deref() == Some(branch));
            let all: Vec<&PrInfo> = named.by_ref().collect();
            let chosen = all
                .iter()
                .find(|pr| pr.state == PrState::Open)
                .or_else(|| all.first());
            if let Some(pr) = chosen {
                return Ok(Some((*pr).clone()));
            }
            if listed.complete {
                return Ok(None);
            }
        }
        self.view(Some(dir), branch)
    }

    fn pr_by_url(&self, url: &str) -> Result<Option<PrInfo>, GitHostError> {
        if url.contains("//github.com/")
            && let Some(listed) = self.listed(&repo_of_url(url))
            && let Some(pr) = listed.prs.iter().find(|pr| pr.url == url)
        {
            return Ok(Some(pr.clone()));
        }
        self.view(None, url)
    }

    fn pr_by_number(&self, dir: &Path, number: i64) -> Result<Option<PrInfo>, GitHostError> {
        self.view(Some(dir), &number.to_string())
    }

    fn pr_checks(&self, dir: &Path, number: i64) -> Result<Vec<CheckInfo>, GitHostError> {
        self.checks(Some(dir), Some(&number.to_string()))
    }

    fn pr_checks_by_url(&self, url: &str) -> Result<Vec<CheckInfo>, GitHostError> {
        self.checks(None, Some(url))
    }

    fn pr_text_by_url(&self, url: &str) -> Result<String, GitHostError> {
        let args = ["pr", "view", url, "--json", "title,body,commits"];
        let shown = args.join(" ");
        let mut command = Command::new(&self.program);
        command.args(args);
        let ran = timed::run(&mut command, GH_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => GitHostError::Run(source),
            TimedError::TimedOut { .. } => GitHostError::Failed {
                command: shown.clone(),
                message: error.to_string(),
            },
        })?;
        if !ran.success() {
            return Err(GitHostError::Failed {
                command: shown,
                message: ran.stderr.trim().to_owned(),
            });
        }
        parse_pr_text(&ran.stdout).map_err(|source| GitHostError::Parse {
            command: shown,
            source,
        })
    }
}

#[derive(Deserialize)]
struct RawText {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    commits: Vec<RawCommit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCommit {
    #[serde(default)]
    message_headline: String,
    #[serde(default)]
    message_body: String,
}

/// Parses the JSON of `gh pr view --json title,body,commits` into the title, the body and every commit message, joined
/// by blank lines.
///
/// # Errors
///
/// Returns the parser's error.
pub fn parse_pr_text(text: &str) -> Result<String, serde_json::Error> {
    let raw: RawText = serde_json::from_str(text)?;
    let mut parts = vec![raw.title, raw.body];
    for commit in raw.commits {
        parts.push(commit.message_headline);
        parts.push(commit.message_body);
    }
    Ok(parts.join(
        "

",
    ))
}

#[derive(Deserialize)]
struct RawCheck {
    name: String,
    bucket: String,
}

/// Turns what `gh pr checks --json name,bucket` left into the checks.
///
/// `gh` exits non-zero while checks are pending or failed, yet still prints the JSON, so the text decides; a run that
/// printed none and said no checks were reported is an empty list.
///
/// # Errors
///
/// Returns [`GitHostError::Failed`] when `gh` printed no JSON and did not say that no check was reported, and
/// [`GitHostError::Parse`] when its JSON does not read.
pub fn interpret_checks(
    shown: &str,
    stdout: &str,
    stderr: &str,
) -> Result<Vec<CheckInfo>, GitHostError> {
    if stdout.trim().is_empty() {
        if stderr.contains("no checks reported") {
            return Ok(Vec::new());
        }
        return Err(GitHostError::Failed {
            command: shown.to_owned(),
            message: stderr.trim().to_owned(),
        });
    }
    let raw: Vec<RawCheck> =
        serde_json::from_str(stdout).map_err(|source| GitHostError::Parse {
            command: shown.to_owned(),
            source,
        })?;
    Ok(raw
        .into_iter()
        .map(|check| CheckInfo {
            bucket: match check.bucket.as_str() {
                "pass" => CheckBucket::Pass,
                "fail" | "cancel" => CheckBucket::Fail,
                "skipping" => CheckBucket::Skipped,
                _ => CheckBucket::Pending,
            },
            name: check.name,
        })
        .collect())
}

/// Whether a failed `gh pr view` said only that the branch has no pull request.
///
/// Anything else, `Could not resolve to a Repository` or `Could not resolve to a PullRequest` among them, is a failure
/// to report.
#[must_use]
pub fn means_no_pr(stderr: &str) -> bool {
    stderr.contains("no pull requests found")
}

/// Parses the JSON of `gh pr view --json number,state,url,createdAt,title,headRefName,headRefOid,
/// statusCheckRollup,reviewDecision,mergeable,mergedAt`.
///
/// # Errors
///
/// Returns the parser's error.
pub fn parse_pr(text: &str) -> Result<PrInfo, serde_json::Error> {
    let raw: RawPr = serde_json::from_str(text)?;
    Ok(pr_of(raw))
}

/// Parses the JSON array of `gh pr list --json` with the fields [`parse_pr`] reads.
///
/// # Errors
///
/// Returns the parser's error.
pub fn parse_pr_list(text: &str) -> Result<Vec<PrInfo>, serde_json::Error> {
    let raw: Vec<RawPr> = serde_json::from_str(text)?;
    Ok(raw.into_iter().map(pr_of).collect())
}

fn pr_of(raw: RawPr) -> PrInfo {
    let state = match raw.state.as_str() {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => PrState::Open,
    };
    let checks = raw
        .status_check_rollup
        .as_deref()
        .map_or(ChecksState::None, checks_state_of);
    let facts = PrFacts {
        title: raw.title,
        branch: raw.head_ref_name,
        head_sha: raw.head_ref_oid,
        checks,
        checks_url: (checks != ChecksState::None).then(|| format!("{}/checks", raw.url)),
        review: match raw.review_decision.as_deref() {
            Some("APPROVED") => ReviewDecision::Approved,
            Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
            Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
            _ => ReviewDecision::None,
        },
        mergeable: match raw.mergeable.as_deref() {
            Some("MERGEABLE") => Mergeable::Mergeable,
            Some("CONFLICTING") => Mergeable::Conflicting,
            _ => Mergeable::Unknown,
        },
        merged_at: raw.merged_at.filter(|at| !at.starts_with("0001")),
    };
    PrInfo {
        repo: repo_of_url(&raw.url),
        number: raw.number,
        url: raw.url,
        state,
        created_at: raw.created_at,
        facts,
    }
}

/// `owner/name` of a pull request URL on any host, such as `https://github.com/owner/name/pull/7` or a GitHub
/// Enterprise one, `https://ghe.example.com/owner/name/pull/7`.
#[must_use]
pub fn repo_of_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/')
        .skip(1)
        .take(2)
        .collect::<Vec<_>>()
        .join("/")
}

/// A git host in memory.
#[derive(Debug, Default)]
pub struct FakeGit {
    prs: RefCell<HashMap<String, PrInfo>>,
    texts: RefCell<HashMap<String, String>>,
    texts_down: std::cell::Cell<bool>,
    lookups_down: std::cell::Cell<bool>,
    checks: RefCell<HashMap<i64, Vec<CheckInfo>>>,
    lookups: std::cell::Cell<u64>,
}

impl FakeGit {
    /// A host without pull requests.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many pull request lookups and reads were made, each one a `gh` run on the real host.
    #[must_use]
    pub const fn lookups(&self) -> u64 {
        self.lookups.get()
    }

    /// Sets the checks of pull request `number`.
    pub fn set_checks(&self, number: i64, checks: Vec<CheckInfo>) {
        self.checks.borrow_mut().insert(number, checks);
    }

    /// Sets what the pull request at `url` says about itself.
    pub fn set_text(&self, url: &str, text: &str) {
        self.texts
            .borrow_mut()
            .insert(url.to_owned(), text.to_owned());
    }

    /// Makes every read of a pull request's text fail (`down`) or work again.
    pub fn set_texts_down(&self, down: bool) {
        self.texts_down.set(down);
    }

    /// Makes every lookup of a pull request by its branch or its URL fail (`down`) or work again, as a host that cannot
    /// be reached.
    pub fn set_lookups_down(&self, down: bool) {
        self.lookups_down.set(down);
    }

    /// Sets the pull request of a branch.
    pub fn set(&self, branch: &str, pr: PrInfo) {
        self.prs.borrow_mut().insert(branch.to_owned(), pr);
    }
}

impl GitHost for FakeGit {
    fn serves_origin(&self, _origin_url: &str) -> bool {
        true
    }

    fn pr_for_branch(&self, _dir: &Path, branch: &str) -> Result<Option<PrInfo>, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        if self.lookups_down.get() {
            return Err(GitHostError::Failed {
                command: "pr list".to_owned(),
                message: "host unreachable".to_owned(),
            });
        }
        Ok(self.prs.borrow().get(branch).cloned())
    }

    fn pr_by_url(&self, url: &str) -> Result<Option<PrInfo>, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        if self.lookups_down.get() {
            return Err(GitHostError::Failed {
                command: "pr view".to_owned(),
                message: "host unreachable".to_owned(),
            });
        }
        Ok(self.prs.borrow().values().find(|pr| pr.url == url).cloned())
    }

    fn pr_by_number(&self, _dir: &Path, number: i64) -> Result<Option<PrInfo>, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        Ok(self
            .prs
            .borrow()
            .values()
            .find(|pr| pr.number == number)
            .cloned())
    }

    fn pr_checks(&self, _dir: &Path, number: i64) -> Result<Vec<CheckInfo>, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        Ok(self
            .checks
            .borrow()
            .get(&number)
            .cloned()
            .unwrap_or_default())
    }

    fn pr_checks_by_url(&self, url: &str) -> Result<Vec<CheckInfo>, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        let number = self
            .prs
            .borrow()
            .values()
            .find(|pr| pr.url == url)
            .map(|pr| pr.number);
        Ok(number
            .and_then(|number| self.checks.borrow().get(&number).cloned())
            .unwrap_or_default())
    }

    fn pr_text_by_url(&self, url: &str) -> Result<String, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        if self.texts_down.get() {
            return Err(GitHostError::Failed {
                command: "pr view".to_owned(),
                message: "text unavailable".to_owned(),
            });
        }
        Ok(self.texts.borrow().get(url).cloned().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;

    #[test]
    fn deleted_in_diff_names_only_deleted_files() {
        let diff = "diff --git a/src/old.rs b/src/old.rs
deleted file mode 100644
index 1234567..0000000
--- a/src/old.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-deleted file mode in text
diff --git a/src/kept.rs b/src/kept.rs
index 1..2 100644
@@ -1 +1 @@
-deleted file mode 100644
+x
diff --git a/new.rs b/new.rs
new file mode 100644
diff --git a/dir with space/gone.md b/dir with space/gone.md
deleted file mode 100755
diff --git a/x b/y b/x b/y
deleted file mode 100644
diff --git \"a/docs/caf\\303\\251.md\" \"b/docs/caf\\303\\251.md\"
deleted file mode 100644
diff --git a/bin.png b/bin.png
deleted file mode 100644
Binary files a/bin.png and /dev/null differ
diff --git a/old/name.rs b/new/name.rs
similarity index 100%
rename from old/name.rs
rename to new/name.rs
";
        assert_eq!(
            deleted_in_diff(diff),
            [
                "src/old.rs",
                "dir with space/gone.md",
                "x b/y",
                "\"a/docs/caf\\303\\251.md\" \"b/docs/caf\\303\\251.md\"",
                "bin.png",
            ],
            "only headers followed by a deletion count"
        );
        assert!(
            deleted_in_diff("").is_empty(),
            "an empty diff deletes nothing"
        );
    }

    const URL: &str = "https://github.com/owner/name/pull/7";

    fn viewed(success: bool, stdout: &str, stderr: &str) -> Result<Option<PrInfo>, GitHostError> {
        interpret_view("pr view x", success, stdout, stderr)
    }

    #[test]
    fn a_pull_requests_text_is_its_title_body_and_commit_messages() {
        let json = r#"{"title":"T","body":"B (backlog #1)","commits":[{"messageHeadline":"H","messageBody":"M #2"}]}"#;
        let text = parse_pr_text(json).unwrap();
        assert_eq!(
            text,
            "T

B (backlog #1)

H

M #2"
        );
        assert_eq!(
            parse_pr_text(r#"{"commits":[]}"#).unwrap(),
            "

"
        );
    }

    #[test]
    fn gh_output_reads_as_open_merged_closed_missing_or_an_error() {
        for (state, expected) in [
            ("OPEN", PrState::Open),
            ("MERGED", PrState::Merged),
            ("CLOSED", PrState::Closed),
        ] {
            let json = format!(r#"{{"number":7,"state":"{state}","url":"{URL}"}}"#);
            let pr = viewed(true, &json, "").unwrap().unwrap();
            assert_eq!(pr.state, expected, "{state}");
            assert_eq!(pr.number, 7);
        }
        assert_eq!(
            viewed(false, "", "no pull requests found for branch \"x\"\n").unwrap(),
            None,
            "no pull request"
        );
        assert!(matches!(
            viewed(
                false,
                "",
                "GraphQL: Could not resolve to a PullRequest with the number of 9."
            ),
            Err(GitHostError::Failed { .. })
        ));
        assert!(matches!(
            viewed(false, "", "HTTP 502: Bad Gateway"),
            Err(GitHostError::Failed { message, .. }) if message == "HTTP 502: Bad Gateway"
        ));
        assert!(matches!(
            viewed(true, "not json", ""),
            Err(GitHostError::Parse { .. })
        ));
    }

    #[test]
    fn gh_checks_read_by_bucket_and_none_reported_is_empty() {
        let json = r#"[{"name":"a","bucket":"pass"},{"name":"b","bucket":"fail"},{"name":"c","bucket":"pending"},
            {"name":"d","bucket":"skipping"},{"name":"e","bucket":"cancel"}]"#;
        let checks = interpret_checks("pr checks 1", json, "").unwrap();
        let buckets: Vec<CheckBucket> = checks.iter().map(|check| check.bucket).collect();
        assert_eq!(
            buckets,
            [
                CheckBucket::Pass,
                CheckBucket::Fail,
                CheckBucket::Pending,
                CheckBucket::Skipped,
                CheckBucket::Fail
            ]
        );
        assert_eq!(
            interpret_checks("pr checks 1", "", "no checks reported on the 'x' branch").unwrap(),
            Vec::new()
        );
        assert!(matches!(
            interpret_checks("pr checks 1", "", "HTTP 502"),
            Err(GitHostError::Failed { .. })
        ));
        assert!(matches!(
            interpret_checks("pr checks 1", "nope", ""),
            Err(GitHostError::Parse { .. })
        ));
    }

    #[test]
    fn the_fake_host_answers_by_number_and_knows_checks() {
        let git = FakeGit::new();
        let pr = PrInfo {
            repo: "o/r".to_owned(),
            number: 7,
            url: URL.to_owned(),
            state: PrState::Open,
            created_at: None,
            facts: PrFacts::default(),
        };
        git.set("branch", pr.clone());
        git.set_checks(
            7,
            vec![CheckInfo {
                name: "gate".to_owned(),
                bucket: CheckBucket::Pass,
            }],
        );
        let dir = Path::new(".");
        assert_eq!(git.pr_by_number(dir, 7).unwrap(), Some(pr));
        assert_eq!(git.pr_by_number(dir, 8).unwrap(), None);
        assert_eq!(git.pr_checks(dir, 7).unwrap().len(), 1);
        assert_eq!(git.pr_checks(dir, 8).unwrap(), Vec::new());
        assert_eq!(git.pr_checks_by_url(URL).unwrap().len(), 1);
        assert_eq!(
            git.pr_checks_by_url("https://github.com/o/r/pull/99")
                .unwrap(),
            Vec::new()
        );
    }

    #[test]
    fn a_gh_that_outlives_its_deadline_is_a_failure_with_a_clear_message() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let error = timed::run(&mut command, Duration::from_millis(200)).unwrap_err();
        assert!(
            error.to_string().contains("did not finish within"),
            "{error}"
        );
    }

    #[test]
    fn a_pull_request_of_any_host_keeps_its_url_and_names_its_repository() {
        for url in [
            "https://github.com/owner/name/pull/7",
            "https://ghe.example.com/owner/name/pull/7",
        ] {
            assert_eq!(repo_of_url(url), "owner/name", "{url}");
            let pr =
                parse_pr(&format!(r#"{{"number":7,"state":"MERGED","url":"{url}"}}"#)).unwrap();
            assert_eq!(
                pr,
                PrInfo {
                    repo: "owner/name".to_owned(),
                    number: 7,
                    url: url.to_owned(),
                    state: PrState::Merged,
                    created_at: None,
                    facts: PrFacts::default(),
                },
                "{url}"
            );
        }
    }

    #[test]
    fn gh_facts_read_as_checks_review_and_conflicts() {
        let json = |rollup: &str, review: &str, mergeable: &str| {
            format!(
                r#"{{"number":7,"state":"OPEN","url":"https://github.com/o/r/pull/7","title":"T","headRefName":"b",
                "headRefOid":"abc","statusCheckRollup":{rollup},"reviewDecision":"{review}","mergeable":"{mergeable}",
                "mergedAt":null}}"#
            )
        };
        let cases = [
            ("[]", ChecksState::None),
            (
                r#"[{"status":"COMPLETED","conclusion":"SUCCESS"}]"#,
                ChecksState::Passing,
            ),
            (
                r#"[{"status":"COMPLETED","conclusion":"SKIPPED"},{"state":"SUCCESS"}]"#,
                ChecksState::Passing,
            ),
            (
                r#"[{"status":"IN_PROGRESS","conclusion":""},{"status":"COMPLETED","conclusion":"SUCCESS"}]"#,
                ChecksState::Pending,
            ),
            (
                r#"[{"status":"IN_PROGRESS"},{"status":"COMPLETED","conclusion":"FAILURE"}]"#,
                ChecksState::Failing,
            ),
            (r#"[{"state":"ERROR"}]"#, ChecksState::Failing),
            (r#"[{"state":"PENDING"}]"#, ChecksState::Pending),
        ];
        for (rollup, want) in cases {
            let pr = parse_pr(&json(rollup, "", "UNKNOWN")).unwrap();
            assert_eq!(pr.facts.checks, want, "{rollup}");
        }
        let pr = parse_pr(&json("[]", "CHANGES_REQUESTED", "CONFLICTING")).unwrap();
        assert_eq!(pr.facts.review, ReviewDecision::ChangesRequested, "review");
        assert_eq!(pr.facts.mergeable, Mergeable::Conflicting, "conflicts");
        assert_eq!(pr.facts.title.as_deref(), Some("T"), "title");
        assert_eq!(pr.facts.branch.as_deref(), Some("b"), "branch");
        assert_eq!(pr.facts.head_sha.as_deref(), Some("abc"), "sha");
        assert_eq!(pr.facts.checks_url, None, "no checks, no page");
        let pr = parse_pr(&json(r#"[{"state":"SUCCESS"}]"#, "APPROVED", "MERGEABLE")).unwrap();
        assert_eq!(
            pr.facts.checks_url.as_deref(),
            Some("https://github.com/o/r/pull/7/checks")
        );
        assert_eq!(pr.facts.review, ReviewDecision::Approved, "approved");
        let zero = r#"{"number":7,"state":"OPEN","url":"https://github.com/o/r/pull/7","mergedAt":"0001-01-01T00:00:00Z",
            "reviewDecision":"","mergeable":"SOMETHING"}"#;
        let pr = parse_pr(zero).unwrap();
        assert_eq!(pr.facts.merged_at, None, "gh's zero time is no merge");
        assert_eq!(pr.facts.review, ReviewDecision::None, "empty decision");
        assert_eq!(pr.facts.mergeable, Mergeable::Unknown, "unmapped word");
        let merged = r#"{"number":7,"state":"MERGED","url":"https://github.com/o/r/pull/7","mergedAt":"2026-12-01T10:00:00Z"}"#;
        assert_eq!(
            parse_pr(merged).unwrap().facts.merged_at.as_deref(),
            Some("2026-12-01T10:00:00Z"),
            "merged"
        );
    }

    #[test]
    fn only_a_branch_without_a_pull_request_reads_as_none() {
        assert!(
            means_no_pr("no pull requests found for branch \"sand\""),
            "a branch without one"
        );
        for message in [
            "GraphQL: Could not resolve to a Repository with the name 'o/r'. (repository)",
            "GraphQL: Could not resolve to a PullRequest with the number of 71. (repository.pullRequest)",
            "could not resolve host: github.com",
            "HTTP 502",
        ] {
            assert!(!means_no_pr(message), "{message}");
        }
    }

    #[test]
    fn the_time_a_pull_request_opened_is_read_when_given() {
        let pr = parse_pr(
            r#"{"number":8,"state":"OPEN","url":"https://github.com/o/r/pull/8","createdAt":"2026-11-22T11:32:32Z"}"#,
        )
        .unwrap();
        assert_eq!(
            pr.created_at.as_deref(),
            Some("2026-11-22T11:32:32Z"),
            "given"
        );
    }
}
