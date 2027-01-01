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

use headwork_core::pr_comments::CommentKind;

use crate::pr_files;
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

impl GitHostError {
    /// The repository an unresolvable answer names, as `owner/name`; none when it names only a pull request.
    #[must_use]
    pub fn lost_repository(&self) -> Option<&str> {
        match self {
            Self::Failed { message, .. } => message
                .split_once("Could not resolve to a Repository with the name '")
                .and_then(|(_, rest)| rest.split_once('\''))
                .map(|(name, _)| name),
            Self::Run(_) | Self::Parse { .. } => None,
        }
    }

    /// Whether the host answered that it knows no such repository or pull request, or that this login may not see it; an
    /// outage, a failed login or a time limit is not that.
    #[must_use]
    pub fn is_unresolvable(&self) -> bool {
        match self {
            Self::Failed { message, .. } => ["Repository", "PullRequest"]
                .iter()
                .any(|what| message.contains(&format!("Could not resolve to a {what}"))),
            Self::Run(_) | Self::Parse { .. } => false,
        }
    }
}

/// Where a pull request is: the one vocabulary the store uses too.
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

/// One comment on a pull request, as the host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrComment {
    /// The host's global id of the comment, unique across kinds.
    pub id: String,
    /// The number the host's REST interface knows the comment by, when it told.
    pub database_id: Option<i64>,
    /// Where on the pull request it sits.
    pub kind: CommentKind,
    /// The id of the review thread it belongs to; only a [`CommentKind::Thread`] comment has one.
    pub thread_id: Option<String>,
    /// Whether its thread is resolved; false outside a thread.
    pub resolved: bool,
    /// The login of its author; `ghost` for an account that was deleted.
    pub author: String,
    /// What it says.
    pub body: String,
    /// The file it is on, in a thread.
    pub path: Option<String>,
    /// The line it is on, in a thread, when the host still knows it.
    pub line: Option<i64>,
    /// When it was written (RFC 3339).
    pub created_at: String,
    /// When its author last edited it (RFC 3339); none while it was never edited.
    pub edited_at: Option<String>,
    /// The id of the review a thread comment belongs to; only a [`CommentKind::Thread`] comment has one.
    pub review_id: Option<String>,
}

/// One pull request of a repository's activity listing: what the host says about it without its comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrActivity {
    /// The pull request's number in its repository.
    pub number: i64,
    /// `open`, `merged` or `closed`.
    pub state: String,
    /// When anything on it last changed (RFC 3339).
    pub updated_at: String,
    /// When it merged, when it did.
    pub merged_at: Option<String>,
    /// When it closed, merged or not, when it did.
    pub closed_at: Option<String>,
}

/// The first page of a repository's activity listing, as [`GitHost::pr_activity_first`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityPage {
    /// The pull requests of the page, newest change first.
    pub list: Vec<PrActivity>,
    /// Whether the host has older pull requests on further pages.
    pub more: bool,
}

/// What one pull request of a batched comments read came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrBatchRead {
    /// The pull request's number in its repository.
    pub number: i64,
    /// The host's `updatedAt` of the pull request when the comments were read; none when the host did not answer for it.
    pub updated_at: Option<String>,
    /// Its comments; none when a list was longer than one page, or the host knew no such pull request, so the pull
    /// request needs the paged read of [`GitHost::pr_comments`].
    pub comments: Option<Vec<PrComment>>,
}

/// The repository a pull request URL names, as its web address without the trailing `/pull/N` (the form
/// [`GitHost::pr_activity`] and [`GitHost::pr_comments_many`] take).
#[must_use]
pub fn repo_url_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let mut parts = rest.splitn(4, '/');
    let (host, owner, name, tail) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    (tail.starts_with("pull/") && !host.is_empty() && !owner.is_empty() && !name.is_empty())
        .then(|| format!("{scheme}://{host}/{owner}/{name}"))
}

/// The pull request number a pull request URL names.
#[must_use]
pub fn number_of_url(url: &str) -> Option<i64> {
    split_pr_url(url).map(|(_, _, _, number)| number)
}

fn split_repo_url(repo: &str) -> Option<(String, String, String)> {
    let rest = repo.split_once("://").map_or(repo, |(_, rest)| rest);
    let mut parts = rest.trim_end_matches('/').split('/');
    let (host, owner, name) = (parts.next()?, parts.next()?, parts.next()?);
    (parts.next().is_none() && !host.is_empty() && !owner.is_empty() && !name.is_empty())
        .then(|| (host.to_owned(), owner.to_owned(), name.to_owned()))
}

/// What the host did with a merge it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeAnswer {
    /// It merged.
    Merged,
    /// It refused, with its own words.
    Refused(String),
}

/// A git host that knows pull requests.
pub trait GitHost: fmt::Debug {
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

    /// The paths the pull request at `url` changes, a renamed file under both its names. The default cannot list them.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer or cannot list every changed file.
    fn pr_files(&self, url: &str) -> Result<Vec<String>, GitHostError> {
        Err(GitHostError::Failed {
            command: format!("api pulls/files {url}"),
            message: "this host cannot list the files of a pull request".to_owned(),
        })
    }

    /// The commit a merged pull request left on its base branch, `None` while the host names none (not merged, or not
    /// told). The default names none.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer.
    fn pr_merge_commit(&self, url: &str) -> Result<Option<String>, GitHostError> {
        let _ = url;
        Ok(None)
    }

    /// Merges the pull request at `url` with a merge commit, only while its head is the commit `head`. The default
    /// cannot.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host gave no answer, so that it is not known whether it merged.
    fn merge_pr(&self, url: &str, head: &str) -> Result<MergeAnswer, GitHostError> {
        let _ = head;
        Err(GitHostError::Failed {
            command: format!("pr merge {url}"),
            message: "this host cannot merge".to_owned(),
        })
    }

    /// Whether the repository of the pull request at `url` has GitHub workflows of its own. The default cannot tell.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer; a failed read is never "none".
    fn has_workflows(&self, url: &str) -> Result<bool, GitHostError> {
        Err(GitHostError::Failed {
            command: format!("api actions/workflows {url}"),
            message: "this host cannot list workflows".to_owned(),
        })
    }

    /// Every comment on the pull request at `url` that a person could have left: its conversation comments, the
    /// bodies of its reviews (reviews without a body left out) and the comments of its review threads, in one request.
    /// Each carries the id of its thread when it sits in one. At most the first 100 of each list are read.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer, including when it cannot resolve the URL.
    fn pr_comments(&self, url: &str) -> Result<Vec<PrComment>, GitHostError>;

    /// The pull requests of the repository at `repo` (see [`repo_url_of`]), newest change first, with their state and
    /// stamps, until one last changed before `since` (RFC 3339) is passed; every pull request when `since` is none. One
    /// request per page of 100.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer, including when it cannot resolve the repository.
    fn pr_activity(&self, repo: &str, since: Option<&str>)
    -> Result<Vec<PrActivity>, GitHostError>;

    /// The first page of the listing of every repository in `repos` (each a repository URL and how far back its listing is
    /// to reach), in one request where the host allows: one answer per repository, in order, so one that fails leaves the
    /// others intact. A page with `more` set that still reaches the repository's floor is to be paged on alone with
    /// [`GitHost::pr_activity`]. The default lists each repository on its own and never reports more pages.
    fn pr_activity_first(
        &self,
        repos: &[(&str, Option<&str>)],
    ) -> Vec<Result<ActivityPage, GitHostError>> {
        repos
            .iter()
            .map(|(repo, since)| {
                self.pr_activity(repo, *since)
                    .map(|list| ActivityPage { list, more: false })
            })
            .collect()
    }

    /// The comments of the pull requests `numbers` (at most [`COMMENTS_BATCH`]) of the repository at `repo`, in one
    /// request. A pull request whose lists do not fit one page of 100 comes back without comments, for the paged read
    /// of [`GitHost::pr_comments`].
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer; no pull request is read then.
    fn pr_comments_many(
        &self,
        repo: &str,
        numbers: &[i64],
    ) -> Result<Vec<PrBatchRead>, GitHostError>;

    /// Posts `body` on the pull request at `url` and returns the host's global id of the new comment: a reply in the review
    /// thread `thread` when one is given, else a comment in the pull request's conversation.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer or refuses the post.
    fn post_pr_reply(
        &self,
        url: &str,
        thread: Option<&str>,
        body: &str,
    ) -> Result<String, GitHostError>;

    /// The login of the account the host is signed in as.
    ///
    /// # Errors
    ///
    /// Returns [`GitHostError`] when the host cannot answer.
    fn current_user(&self) -> Result<String, GitHostError>;

    /// Tells the host which pull requests (by URL) the lookups that follow are about, so that a host which keeps a snapshot
    /// reads exactly these, one request per repository, and answers [`GitHost::pr_by_url`] and [`GitHost::pr_for_branch`]
    /// from it. A pull request it was not told of is asked for on its own. The default does nothing.
    fn prefetch_prs(&self, urls: &[String]) {
        let _ = urls;
    }
}

/// How many pull requests of a repository one targeted snapshot request reads.
const SNAPSHOT_BATCH: usize = 25;

const PR_FIELDS: &str = "number,state,url,createdAt,title,headRefName,headRefOid,statusCheckRollup,reviewDecision,mergeable,mergedAt";

/// What the targeted snapshot of a repository read: exactly the pull requests it was told of, so a branch it does not show
/// may still have one.
#[derive(Debug, Clone)]
struct Listed {
    prs: Vec<PrInfo>,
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

    /// Like [`Gh::default`], but answering [`GitHost::pr_for_branch`] and [`GitHost::pr_by_url`] from the pull requests
    /// [`GitHost::prefetch_prs`] was told of, read by one aliased GraphQL request per repository (github.com or a GitHub
    /// Enterprise host) and kept as long as this value lives: for a program that makes many lookups at one moment, such as a
    /// tick. A pull request the snapshot does not hold (one it was not told of, a failed read) is asked for with
    /// `gh pr view` as before.
    #[must_use]
    pub fn snapshotting() -> Self {
        Self {
            snapshot: Some(Arc::new(Mutex::new(BTreeMap::new()))),
            ..Self::default()
        }
    }

    fn listed(&self, repo: &str) -> Option<Listed> {
        let snapshot = self.snapshot.as_ref()?;
        let known = snapshot.lock().ok()?;
        known.get(&repo.to_ascii_lowercase()).cloned().flatten()
    }

    fn listed_for_dir(&self, dir: &Path) -> Option<Listed> {
        self.snapshot.as_ref()?;
        let url = crate::gitfiles::dirs(dir)?.remote_url("origin").ok()??;
        self.listed(&remote_key(&url)?)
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
    #[serde(default)]
    check_suite: Option<RawSuite>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSuite {
    workflow_run: Option<RawWorkflowRun>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawWorkflowRun {
    database_id: Option<u64>,
    event: Option<String>,
    workflow: Option<RawRunWorkflow>,
}

#[derive(Deserialize)]
struct RawRunWorkflow {
    name: Option<String>,
}

/// The GitHub Actions run a check belongs to.
#[derive(Clone, Copy)]
struct Run<'a> {
    id: u64,
    workflow: &'a str,
    event: &'a str,
}

impl<'a> Run<'a> {
    /// `None` unless all three are known.
    fn of(id: Option<u64>, workflow: Option<&'a str>, event: Option<&'a str>) -> Option<Self> {
        let known = |text: &&str| !text.is_empty();
        Some(Self {
            id: id?,
            workflow: workflow.filter(known)?,
            event: event.filter(known)?,
        })
    }

    fn replaces(self, older: Run<'_>) -> bool {
        self.id > older.id && self.workflow == older.workflow && self.event == older.event
    }
}

/// A check as [`drop_replaced`] sees it.
trait RunCheck {
    /// Whether it failed or was cancelled.
    fn failed(&self) -> bool;
    fn run(&self) -> Option<Run<'_>>;
}

impl RunCheck for RollupEntry {
    fn failed(&self) -> bool {
        let word = |text: &Option<String>| text.as_deref().unwrap_or("").to_ascii_uppercase();
        matches!(
            word(&self.conclusion).as_str(),
            "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
        ) || matches!(word(&self.state).as_str(), "FAILURE" | "ERROR")
    }

    fn run(&self) -> Option<Run<'_>> {
        let run = self.check_suite.as_ref()?.workflow_run.as_ref()?;
        Run::of(
            run.database_id,
            run.workflow.as_ref()?.name.as_deref(),
            run.event.as_deref(),
        )
    }
}

/// Leaves out each failed or cancelled check of a run that a newer run (a higher id) of the same workflow and event
/// replaced on the same head; `checks` are all of one head.
fn drop_replaced<T: RunCheck>(checks: Vec<T>) -> Vec<T> {
    let keep: Vec<bool> = checks
        .iter()
        .map(|check| {
            !(check.failed()
                && check.run().is_some_and(|run| {
                    checks
                        .iter()
                        .filter_map(RunCheck::run)
                        .any(|other| other.replaces(run))
                }))
        })
        .collect();
    checks
        .into_iter()
        .zip(keep)
        .filter_map(|(check, keep)| keep.then_some(check))
        .collect()
}

/// Folds the `statusCheckRollup` of `gh pr view` into one state: failing beats pending beats passing; no entry is none.
fn checks_state_of(rollup: &[RollupEntry]) -> ChecksState {
    let mut state = ChecksState::None;
    for check in rollup {
        let word = |text: &Option<String>| text.as_deref().unwrap_or("").to_ascii_uppercase();
        let (status, legacy) = (word(&check.status), word(&check.state));
        let this = if check.failed() {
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
        let args = ["pr", "view", target, "--json", PR_FIELDS];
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
        let mut args = vec!["pr", "checks"];
        args.extend(pr);
        args.extend(["--json", CHECK_ROW_FIELDS]);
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
        interpret_checks(&shown, &ran.stdout, &ran.stderr)
    }
}

impl GitHost for Gh {
    fn pr_for_branch(&self, dir: &Path, branch: &str) -> Result<Option<PrInfo>, GitHostError> {
        if let Some(listed) = self.listed_for_dir(dir)
            && let Some(pr) = open_pr_of_branch(&listed, branch)
        {
            return Ok(Some(pr));
        }
        self.view(Some(dir), branch)
    }

    fn pr_by_url(&self, url: &str) -> Result<Option<PrInfo>, GitHostError> {
        if let Some(key) = pr_key(url)
            && let Some(listed) = self.listed(&key)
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

    fn pr_files(&self, url: &str) -> Result<Vec<String>, GitHostError> {
        pr_files::read(&|args, shown| self.run_gh(args, shown), url)
    }

    fn pr_merge_commit(&self, url: &str) -> Result<Option<String>, GitHostError> {
        let args = ["pr", "view", url, "--json", "mergeCommit"];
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
        parse_merge_commit(&ran.stdout).map_err(|source| GitHostError::Parse {
            command: shown,
            source,
        })
    }

    fn merge_pr(&self, url: &str, head: &str) -> Result<MergeAnswer, GitHostError> {
        let args = ["pr", "merge", url, "--merge", "--match-head-commit", head];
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
        if ran.success() {
            return Ok(MergeAnswer::Merged);
        }
        let message = ran.stderr.trim().to_owned();
        if gave_no_answer(&message) {
            return Err(GitHostError::Failed {
                command: shown,
                message,
            });
        }
        Ok(MergeAnswer::Refused(message))
    }

    fn has_workflows(&self, url: &str) -> Result<bool, GitHostError> {
        let (host, owner, name, _) = split_pr_url(url).ok_or_else(|| GitHostError::Failed {
            command: "api actions/workflows".to_owned(),
            message: format!("`{url}` is not a pull request URL"),
        })?;
        let shown = format!("api repos/{owner}/{name}/actions/workflows");
        let mut args = vec!["api".to_owned()];
        if host != "github.com" {
            args.extend(["--hostname".to_owned(), host]);
        }
        args.push(format!(
            "repos/{owner}/{name}/actions/workflows?per_page=100"
        ));
        let text = self.run_gh(&args, &shown)?;
        parse_workflows(&text).map_err(|source| GitHostError::Parse {
            command: shown,
            source,
        })
    }

    fn pr_comments(&self, url: &str) -> Result<Vec<PrComment>, GitHostError> {
        let (host, owner, name, number) =
            split_pr_url(url).ok_or_else(|| GitHostError::Failed {
                command: "api graphql".to_owned(),
                message: format!("`{url}` is not a pull request URL"),
            })?;
        let shown = format!("api graphql {owner}/{name}#{number}");
        let base = [
            ("owner", owner),
            ("name", name),
            ("number", number.to_string()),
        ];
        let mut fetch = |query: &str, variables: &[(&str, String)]| {
            let mut args = vec!["api".to_owned()];
            if host != "github.com" {
                args.push("--hostname".to_owned());
                args.push(host.clone());
            }
            args.extend([
                "graphql".to_owned(),
                "-f".to_owned(),
                format!("query={query}"),
            ]);
            for (key, value) in variables {
                args.push(if *key == "number" { "-F" } else { "-f" }.to_owned());
                args.push(format!("{key}={value}"));
            }
            self.run_gh(&args, &shown)
        };
        read_pr_comments(&mut fetch, &shown, &base)
    }

    fn pr_activity(
        &self,
        repo: &str,
        since: Option<&str>,
    ) -> Result<Vec<PrActivity>, GitHostError> {
        let (host, owner, name) = split_repo_url(repo).ok_or_else(|| GitHostError::Failed {
            command: "api graphql".to_owned(),
            message: format!("`{repo}` is not a repository URL"),
        })?;
        let shown = format!("api graphql {owner}/{name} pulls");
        let mut found = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_ACTIVITY_PAGES {
            let mut variables = vec![("owner", owner.clone()), ("name", name.clone())];
            variables.extend(after.clone().map(|cursor| ("after", cursor)));
            let text = self.run_gh(&graphql_args(&host, ACTIVITY_QUERY, &variables), &shown)?;
            let (page, next) = parse_activity(&text).map_err(|source| GitHostError::Parse {
                command: shown.clone(),
                source,
            })?;
            let passed = since.is_some_and(|since| {
                page.last()
                    .is_some_and(|last| last.updated_at.as_str() < since)
            });
            found.extend(page);
            match next {
                Some(cursor) if !passed => after = Some(cursor),
                _ => break,
            }
        }
        Ok(found)
    }

    fn pr_activity_first(
        &self,
        repos: &[(&str, Option<&str>)],
    ) -> Vec<Result<ActivityPage, GitHostError>> {
        activity_first_via(&|args, shown| self.run_gh_data(args, shown), repos)
    }

    fn pr_comments_many(
        &self,
        repo: &str,
        numbers: &[i64],
    ) -> Result<Vec<PrBatchRead>, GitHostError> {
        let (host, owner, name) = split_repo_url(repo).ok_or_else(|| GitHostError::Failed {
            command: "api graphql".to_owned(),
            message: format!("`{repo}` is not a repository URL"),
        })?;
        let shown = format!("api graphql {owner}/{name} x{}", numbers.len());
        let variables = [("owner", owner), ("name", name)];
        let args = graphql_args(&host, &batch_query(numbers), &variables);
        let text = self.run_gh_partial(&args, &shown)?;
        parse_batch(&text, numbers).map_err(|source| GitHostError::Parse {
            command: shown,
            source,
        })
    }

    fn post_pr_reply(
        &self,
        url: &str,
        thread: Option<&str>,
        body: &str,
    ) -> Result<String, GitHostError> {
        let (host, owner, name, number) =
            split_pr_url(url).ok_or_else(|| GitHostError::Failed {
                command: "api".to_owned(),
                message: format!("`{url}` is not a pull request URL"),
            })?;
        let mut args = vec!["api".to_owned()];
        if host != "github.com" {
            args.push("--hostname".to_owned());
            args.push(host);
        }
        let shown = format!("api reply {owner}/{name}#{number}");
        if let Some(thread) = thread {
            args.extend([
                "graphql".to_owned(),
                "-f".to_owned(),
                format!("query={REPLY_MUTATION}"),
                "-f".to_owned(),
                format!("thread={thread}"),
                "-f".to_owned(),
                format!("body={body}"),
            ]);
        } else {
            args.extend([
                format!("repos/{owner}/{name}/issues/{number}/comments"),
                "-f".to_owned(),
                format!("body={body}"),
            ]);
        }
        let text = self.run_gh(&args, &shown)?;
        parse_reply_id(&text, thread.is_some()).map_err(|source| GitHostError::Parse {
            command: shown,
            source,
        })
    }

    fn current_user(&self) -> Result<String, GitHostError> {
        let args = ["api", "user", "--jq", ".login"].map(str::to_owned);
        let text = self.run_gh(&args, "api user")?;
        Ok(text.trim().to_owned())
    }

    fn prefetch_prs(&self, urls: &[String]) {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        let wanted = targets_by_repo(urls);
        for (repo, numbers) in wanted {
            let listed = read_targets_via(
                &|args, shown| self.run_gh_partial(args, shown),
                &repo,
                &numbers,
            );
            if let Ok(mut known) = snapshot.lock() {
                known.insert(repo, listed);
            }
        }
    }
}

impl Gh {
    /// Like [`Self::run_gh`], but an answer that failed only for some of the aliases of a query (`gh` exits 1 when the
    /// errors list is not empty) is returned when it still holds the repository; those aliases are null in it.
    fn run_gh_partial(&self, args: &[String], shown: &str) -> Result<String, GitHostError> {
        let mut command = Command::new(&self.program);
        command.args(args);
        let ran = timed::run(&mut command, GH_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => GitHostError::Run(source),
            TimedError::TimedOut { .. } => GitHostError::Failed {
                command: shown.to_owned(),
                message: error.to_string(),
            },
        })?;
        if ran.success() || ran.stdout.contains("\"repository\":{") {
            return Ok(ran.stdout);
        }
        Err(GitHostError::Failed {
            command: shown.to_owned(),
            message: ran.stderr.trim().to_owned(),
        })
    }

    /// Like [`Self::run_gh`], but an answer that failed only for some aliases of a query (`gh` exits 1 when the errors
    /// list is not empty) is returned when it still holds data; those aliases are null in it.
    fn run_gh_data(&self, args: &[String], shown: &str) -> Result<String, GitHostError> {
        let mut command = Command::new(&self.program);
        command.args(args);
        let ran = timed::run(&mut command, GH_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => GitHostError::Run(source),
            TimedError::TimedOut { .. } => GitHostError::Failed {
                command: shown.to_owned(),
                message: error.to_string(),
            },
        })?;
        if ran.success() || holds_data(&ran.stdout) {
            return Ok(ran.stdout);
        }
        Err(GitHostError::Failed {
            command: shown.to_owned(),
            message: ran.stderr.trim().to_owned(),
        })
    }

    pub(crate) fn run_gh(&self, args: &[String], shown: &str) -> Result<String, GitHostError> {
        let mut command = Command::new(&self.program);
        command.args(args);
        let ran = timed::run(&mut command, GH_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => GitHostError::Run(source),
            TimedError::TimedOut { .. } => GitHostError::Failed {
                command: shown.to_owned(),
                message: error.to_string(),
            },
        })?;
        if !ran.success() {
            return Err(GitHostError::Failed {
                command: shown.to_owned(),
                message: ran.stderr.trim().to_owned(),
            });
        }
        Ok(ran.stdout)
    }
}

const REPLY_MUTATION: &str = "mutation($thread: ID!, $body: String!) { \
addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $thread, body: $body}) { comment { id } } }";

/// Reads the id of the comment a post made: `data.addPullRequestReviewThreadReply.comment.id` of a thread reply, the
/// `node_id` of a conversation comment.
///
/// # Errors
///
/// Returns the parser's error, including for an answer without the id.
pub fn parse_reply_id(text: &str, thread: bool) -> Result<String, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let id = if thread {
        value.pointer("/data/addPullRequestReviewThreadReply/comment/id")
    } else {
        value.get("node_id")
    };
    id.and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| serde::de::Error::custom("the answer holds no comment id"))
}

const PAGE_INFO: &str = "pageInfo { hasNextPage endCursor }";
const COMMENT_FIELDS: &str = "id databaseId author { login } body createdAt lastEditedAt";
const THREAD_COMMENT_FIELDS: &str =
    "id databaseId author { login } body createdAt lastEditedAt pullRequestReview { id }";

fn pull_connection_query(connection: &str, selection: &str) -> String {
    format!(
        "query($owner: String!, $name: String!, $number: Int!, $after: String) {{ \
repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{ \
{connection}(first: 100, after: $after) {{ {PAGE_INFO} nodes {{ {selection} }} }} }} }} }}"
    )
}

fn thread_comments_query() -> String {
    format!(
        "query($thread: ID!, $after: String) {{ node(id: $thread) {{ ... on PullRequestReviewThread {{ \
comments(first: 100, after: $after) {{ {PAGE_INFO} nodes {{ {THREAD_COMMENT_FIELDS} }} }} }} }} }}"
    )
}

fn threads_selection() -> String {
    format!(
        "id isResolved path line originalLine comments(first: 100) {{ {PAGE_INFO} nodes {{ {THREAD_COMMENT_FIELDS} }} }}"
    )
}

/// The most pull requests one [`GitHost::pr_comments_many`] request reads.
pub const COMMENTS_BATCH: usize = 20;

fn read_targets_via(run: Runner<'_>, repo: &str, numbers: &[i64]) -> Option<Listed> {
    let (host, owner, name) = split_repo_url(&format!("https://{repo}"))?;
    let mut prs = Vec::new();
    for chunk in numbers.chunks(SNAPSHOT_BATCH) {
        let shown = format!("api graphql {owner}/{name} pull requests x{}", chunk.len());
        let variables = [("owner", owner.clone()), ("name", name.clone())];
        let args = graphql_args(&host, &targets_query(chunk), &variables);
        let text = run(&args, &shown).ok()?;
        prs.extend(parse_targets(&text, chunk).ok()?.into_iter().flatten());
    }
    Some(Listed { prs })
}

/// The snapshot key of the repository a pull request URL names: lowercase `host/owner/name`, on any host.
fn pr_key(url: &str) -> Option<String> {
    let (host, owner, name, _) = split_pr_url(url)?;
    Some(format!("{host}/{owner}/{name}").to_ascii_lowercase())
}

/// The snapshot key of a git remote URL (`git@host:owner/name.git`, `ssh://git@host/owner/name`,
/// `https://host/owner/name.git`).
fn remote_key(url: &str) -> Option<String> {
    let host = if let Some((_, rest)) = url.split_once("://") {
        rest.split('/')
            .next()?
            .rsplit('@')
            .next()?
            .split(':')
            .next()?
    } else {
        url.split_once(':')?.0.rsplit('@').next()?
    };
    let repo = headwork_core::guard::repo_from_url(url)?;
    (!host.is_empty()).then(|| format!("{host}/{repo}").to_ascii_lowercase())
}

/// The pull request numbers to read per repository (lowercase `host/owner/name`) for the URLs among `urls`, on any host.
fn targets_by_repo(urls: &[String]) -> BTreeMap<String, Vec<i64>> {
    let mut wanted: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for url in urls {
        if let Some(key) = pr_key(url)
            && let Some((_, _, _, number)) = split_pr_url(url)
        {
            let numbers = wanted.entry(key).or_default();
            if !numbers.contains(&number) {
                numbers.push(number);
            }
        }
    }
    wanted
}

/// The open pull request of `branch` among those the snapshot holds; a merged or closed one, or none, is not an answer.
fn open_pr_of_branch(listed: &Listed, branch: &str) -> Option<PrInfo> {
    listed
        .prs
        .iter()
        .find(|pr| pr.state == PrState::Open && pr.facts.branch.as_deref() == Some(branch))
        .cloned()
}

type Runner<'a> = &'a dyn Fn(&[String], &str) -> Result<String, GitHostError>;

const MAX_ACTIVITY_PAGES: usize = 50;

/// Lists the first page of each repository of `repos`, grouped by host and chunked, asking `run` for each request.
fn activity_first_via(
    run: Runner<'_>,
    repos: &[(&str, Option<&str>)],
) -> Vec<Result<ActivityPage, GitHostError>> {
    let failed = |message: String| GitHostError::Failed {
        command: "api graphql".to_owned(),
        message,
    };
    let mut out: Vec<Option<Result<ActivityPage, GitHostError>>> =
        repos.iter().map(|_| None).collect();
    let mut groups: BTreeMap<String, Vec<(usize, String, String)>> = BTreeMap::new();
    for (at, (repo, _)) in repos.iter().enumerate() {
        match split_repo_url(repo)
            .filter(|(_, owner, name)| is_plain_name(owner) && is_plain_name(name))
        {
            Some((host, owner, name)) => {
                groups.entry(host).or_default().push((at, owner, name));
            }
            None => out[at] = Some(Err(failed(format!("`{repo}` is not a repository URL")))),
        }
    }
    for (host, members) in groups {
        for chunk in members.chunks(ACTIVITY_BATCH) {
            let shown = format!("api graphql {} repositories pulls", chunk.len());
            let named: Vec<(&str, &str)> = chunk
                .iter()
                .map(|(_, owner, name)| (owner.as_str(), name.as_str()))
                .collect();
            let args = graphql_args(&host, &activity_batch_query(&named), &[]);
            let pages = run(&args, &shown).and_then(|text| {
                parse_activity_batch(&text, chunk.len()).map_err(|source| GitHostError::Parse {
                    command: shown.clone(),
                    source,
                })
            });
            match pages {
                Ok(pages) => {
                    for ((at, owner, name), page) in chunk.iter().zip(pages) {
                        out[*at] = Some(
                            page.map_err(|message| failed(format!("{owner}/{name}: {message}"))),
                        );
                    }
                }
                Err(error) => {
                    for (at, _, _) in chunk {
                        out[*at] = Some(Err(failed(error.to_string())));
                    }
                }
            }
        }
    }
    out.into_iter()
        .map(|answer| answer.unwrap_or_else(|| Err(failed("no answer".to_owned()))))
        .collect()
}

/// The most repositories one [`GitHost::pr_activity_first`] request lists.
const ACTIVITY_BATCH: usize = 10;

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn activity_batch_query(repos: &[(&str, &str)]) -> String {
    let aliases = repos
        .iter()
        .enumerate()
        .map(|(at, (owner, name))| {
            format!(
                "r{at}: repository(owner: \"{owner}\", name: \"{name}\") {{ pullRequests(first: 100, \
orderBy: {{field: UPDATED_AT, direction: DESC}}, states: [OPEN, MERGED, CLOSED]) {{ \
pageInfo {{ hasNextPage endCursor }} nodes {{ number state updatedAt mergedAt closedAt }} }} }} "
            )
        })
        .collect::<Vec<_>>()
        .concat();
    format!("query {{ {aliases}}}")
}

const ACTIVITY_QUERY: &str = "query($owner: String!, $name: String!, $after: String) { \
repository(owner: $owner, name: $name) { pullRequests(first: 100, after: $after, \
orderBy: {field: UPDATED_AT, direction: DESC}, states: [OPEN, MERGED, CLOSED]) { \
pageInfo { hasNextPage endCursor } nodes { number state updatedAt mergedAt closedAt } } } }";

fn graphql_args(host: &str, query: &str, variables: &[(&str, String)]) -> Vec<String> {
    let mut args = vec!["api".to_owned()];
    if host != "github.com" {
        args.push("--hostname".to_owned());
        args.push(host.to_owned());
    }
    args.extend([
        "graphql".to_owned(),
        "-f".to_owned(),
        format!("query={query}"),
    ]);
    for (key, value) in variables {
        args.push(if *key == "number" { "-F" } else { "-f" }.to_owned());
        args.push(format!("{key}={value}"));
    }
    args
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawActivity {
    number: i64,
    state: String,
    #[serde(default)]
    updated_at: String,
    merged_at: Option<String>,
    closed_at: Option<String>,
}

/// Parses one page of the activity listing into its pull requests and the cursor of the next page, when there is one.
///
/// # Errors
///
/// Returns the parser's error, including for an answer without the listing.
pub fn parse_activity(text: &str) -> Result<(Vec<PrActivity>, Option<String>), serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let found = value
        .pointer("/data/repository/pullRequests")
        .cloned()
        .ok_or_else(|| serde::de::Error::custom("the answer holds no pull request list"))?;
    activity_page(found)
}

/// Parses the answer of an aliased listing of `count` repositories (`r0`, `r1`, ...), one first page or the reason there is
/// none for each, in order.
///
/// # Errors
///
/// Returns the parser's error, including for an answer without data.
pub fn parse_activity_batch(
    text: &str,
    count: usize,
) -> Result<Vec<Result<ActivityPage, String>>, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let data = value
        .pointer("/data")
        .filter(|data| data.is_object())
        .ok_or_else(|| serde::de::Error::custom("the answer holds no data"))?;
    Ok((0..count)
        .map(|at| {
            let found = data
                .pointer(&format!("/r{at}/pullRequests"))
                .cloned()
                .ok_or_else(|| "the host did not answer for it".to_owned())?;
            let (list, next) = activity_page(found).map_err(|error| error.to_string())?;
            Ok(ActivityPage {
                list,
                more: next.is_some(),
            })
        })
        .collect())
}

fn activity_page(
    found: serde_json::Value,
) -> Result<(Vec<PrActivity>, Option<String>), serde_json::Error> {
    let page: Nodes<RawActivity> = serde_json::from_value(found)?;
    let next = page.next_cursor();
    let list = page
        .nodes
        .into_iter()
        .map(|raw| PrActivity {
            number: raw.number,
            state: raw.state.to_lowercase(),
            updated_at: raw.updated_at,
            merged_at: raw.merged_at,
            closed_at: raw.closed_at,
        })
        .collect();
    Ok((list, next))
}

fn batch_query(numbers: &[i64]) -> String {
    let comment = format!("{PAGE_INFO} nodes {{ {COMMENT_FIELDS} }}");
    let thread_comment = format!("{PAGE_INFO} nodes {{ {THREAD_COMMENT_FIELDS} }}");
    let pulls = numbers
        .iter()
        .map(|number| {
            format!(
                "p{number}: pullRequest(number: {number}) {{ updatedAt comments(first: 100) {{ {comment} }} \
reviews(first: 100) {{ {comment} }} reviewThreads(first: 100) {{ {PAGE_INFO} nodes {{ id isResolved path line \
originalLine comments(first: 100) {{ {thread_comment} }} }} }} }} "
            )
        })
        .collect::<Vec<_>>()
        .concat();
    format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {pulls}}} }}"
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPull {
    #[serde(default)]
    updated_at: String,
    comments: Nodes<RawComment>,
    reviews: Nodes<RawComment>,
    review_threads: Nodes<RawThread>,
}

fn fits_one_page(pull: &RawPull) -> bool {
    pull.comments.next_cursor().is_none()
        && pull.reviews.next_cursor().is_none()
        && pull.review_threads.next_cursor().is_none()
        && pull
            .review_threads
            .nodes
            .iter()
            .all(|thread| thread.comments.next_cursor().is_none())
}

fn thread_comments(thread: RawThread, found: &mut Vec<PrComment>) {
    let line = thread.line.or(thread.original_line);
    for raw in thread.comments.nodes {
        found.push(PrComment {
            thread_id: Some(thread.id.clone()),
            resolved: thread.is_resolved,
            path: thread.path.clone(),
            line,
            ..plain_comment(raw, CommentKind::Thread)
        });
    }
}

/// Parses the answer of a batched comments read for the pull requests `numbers`, in that order.
///
/// # Errors
///
/// Returns the parser's error, including for an answer without the repository (`gh` prints the errors of a query it could
/// not run as JSON too).
pub fn parse_batch(text: &str, numbers: &[i64]) -> Result<Vec<PrBatchRead>, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let repository = value
        .pointer("/data/repository")
        .filter(|repository| repository.is_object())
        .ok_or_else(|| serde::de::Error::custom("the answer holds no repository"))?;
    let mut reads = Vec::new();
    for number in numbers {
        let pull = repository
            .get(format!("p{number}"))
            .filter(|pull| pull.is_object())
            .map(|pull| serde_json::from_value::<RawPull>(pull.clone()))
            .transpose()?;
        reads.push(match pull {
            None => PrBatchRead {
                number: *number,
                updated_at: None,
                comments: None,
            },
            Some(pull) if !fits_one_page(&pull) => PrBatchRead {
                number: *number,
                updated_at: Some(pull.updated_at),
                comments: None,
            },
            Some(pull) => {
                let updated_at = pull.updated_at;
                let mut found = assemble_plain(pull.comments.nodes, pull.reviews.nodes);
                for thread in pull.review_threads.nodes {
                    thread_comments(thread, &mut found);
                }
                PrBatchRead {
                    number: *number,
                    updated_at: Some(updated_at),
                    comments: Some(found),
                }
            }
        });
    }
    Ok(reads)
}

/// The host, owner, repository and number a pull request URL names.
pub(crate) fn split_pr_url(url: &str) -> Option<(String, String, String, i64)> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let mut parts = rest.split('/');
    let host = parts.next()?;
    let owner = parts.next()?;
    let name = parts.next()?;
    let pull = parts.next()?;
    let number = parts.next()?.parse().ok()?;
    (pull == "pull" && !host.is_empty() && !owner.is_empty() && !name.is_empty())
        .then(|| (host.to_owned(), owner.to_owned(), name.to_owned(), number))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    #[serde(default)]
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Nodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<T>,
    page_info: Option<PageInfo>,
}

impl<T> Nodes<T> {
    fn next_cursor(&self) -> Option<String> {
        self.page_info
            .as_ref()
            .filter(|info| info.has_next_page)
            .and_then(|info| info.end_cursor.clone())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawComment {
    id: String,
    database_id: Option<i64>,
    author: Option<RawAuthor>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    created_at: String,
    last_edited_at: Option<String>,
    pull_request_review: Option<RawReview>,
}

#[derive(Deserialize)]
struct RawReview {
    id: String,
}

#[derive(Deserialize)]
struct RawAuthor {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawThread {
    id: String,
    #[serde(default)]
    is_resolved: bool,
    path: Option<String>,
    line: Option<i64>,
    original_line: Option<i64>,
    comments: Nodes<RawComment>,
}

/// One GraphQL request of the comments read: the query and its variables (`number` is sent typed, the rest as strings).
pub type GraphqlFetch<'a> = dyn FnMut(&str, &[(&str, String)]) -> Result<String, GitHostError> + 'a;

fn request_page<T: serde::de::DeserializeOwned>(
    fetch: &mut GraphqlFetch<'_>,
    shown: &str,
    (query, variables, pointer): (&str, &[(&str, String)], &str),
) -> Result<Nodes<T>, GitHostError> {
    let parse = |source| GitHostError::Parse {
        command: shown.to_owned(),
        source,
    };
    let text = fetch(query, variables)?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(parse)?;
    let found = value.pointer(pointer).cloned().ok_or_else(|| {
        parse(serde::de::Error::custom(
            "the answer holds no such connection",
        ))
    })?;
    serde_json::from_value(found).map_err(parse)
}

fn read_connection<T: serde::de::DeserializeOwned>(
    fetch: &mut GraphqlFetch<'_>,
    shown: &str,
    request: (&str, &[(&str, String)], &str),
    first: Option<Nodes<T>>,
) -> Result<Vec<T>, GitHostError> {
    let (query, base, pointer) = request;
    let mut variables = base.to_vec();
    let mut all = Vec::new();
    let mut current = first;
    loop {
        let page = match current.take() {
            Some(page) => page,
            None => request_page(fetch, shown, (query, &variables, pointer))?,
        };
        let next = page.next_cursor();
        all.extend(page.nodes);
        let Some(cursor) = next else {
            return Ok(all);
        };
        variables.retain(|(key, _)| *key != "after");
        variables.push(("after", cursor));
    }
}

/// Reads every comment of a pull request through `fetch`, paging each connection until GraphQL reports no next page.
///
/// The connections are the conversation comments, reviews, review threads and the comments of each thread. The result is
/// the conversation comments, then the reviews with a body, then the comments of each review thread.
///
/// # Errors
///
/// Returns the first error of `fetch`, and [`GitHostError::Parse`] for an answer that does not read, including one
/// without the pull request (`gh` prints the errors of a query it could not run as JSON too).
pub fn read_pr_comments(
    fetch: &mut GraphqlFetch<'_>,
    shown: &str,
    base: &[(&str, String)],
) -> Result<Vec<PrComment>, GitHostError> {
    let pull = "/data/repository/pullRequest";
    let comments = read_connection::<RawComment>(
        fetch,
        shown,
        (
            &pull_connection_query("comments", COMMENT_FIELDS),
            base,
            &format!("{pull}/comments"),
        ),
        None,
    )?;
    let reviews = read_connection::<RawComment>(
        fetch,
        shown,
        (
            &pull_connection_query("reviews", COMMENT_FIELDS),
            base,
            &format!("{pull}/reviews"),
        ),
        None,
    )?;
    let threads = read_connection::<RawThread>(
        fetch,
        shown,
        (
            &pull_connection_query("reviewThreads", &threads_selection()),
            base,
            &format!("{pull}/reviewThreads"),
        ),
        None,
    )?;
    let mut found = assemble_plain(comments, reviews);
    for thread in threads {
        let replies = read_connection::<RawComment>(
            fetch,
            shown,
            (
                &thread_comments_query(),
                &[("thread", thread.id.clone())],
                "/data/node/comments",
            ),
            Some(thread.comments),
        )?;
        thread_comments(
            RawThread {
                comments: Nodes {
                    nodes: replies,
                    page_info: None,
                },
                ..thread
            },
            &mut found,
        );
    }
    Ok(found)
}

fn plain_comment(raw: RawComment, kind: CommentKind) -> PrComment {
    PrComment {
        id: raw.id,
        database_id: raw.database_id,
        kind,
        thread_id: None,
        resolved: false,
        author: raw.author.map_or_else(|| "ghost".to_owned(), |a| a.login),
        body: raw.body,
        path: None,
        line: None,
        created_at: raw.created_at,
        edited_at: raw.last_edited_at,
        review_id: raw.pull_request_review.map(|review| review.id),
    }
}

fn assemble_plain(comments: Vec<RawComment>, reviews: Vec<RawComment>) -> Vec<PrComment> {
    let mut found: Vec<PrComment> = comments
        .into_iter()
        .map(|raw| plain_comment(raw, CommentKind::Issue))
        .collect();
    found.extend(
        reviews
            .into_iter()
            .filter(|raw| !raw.body.trim().is_empty())
            .map(|raw| plain_comment(raw, CommentKind::Review)),
    );
    found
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

/// Whether a failed `gh pr merge` says that GitHub gave no answer (a server or connection failure), so that it is not
/// known whether it merged.
#[must_use]
pub fn gave_no_answer(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        let line = line.trim().to_lowercase();
        [
            "post \"https://",
            "get \"https://",
            "error connecting to ",
            "http 5",
            "graphql: something went wrong",
            "unexpected eof",
            "read tcp ",
            "write tcp ",
            "stream error:",
            "http2:",
        ]
        .iter()
        .any(|start| line.starts_with(start))
    })
}

#[derive(Deserialize)]
struct RawWorkflows {
    workflows: Vec<RawWorkflow>,
}

#[derive(Deserialize)]
struct RawWorkflow {
    path: String,
}

/// Whether the answer of the workflows listing names a workflow file of the repository; the `dynamic/` ones GitHub adds
/// itself, such as a Pages build, do not count.
///
/// # Errors
///
/// Returns the parser's error when the JSON does not read.
pub fn parse_workflows(text: &str) -> Result<bool, serde_json::Error> {
    let raw: RawWorkflows = serde_json::from_str(text)?;
    Ok(raw
        .workflows
        .iter()
        .any(|workflow| workflow.path.starts_with(".github/workflows/")))
}

/// What `gh pr checks --json` is asked for: every field of [`RawCheck`].
const CHECK_ROW_FIELDS: &str = "name,bucket,link,workflow,event";

#[derive(Deserialize)]
struct RawCheck {
    name: String,
    bucket: String,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    workflow: Option<String>,
    #[serde(default)]
    event: Option<String>,
}

impl RunCheck for RawCheck {
    fn failed(&self) -> bool {
        matches!(self.bucket.as_str(), "fail" | "cancel")
    }

    fn run(&self) -> Option<Run<'_>> {
        let (_, after) = self.link.as_deref()?.split_once("/actions/runs/")?;
        Run::of(
            after.split('/').next()?.parse().ok(),
            self.workflow.as_deref(),
            self.event.as_deref(),
        )
    }
}

/// Turns what `gh pr checks --json name,bucket,link,workflow,event` left into the checks, without the failed and
/// cancelled ones of a run that a newer run of the same workflow and event replaced.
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
    Ok(drop_replaced(raw)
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

/// Parses the JSON of `gh pr view --json mergeCommit`: the commit's id, `None` for a pull request that is not merged.
///
/// # Errors
///
/// Returns the JSON error when the text is not the expected object.
pub fn parse_merge_commit(text: &str) -> Result<Option<String>, serde_json::Error> {
    #[derive(Deserialize)]
    struct Commit {
        oid: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct View {
        merge_commit: Option<Commit>,
    }
    let view: View = serde_json::from_str(text)?;
    Ok(view
        .merge_commit
        .and_then(|commit| commit.oid)
        .filter(|oid| !oid.is_empty()))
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

/// Whether `text` is a GraphQL answer with a `data` object, whatever its spacing; `gh` exits 1 for an answer whose errors
/// list is not empty even when most aliases were read.
fn holds_data(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .is_ok_and(|value| value.get("data").is_some_and(serde_json::Value::is_object))
}

const TARGET_FIELDS: &str = "number state url createdAt title headRefName headRefOid reviewDecision mergeable mergedAt \
commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { pageInfo { hasNextPage endCursor } nodes { __typename \
... on CheckRun { status conclusion checkSuite { workflowRun { databaseId event workflow { name } } } } \
... on StatusContext { state } } } } } } }";

fn targets_query(numbers: &[i64]) -> String {
    let pulls = numbers
        .iter()
        .map(|number| format!("p{number}: pullRequest(number: {number}) {{ {TARGET_FIELDS} }} "))
        .collect::<Vec<_>>()
        .concat();
    format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {pulls}}} }}"
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTarget {
    number: i64,
    state: String,
    url: String,
    created_at: Option<String>,
    title: Option<String>,
    head_ref_name: Option<String>,
    head_ref_oid: Option<String>,
    review_decision: Option<String>,
    mergeable: Option<String>,
    merged_at: Option<String>,
    commits: Option<Nodes<RawTargetCommit>>,
}

#[derive(Deserialize)]
struct RawTargetCommit {
    commit: RawTargetCommitInner,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTargetCommitInner {
    status_check_rollup: Option<RawTargetRollup>,
}

#[derive(Deserialize)]
struct RawTargetRollup {
    contexts: Nodes<RollupEntry>,
}

/// Parses the answer of a targeted read of the pull requests `numbers` (`p<number>` aliases of one repository): each one's
/// facts, or none for one the host could not resolve.
///
/// # Errors
///
/// Returns the parser's error, including for an answer without the repository.
pub fn parse_targets(
    text: &str,
    numbers: &[i64],
) -> Result<Vec<Option<PrInfo>>, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    let repository = value
        .pointer("/data/repository")
        .filter(|repository| repository.is_object())
        .ok_or_else(|| serde::de::Error::custom("the answer holds no repository"))?;
    let mut found = Vec::new();
    for number in numbers {
        let pull = repository
            .get(format!("p{number}"))
            .filter(|pull| pull.is_object());
        found.push(match pull {
            Some(pull) => {
                let raw: RawTarget = serde_json::from_value(pull.clone())?;
                let rollup = raw
                    .commits
                    .and_then(|commits| commits.nodes.into_iter().next())
                    .and_then(|node| node.commit.status_check_rollup);
                let paged = rollup
                    .as_ref()
                    .is_some_and(|rollup| rollup.contexts.next_cursor().is_some());
                let rollup = rollup.map(|rollup| drop_replaced(rollup.contexts.nodes));
                (!paged).then(|| {
                    pr_of(RawPr {
                        number: raw.number,
                        state: raw.state,
                        url: raw.url,
                        created_at: raw.created_at,
                        title: raw.title,
                        head_ref_name: raw.head_ref_name,
                        head_ref_oid: raw.head_ref_oid,
                        status_check_rollup: rollup,
                        review_decision: raw.review_decision,
                        mergeable: raw.mergeable,
                        merged_at: raw.merged_at,
                    })
                })
            }
            None => None,
        });
    }
    Ok(found)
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

/// A reply the fake host was asked to post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedReply {
    /// The pull request it went to.
    pub url: String,
    /// The review thread it replies in; none for a conversation comment.
    pub thread: Option<String>,
    /// The text, marker included.
    pub body: String,
    /// The id the host gave it.
    pub id: String,
}

/// A git host in memory.
#[derive(Debug, Default)]
pub struct FakeGit {
    prs: RefCell<HashMap<String, PrInfo>>,
    texts: RefCell<HashMap<String, String>>,
    merge_commits: RefCell<HashMap<String, String>>,
    merge_commit_reads: std::cell::Cell<u64>,
    files: RefCell<HashMap<String, Vec<String>>>,
    files_down: std::cell::Cell<bool>,
    texts_down: std::cell::Cell<bool>,
    lookups_down: std::cell::Cell<bool>,
    lost: RefCell<Vec<String>>,
    repository_lost: RefCell<Option<String>>,
    any_spelling: std::cell::Cell<bool>,
    checks: RefCell<HashMap<i64, Vec<CheckInfo>>>,
    workflows: std::cell::Cell<bool>,
    workflows_down: std::cell::Cell<bool>,
    refusals: RefCell<Vec<String>>,
    merges: RefCell<Vec<(String, String)>>,
    lookups: std::cell::Cell<u64>,
    comments: RefCell<HashMap<String, Vec<PrComment>>>,
    comments_down: std::cell::Cell<bool>,
    posts_down: std::cell::Cell<bool>,
    posts: RefCell<Vec<PostedReply>>,
    user: RefCell<Option<String>>,
    reads: RefCell<Vec<String>>,
    activity: RefCell<HashMap<String, Vec<PrActivity>>>,
    long_pulls: RefCell<Vec<String>>,
    listings: std::cell::Cell<usize>,
    floors: RefCell<Vec<(String, Option<String>)>>,
    queries: std::cell::Cell<usize>,
    prefetched: RefCell<Vec<Vec<String>>>,
    page_size: std::cell::Cell<Option<usize>>,
    listings_down: RefCell<Vec<String>>,
    batches_down: std::cell::Cell<bool>,
    batches: RefCell<Vec<(String, Vec<i64>)>>,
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

    /// Says whether the repository has workflows; it has none until told.
    pub fn set_workflows(&self, present: bool) {
        self.workflows.set(present);
    }

    /// Makes every read of the workflows fail (`down`) or work again.
    pub fn set_workflows_down(&self, down: bool) {
        self.workflows_down.set(down);
    }

    /// Refuses the next merges with these texts, one each, first first; the merge after them goes through.
    pub fn refuse_merges(&self, texts: &[&str]) {
        *self.refusals.borrow_mut() = texts.iter().map(|text| (*text).to_owned()).collect();
    }

    /// The merges asked for so far: the pull request's URL and the head commit it was pinned to.
    #[must_use]
    pub fn merges(&self) -> Vec<(String, String)> {
        self.merges.borrow().clone()
    }

    /// Sets the paths the pull request at `url` changes; it changes none until told.
    pub fn set_files(&self, url: &str, files: &[&str]) {
        self.files.borrow_mut().insert(
            url.to_owned(),
            files.iter().map(|file| (*file).to_owned()).collect(),
        );
    }

    /// Makes every read of a pull request's files fail (`down`) or work again.
    pub fn set_files_down(&self, down: bool) {
        self.files_down.set(down);
    }

    /// Sets what the pull request at `url` says about itself.
    pub fn set_text(&self, url: &str, text: &str) {
        self.texts
            .borrow_mut()
            .insert(url.to_owned(), text.to_owned());
    }

    /// How many times a merge commit was asked for.
    #[must_use]
    pub const fn merge_commit_reads(&self) -> u64 {
        self.merge_commit_reads.get()
    }

    /// Sets the commit the pull request at `url` left on its base branch.
    pub fn set_merge_commit(&self, url: &str, commit: &str) {
        self.merge_commits
            .borrow_mut()
            .insert(url.to_owned(), commit.to_owned());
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

    /// Makes the host unable to resolve the repository, as after it was deleted: every lookup by branch or URL fails with that.
    pub fn lose_repository(&self, name: &str) {
        *self.repository_lost.borrow_mut() = Some(name.to_owned());
    }

    /// Makes a lookup by URL find a pull request whose URL differs in case or a slash at the end, as the real host does.
    pub fn answer_any_spelling(&self) {
        self.any_spelling.set(true);
    }

    fn unresolvable(name: &str) -> GitHostError {
        GitHostError::Failed {
            command: "pr view".to_owned(),
            message: format!(
                "GraphQL: Could not resolve to a Repository with the name '{name}'. (repository)"
            ),
        }
    }

    /// Makes the pull request at `url` alone one the host cannot resolve.
    pub fn lose(&self, url: &str) {
        self.lost.borrow_mut().push(url.to_owned());
    }

    /// Sets the pull request of a branch.
    pub fn set(&self, branch: &str, pr: PrInfo) {
        self.prs.borrow_mut().insert(branch.to_owned(), pr);
    }

    /// Sets the comments of the pull request at `url`.
    pub fn set_comments(&self, url: &str, comments: Vec<PrComment>) {
        self.comments.borrow_mut().insert(url.to_owned(), comments);
    }

    /// Makes every read of a pull request's comments or of the signed-in login fail (`down`) or work again.
    pub fn set_comments_down(&self, down: bool) {
        self.comments_down.set(down);
    }

    /// Makes every post of a reply fail (`down`) or work again, while reads of comments keep working.
    pub fn set_posts_down(&self, down: bool) {
        self.posts_down.set(down);
    }

    /// Sets the login the host is signed in as; `me` until then.
    pub fn set_user(&self, login: &str) {
        *self.user.borrow_mut() = Some(login.to_owned());
    }

    /// The replies posted so far, oldest first.
    #[must_use]
    pub fn posted(&self) -> Vec<PostedReply> {
        self.posts.borrow().clone()
    }

    /// Sets what the activity listing of the repository at `repo` (see [`repo_url_of`]) says, newest change first.
    pub fn set_activity(&self, repo: &str, list: Vec<PrActivity>) {
        self.activity.borrow_mut().insert(repo.to_owned(), list);
    }

    /// Makes the batched read give the pull request at `url` without comments, as one whose lists need more than a page.
    pub fn set_long_pull(&self, url: &str) {
        self.long_pulls.borrow_mut().push(url.to_owned());
    }

    /// Makes every batched comments read fail (`down`) or work again, while the listings keep answering.
    pub fn set_batches_down(&self, down: bool) {
        self.batches_down.set(down);
    }

    /// How many activity listings were asked for.
    #[must_use]
    pub const fn listings(&self) -> usize {
        self.listings.get()
    }

    /// The pull requests the host was told of by [`GitHost::prefetch_prs`], one list per call, oldest call first.
    #[must_use]
    pub fn prefetched(&self) -> Vec<Vec<String>> {
        self.prefetched.borrow().clone()
    }

    /// Cuts the first page of a listing at `size` pull requests, so a longer one needs the paged read.
    pub fn set_page_size(&self, size: usize) {
        self.page_size.set(Some(size));
    }

    /// Makes the listing of the repository at `repo` fail while the others keep answering.
    pub fn set_listing_down(&self, repo: &str) {
        self.listings_down.borrow_mut().push(repo.to_owned());
    }

    /// How many requests listed first pages, each for any number of repositories.
    #[must_use]
    pub const fn listing_queries(&self) -> usize {
        self.queries.get()
    }

    /// The listings asked for so far, oldest first: the repository and how far back each was to reach.
    #[must_use]
    pub fn listing_floors(&self) -> Vec<(String, Option<String>)> {
        self.floors.borrow().clone()
    }

    /// The batched comment reads so far: the repository and the numbers of each.
    #[must_use]
    pub fn batches(&self) -> Vec<(String, Vec<i64>)> {
        self.batches.borrow().clone()
    }

    /// How many times the comments of the pull request at `url` were read.
    #[must_use]
    pub fn comment_reads(&self, url: &str) -> usize {
        self.reads
            .borrow()
            .iter()
            .filter(|read| *read == url)
            .count()
    }
}

impl GitHost for FakeGit {
    fn pr_for_branch(&self, _dir: &Path, branch: &str) -> Result<Option<PrInfo>, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        if self.lookups_down.get() {
            return Err(GitHostError::Failed {
                command: "pr list".to_owned(),
                message: "host unreachable".to_owned(),
            });
        }
        if let Some(name) = self.repository_lost.borrow().as_deref() {
            return Err(Self::unresolvable(name));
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
        if let Some(name) = self.repository_lost.borrow().as_deref() {
            return Err(Self::unresolvable(name));
        }
        if self.lost.borrow().iter().any(|lost| lost == url) {
            return Err(Self::unresolvable("acme/demo"));
        }
        let named = |pr: &&PrInfo| {
            pr.url == url
                || (self.any_spelling.get() && headwork_core::loop_cycle::same_pr(&pr.url, url))
        };
        Ok(self.prs.borrow().values().find(named).cloned())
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

    fn merge_pr(&self, url: &str, head: &str) -> Result<MergeAnswer, GitHostError> {
        self.merges
            .borrow_mut()
            .push((url.to_owned(), head.to_owned()));
        let mut refusals = self.refusals.borrow_mut();
        if refusals.is_empty() {
            for pr in self
                .prs
                .borrow_mut()
                .values_mut()
                .filter(|pr| pr.url == url)
            {
                pr.state = PrState::Merged;
            }
            Ok(MergeAnswer::Merged)
        } else {
            Ok(MergeAnswer::Refused(refusals.remove(0)))
        }
    }

    fn has_workflows(&self, _url: &str) -> Result<bool, GitHostError> {
        if self.workflows_down.get() {
            return Err(GitHostError::Failed {
                command: "api actions/workflows".to_owned(),
                message: "workflows unavailable".to_owned(),
            });
        }
        Ok(self.workflows.get())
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

    fn pr_files(&self, url: &str) -> Result<Vec<String>, GitHostError> {
        self.lookups.set(self.lookups.get() + 1);
        if self.files_down.get() {
            return Err(GitHostError::Failed {
                command: "api pulls/files".to_owned(),
                message: "files unavailable".to_owned(),
            });
        }
        Ok(self.files.borrow().get(url).cloned().unwrap_or_default())
    }

    fn pr_merge_commit(&self, url: &str) -> Result<Option<String>, GitHostError> {
        self.merge_commit_reads
            .set(self.merge_commit_reads.get() + 1);
        self.lookups.set(self.lookups.get() + 1);
        if self.lookups_down.get() {
            return Err(GitHostError::Failed {
                command: "pr view".to_owned(),
                message: "host unavailable".to_owned(),
            });
        }
        Ok(self.merge_commits.borrow().get(url).cloned())
    }

    fn pr_comments(&self, url: &str) -> Result<Vec<PrComment>, GitHostError> {
        self.reads.borrow_mut().push(url.to_owned());
        if self.comments_down.get() {
            return Err(GitHostError::Failed {
                command: "api graphql".to_owned(),
                message: "comments unavailable".to_owned(),
            });
        }
        Ok(self.comments.borrow().get(url).cloned().unwrap_or_default())
    }

    fn prefetch_prs(&self, urls: &[String]) {
        self.prefetched.borrow_mut().push(urls.to_vec());
    }

    fn pr_activity_first(
        &self,
        repos: &[(&str, Option<&str>)],
    ) -> Vec<Result<ActivityPage, GitHostError>> {
        self.queries.set(self.queries.get() + 1);
        repos
            .iter()
            .map(|(repo, since)| {
                let mut list = self.pr_activity(repo, *since)?;
                let more = self.page_size.get().is_some_and(|size| list.len() > size);
                if let Some(size) = self.page_size.get() {
                    list.truncate(size);
                }
                Ok(ActivityPage { list, more })
            })
            .collect()
    }

    fn pr_activity(
        &self,
        repo: &str,
        since: Option<&str>,
    ) -> Result<Vec<PrActivity>, GitHostError> {
        self.listings.set(self.listings.get() + 1);
        self.floors
            .borrow_mut()
            .push((repo.to_owned(), since.map(str::to_owned)));
        if self.comments_down.get() || self.listings_down.borrow().iter().any(|down| down == repo) {
            return Err(GitHostError::Failed {
                command: "api graphql".to_owned(),
                message: "listing unavailable".to_owned(),
            });
        }
        let mut list = self
            .activity
            .borrow()
            .get(repo)
            .cloned()
            .unwrap_or_default();
        if let Some(since) = since {
            let cut = list.iter().position(|pr| pr.updated_at.as_str() < since);
            if let Some(cut) = cut {
                list.truncate(cut + 1);
            }
        }
        Ok(list)
    }

    fn pr_comments_many(
        &self,
        repo: &str,
        numbers: &[i64],
    ) -> Result<Vec<PrBatchRead>, GitHostError> {
        self.batches
            .borrow_mut()
            .push((repo.to_owned(), numbers.to_vec()));
        if self.comments_down.get() || self.batches_down.get() {
            return Err(GitHostError::Failed {
                command: "api graphql".to_owned(),
                message: "comments unavailable".to_owned(),
            });
        }
        let activity = self.activity.borrow();
        let listed = activity.get(repo);
        Ok(numbers
            .iter()
            .map(|number| {
                let url = format!("{repo}/pull/{number}");
                let long = self.long_pulls.borrow().contains(&url);
                self.reads.borrow_mut().push(url.clone());
                PrBatchRead {
                    number: *number,
                    updated_at: listed
                        .and_then(|list| list.iter().find(|pr| pr.number == *number))
                        .map(|pr| pr.updated_at.clone()),
                    comments: (!long).then(|| {
                        self.comments
                            .borrow()
                            .get(&url)
                            .cloned()
                            .unwrap_or_default()
                    }),
                }
            })
            .collect())
    }

    fn post_pr_reply(
        &self,
        url: &str,
        thread: Option<&str>,
        body: &str,
    ) -> Result<String, GitHostError> {
        if self.comments_down.get() || self.posts_down.get() {
            return Err(GitHostError::Failed {
                command: "api reply".to_owned(),
                message: "post refused".to_owned(),
            });
        }
        let mut posts = self.posts.borrow_mut();
        let id = format!("reply-{}", posts.len() + 1);
        posts.push(PostedReply {
            url: url.to_owned(),
            thread: thread.map(str::to_owned),
            body: body.to_owned(),
            id: id.clone(),
        });
        Ok(id)
    }

    fn current_user(&self) -> Result<String, GitHostError> {
        if self.comments_down.get() {
            return Err(GitHostError::Failed {
                command: "api user".to_owned(),
                message: "user unavailable".to_owned(),
            });
        }
        Ok(self
            .user
            .borrow()
            .clone()
            .unwrap_or_else(|| "me".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;

    #[test]
    fn the_merge_commit_is_read_from_the_view() {
        let merged = r#"{"mergeCommit":{"oid":"abc123"}}"#;
        assert_eq!(
            parse_merge_commit(merged).ok().flatten().as_deref(),
            Some("abc123")
        );
        assert_eq!(
            parse_merge_commit(r#"{"mergeCommit":null}"#).ok(),
            Some(None)
        );
        assert_eq!(
            parse_merge_commit(r#"{"mergeCommit":{"oid":""}}"#).ok(),
            Some(None)
        );
        assert!(parse_merge_commit("nope").is_err());
    }

    #[test]
    fn the_activity_listing_reads_state_stamps_and_the_next_cursor() {
        let text = r#"{"data":{"repository":{"pullRequests":{"pageInfo":{"hasNextPage":true,"endCursor":"c1"},
            "nodes":[{"number":9,"state":"MERGED","updatedAt":"2026-12-11T10:00:00Z","mergedAt":"2026-12-10T10:00:00Z",
            "closedAt":"2026-12-10T10:00:00Z"},{"number":8,"state":"OPEN","updatedAt":"2026-12-09T10:00:00Z",
            "mergedAt":null,"closedAt":null}]}}}}"#;
        let (list, next) = parse_activity(text).unwrap();
        assert_eq!(next.as_deref(), Some("c1"));
        assert_eq!(list[0].state, "merged");
        assert_eq!(list[0].merged_at.as_deref(), Some("2026-12-10T10:00:00Z"));
        assert_eq!((list[1].number, list[1].state.as_str()), (8, "open"));
        assert!(parse_activity("{}").is_err());
    }

    #[test]
    fn an_aliased_listing_gives_each_repository_its_page_and_a_null_alias_its_reason() {
        let text = r#"{"data":{"r0":{"pullRequests":{"pageInfo":{"hasNextPage":true,"endCursor":"c"},
            "nodes":[{"number":3,"state":"OPEN","updatedAt":"2026-12-11T10:00:00Z","mergedAt":null,"closedAt":null}]}},
            "r1":null,"r2":{"pullRequests":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[]}}}}"#;
        let pages = parse_activity_batch(text, 3).unwrap();
        let first = pages[0].as_ref().unwrap();
        assert!(first.more);
        assert_eq!(first.list[0].number, 3);
        assert!(pages[1].is_err(), "the alias the host could not resolve");
        let last = pages[2].as_ref().unwrap();
        assert!(!last.more && last.list.is_empty());
        assert!(parse_activity_batch("{}", 1).is_err());
    }

    #[test]
    fn a_targeted_read_gives_each_pull_request_its_facts_and_a_null_alias_none() {
        let text = r#"{"data":{"repository":{"p7":{"number":7,"state":"OPEN","url":"https://github.com/o/r/pull/7",
            "createdAt":"2026-12-19T10:00:00Z","title":"t","headRefName":"b","headRefOid":"abc","reviewDecision":"APPROVED",
            "mergeable":"MERGEABLE","mergedAt":null,"commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"nodes":[
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"FAILURE"}]}}}}]}},
            "p8":null,"p9":{"number":9,"state":"MERGED","url":"https://github.com/o/r/pull/9","mergedAt":"2026-12-19T09:00:00Z",
            "commits":{"nodes":[{"commit":{"statusCheckRollup":null}}]}}}}}"#;
        let found = parse_targets(text, &[7, 8, 9]).unwrap();
        let seven = found[0].as_ref().unwrap();
        assert_eq!((seven.number, seven.state), (7, PrState::Open));
        assert_eq!(seven.facts.branch.as_deref(), Some("b"));
        assert_eq!(seven.facts.checks, ChecksState::Failing);
        assert_eq!(seven.facts.review, ReviewDecision::Approved);
        assert_eq!(seven.facts.mergeable, Mergeable::Mergeable);
        assert!(found[1].is_none(), "the alias the host could not resolve");
        let nine = found[2].as_ref().unwrap();
        assert_eq!(
            (nine.state, nine.facts.checks),
            (PrState::Merged, ChecksState::None)
        );
        assert!(parse_targets("{}", &[7]).is_err());
    }

    #[test]
    fn a_pull_request_with_more_than_a_page_of_checks_is_left_to_the_full_read() {
        let text = r#"{"data":{"repository":{"p7":{"number":7,"state":"OPEN","url":"https://github.com/o/r/pull/7",
            "commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"pageInfo":{"hasNextPage":true,"endCursor":"c"},
            "nodes":[{"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"}]}}}}]}}}}}"#;
        assert!(parse_targets(text, &[7]).unwrap()[0].is_none());
    }

    #[test]
    fn an_answer_with_data_is_kept_whatever_its_spacing_and_one_without_is_not() {
        assert!(holds_data(r#"{"data": {"r0": null}, "errors": []}"#));
        assert!(!holds_data(r#"{"data":null,"errors":[{}]}"#));
        assert!(!holds_data("not json"));
    }

    fn listed_pr(number: i64, state: PrState, branch: &str) -> PrInfo {
        PrInfo {
            repo: "o/r".to_owned(),
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            state,
            created_at: None,
            facts: PrFacts {
                branch: Some(branch.to_owned()),
                ..PrFacts::default()
            },
        }
    }

    #[test]
    fn the_snapshot_answers_a_branch_only_with_an_open_pull_request() {
        let listed = Listed {
            prs: vec![
                listed_pr(1, PrState::Merged, "work"),
                listed_pr(2, PrState::Open, "work"),
                listed_pr(3, PrState::Closed, "gone"),
            ],
        };
        assert_eq!(open_pr_of_branch(&listed, "work").unwrap().number, 2);
        assert!(
            open_pr_of_branch(&listed, "gone").is_none(),
            "falls through to gh pr view"
        );
        assert!(open_pr_of_branch(&listed, "other").is_none());
    }

    #[test]
    fn urls_are_grouped_by_host_and_repository_without_case_or_repeats() {
        let urls: Vec<String> = [
            "https://github.com/O/R/pull/2",
            "https://github.com/o/r/pull/2",
            "https://github.com/o/r/pull/5",
            "https://github.com/o/s/pull/1",
            "https://ghe.example.com/o/r/pull/9",
        ]
        .map(str::to_owned)
        .to_vec();
        let wanted = targets_by_repo(&urls);
        assert_eq!(wanted["github.com/o/r"], [2, 5]);
        assert_eq!(wanted["github.com/o/s"], [1]);
        assert_eq!(wanted["ghe.example.com/o/r"], [9], "a GHE URL is batched");
        assert_eq!(wanted.len(), 3, "{wanted:?}");
    }

    #[test]
    fn remote_urls_of_every_form_give_the_key_of_their_pull_requests() {
        for url in [
            "git@ghe.example.com:O/R.git",
            "ssh://git@ghe.example.com/o/r",
            "https://ghe.example.com/o/r.git",
        ] {
            assert_eq!(
                remote_key(url).as_deref(),
                Some("ghe.example.com/o/r"),
                "{url}"
            );
        }
        assert_eq!(
            pr_key("https://ghe.example.com/O/R/pull/3").as_deref(),
            Some("ghe.example.com/o/r")
        );
        assert_eq!(remote_key("origin"), None);
    }

    #[test]
    fn mixed_hosts_make_one_call_each_and_the_enterprise_one_names_its_host() {
        let urls: Vec<String> = [
            "https://github.com/o/r/pull/1",
            "https://ghe.example.com/o/r/pull/1",
        ]
        .map(str::to_owned)
        .to_vec();
        let calls = RefCell::new(Vec::new());
        let run = |args: &[String], _: &str| {
            calls.borrow_mut().push(args.join(" "));
            Ok(
                r#"{"data":{"repository":{"p1":{"number":1,"state":"OPEN","url":"u"}}}}"#
                    .to_owned(),
            )
        };
        for (key, numbers) in targets_by_repo(&urls) {
            assert!(read_targets_via(&run, &key, &numbers).is_some(), "{key}");
        }
        let calls = calls.into_inner();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(
            calls
                .iter()
                .filter(|c| c.contains("--hostname ghe.example.com"))
                .count(),
            1
        );
        assert_eq!(calls.iter().filter(|c| c.contains("--hostname")).count(), 1);
    }

    const LAST_NUMBER: i64 = 26;

    #[test]
    fn a_snapshot_read_asks_in_chunks_and_any_failed_chunk_leaves_the_repository_to_gh_pr_view() {
        let numbers: Vec<i64> = (1..=LAST_NUMBER).collect();
        let calls = std::cell::Cell::new(0);
        let run = |args: &[String], _: &str| {
            calls.set(calls.get() + 1);
            let query = args.iter().find(|a| a.starts_with("query=")).unwrap();
            let pulls: Vec<String> = (1..=LAST_NUMBER)
                .filter(|n| query.contains(&format!("p{n}: ")))
                .map(|n| format!(r#""p{n}":{{"number":{n},"state":"OPEN","url":"https://github.com/o/r/pull/{n}"}}"#))
                .collect();
            Ok(format!(
                r#"{{"data":{{"repository":{{{}}}}}}}"#,
                pulls.join(",")
            ))
        };
        let listed = read_targets_via(&run, "github.com/o/r", &numbers).unwrap();
        assert_eq!(calls.get(), 2, "25 and 1");
        assert_eq!(listed.prs.len(), numbers.len());
        let failing = |_: &[String], shown: &str| {
            Err(GitHostError::Failed {
                command: shown.to_owned(),
                message: "down".to_owned(),
            })
        };
        assert!(read_targets_via(&failing, "github.com/o/r", &numbers).is_none());
    }

    #[test]
    fn more_than_ten_repositories_are_listed_in_chunks_and_each_gets_its_own_page() {
        let names: Vec<String> = (0..12)
            .map(|n| format!("https://github.com/o/repo{n}"))
            .collect();
        let mut asked: Vec<(&str, Option<&str>)> =
            names.iter().map(|n| (n.as_str(), None)).collect();
        asked.insert(3, ("not a url", None));
        let run = |args: &[String], _: &str| {
            let query = args.iter().find(|a| a.starts_with("query=")).unwrap();
            let mut pages = Vec::new();
            for at in 0..ACTIVITY_BATCH {
                if let Some(rest) = query
                    .split(&format!("r{at}: repository(owner: \"o\", name: \""))
                    .nth(1)
                {
                    let name = rest.split('"').next().unwrap();
                    let number: i64 = name.trim_start_matches("repo").parse().unwrap();
                    let head = format!(
                        r#""r{at}":{{"pullRequests":{{"pageInfo":{{"hasNextPage":false}},"#
                    );
                    let node = format!(
                        r#""nodes":[{{"number":{number},"state":"OPEN","updatedAt":"t"}}]}}}}"#
                    );
                    pages.push(head + &node);
                }
            }
            Ok(format!(r#"{{"data":{{{}}}}}"#, pages.join(",")))
        };
        let answers = activity_first_via(&run, &asked);
        assert_eq!(answers.len(), 13);
        assert!(answers[3].is_err(), "the invalid URL");
        for (at, answer) in answers.iter().enumerate() {
            if at == 3 {
                continue;
            }
            let repo = if at < 3 { at } else { at - 1 };
            assert_eq!(
                answer.as_ref().unwrap().list[0].number,
                i64::try_from(repo).unwrap(),
                "repository {repo}"
            );
        }
    }

    #[test]
    fn a_targeted_query_asks_for_exactly_the_numbers_it_is_given() {
        let query = targets_query(&[7, 12]);
        assert!(query.contains("p7: pullRequest(number: 7)"), "{query}");
        assert!(query.contains("p12: pullRequest(number: 12)"), "{query}");
        assert!(
            !query.contains("first: 100, orderBy"),
            "no listing: {query}"
        );
    }

    #[test]
    fn an_aliased_listing_query_names_every_repository_once() {
        let query = activity_batch_query(&[("o", "a"), ("o", "b")]);
        assert!(
            query.contains("r0: repository(owner: \"o\", name: \"a\")"),
            "{query}"
        );
        assert!(
            query.contains("r1: repository(owner: \"o\", name: \"b\")"),
            "{query}"
        );
        assert!(is_plain_name("me-sim_2.x") && !is_plain_name("a\"b") && !is_plain_name(""));
    }

    #[test]
    fn a_batched_read_gives_each_pull_request_its_comments_and_marks_the_ones_to_page() {
        let page = r#"{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":"#;
        let more = r#"{"pageInfo":{"hasNextPage":true,"endCursor":"c"},"nodes":[]}"#;
        let comment = r#"{"id":"IC_1","databaseId":1,"author":{"login":"me"},"body":"hi",
            "createdAt":"2026-12-01T00:00:00Z","lastEditedAt":null}"#;
        let edited = r#"{"id":"RC_1","databaseId":2,"author":{"login":"me"},"body":"agent: hi",
            "createdAt":"2026-12-01T00:00:00Z","lastEditedAt":"2026-12-02T00:00:00Z","pullRequestReview":{"id":"PRR_1"}}"#;
        let thread = format!(
            r#"{{"id":"T1","isResolved":true,"path":"a.rs","line":3,"originalLine":null,"comments":{page}[{edited}]}}}}"#
        );
        let text = format!(
            r#"{{"data":{{"repository":{{
            "p1":{{"updatedAt":"U1","comments":{page}[{comment}]}},"reviews":{page}[]}},"reviewThreads":{page}[{thread}]}}}},
            "p2":{{"updatedAt":"U2","comments":{more},"reviews":{page}[]}},"reviewThreads":{page}[]}}}},
            "p3":null}}}}}}"#
        );
        let reads = parse_batch(&text, &[1, 2, 3]).unwrap();
        let first = reads[0].comments.as_ref().unwrap();
        assert_eq!(reads[0].updated_at.as_deref(), Some("U1"));
        assert_eq!(first.len(), 2);
        assert_eq!(first[1].thread_id.as_deref(), Some("T1"));
        assert!(first[1].resolved);
        assert_eq!(first[1].line, Some(3));
        assert_eq!(first[1].edited_at.as_deref(), Some("2026-12-02T00:00:00Z"));
        assert_eq!(first[1].review_id.as_deref(), Some("PRR_1"));
        assert_eq!(
            (first[0].edited_at.as_deref(), first[0].review_id.as_deref()),
            (None, None)
        );
        assert!(reads[1].comments.is_none(), "longer than a page");
        assert_eq!(reads[1].updated_at.as_deref(), Some("U2"));
        assert!(
            reads[2].comments.is_none() && reads[2].updated_at.is_none(),
            "unknown"
        );
        assert!(parse_batch(r#"{"data":null}"#, &[1]).is_err());
    }

    #[test]
    fn a_repository_is_named_by_the_url_of_its_pull_requests() {
        assert_eq!(
            repo_url_of("https://github.com/o/r/pull/7").as_deref(),
            Some("https://github.com/o/r")
        );
        assert_eq!(repo_url_of("https://github.com/o/r/issues/7"), None);
        assert_eq!(number_of_url("https://ghe.x/o/r/pull/12"), Some(12));
        assert_eq!(
            split_repo_url("https://ghe.x/o/r"),
            Some(("ghe.x".to_owned(), "o".to_owned(), "r".to_owned()))
        );
    }

    #[test]
    fn a_batched_query_aliases_each_number() {
        let query = batch_query(&[5, 9]);
        assert!(
            query.contains("p5: pullRequest(number: 5)")
                && query.contains("p9: pullRequest(number: 9)")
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
    fn a_merge_that_got_no_answer_is_told_from_a_refusal() {
        for lost in [
            "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
            "Post \"https://api.github.com/graphql\": dial tcp: lookup api.github.com: no such host",
            "Post \"https://api.github.com/graphql\": read tcp: connection reset by peer",
            "error connecting to api.github.com\ncheck your internet connection",
            "GraphQL: Something went wrong while executing your query.",
            "unexpected EOF",
            "read tcp 10.0.0.2:51000->140.82.112.6:443: wsarecv: An existing connection was forcibly closed.",
            "write tcp 10.0.0.2:51000->140.82.112.6:443: write: broken pipe",
            "stream error: stream ID 1; CANCEL",
            "http2: client connection lost",
        ] {
            assert!(gave_no_answer(lost), "{lost}");
        }
        for answered in [
            "GraphQL: Required status check \"tls-tests\" is expected. (mergePullRequest)",
            "GraphQL: Required status check \"timeout-tests\" is expected. (mergePullRequest)",
            "X Pull request x/connection-pool#5 is not mergeable: the merge commit cannot be cleanly created.",
            "X Pull request rustls/rustls#5 is not mergeable: the base branch policy prohibits the merge.",
            "HTTP 403: Resource not accessible",
        ] {
            assert!(!gave_no_answer(answered), "{answered}");
        }
    }

    #[test]
    fn workflows_of_the_repository_count_and_the_ones_github_adds_do_not() {
        let listing = |paths: &[&str]| {
            let rows: Vec<String> = paths
                .iter()
                .map(|path| format!("{{\"path\":\"{path}\"}}"))
                .collect();
            format!(
                "{{\"total_count\":{},\"workflows\":[{}]}}",
                paths.len(),
                rows.join(",")
            )
        };
        assert!(!parse_workflows(&listing(&[])).unwrap(), "none");
        assert!(
            !parse_workflows(&listing(&["dynamic/pages/pages-build-deployment"])).unwrap(),
            "added"
        );
        assert!(
            parse_workflows(&listing(&[".github/workflows/check.yml"])).unwrap(),
            "own"
        );
        assert!(
            parse_workflows("{}").is_err(),
            "an unreadable answer is never none"
        );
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

    /// (name, bucket, run id, workflow, event); a zero id is a check outside GitHub Actions.
    type Row = (&'static str, &'static str, u64, &'static str, &'static str);
    type Case = (
        &'static str,
        &'static [Row],
        &'static [(&'static str, CheckBucket)],
    );

    fn listed(rows: &[Row]) -> Vec<(String, CheckBucket)> {
        let json: Vec<serde_json::Value> = rows
            .iter()
            .map(|&(name, bucket, id, workflow, event)| {
                let link = match id {
                    0 => "https://ci.example/build/9".to_owned(),
                    id => format!("https://github.com/o/r/actions/runs/{id}/job/5"),
                };
                serde_json::json!({"name": name, "bucket": bucket, "link": link, "workflow": workflow, "event": event})
            })
            .collect();
        let text = serde_json::Value::Array(json).to_string();
        interpret_checks("pr checks 1", &text, "")
            .unwrap()
            .into_iter()
            .map(|check| (check.name, check.bucket))
            .collect()
    }

    #[test]
    fn failed_checks_of_a_replaced_run_are_ignored_and_no_others() {
        use CheckBucket::{Fail, Pass, Pending};
        const PR: &str = "pull_request";
        let cases: [Case; 8] = [
            (
                "before the new summary job registers",
                &[
                    ("test-linux", "cancel", 1, "gate", PR),
                    ("gate", "fail", 1, "gate", PR),
                    ("test-linux (1)", "pending", 2, "gate", PR),
                ],
                &[("test-linux (1)", Pending)],
            ),
            (
                "after it registers",
                &[
                    ("test-linux", "cancel", 1, "gate", PR),
                    ("test-linux (1)", "pass", 2, "gate", PR),
                    ("gate", "pass", 2, "gate", PR),
                ],
                &[("test-linux (1)", Pass), ("gate", Pass)],
            ),
            (
                "cancelled with no newer run",
                &[("a", "cancel", 1, "gate", PR), ("b", "pass", 1, "gate", PR)],
                &[("a", Fail), ("b", Pass)],
            ),
            (
                "a failure of the newest run",
                &[("a", "pass", 1, "gate", PR), ("b", "fail", 2, "gate", PR)],
                &[("a", Pass), ("b", Fail)],
            ),
            (
                "another workflow or event replaces nothing",
                &[
                    ("a", "fail", 1, "gate", PR),
                    ("b", "pass", 2, "full", PR),
                    ("c", "pass", 3, "gate", "push"),
                ],
                &[("a", Fail), ("b", Pass), ("c", Pass)],
            ),
            (
                "pending checks of an older run stay",
                &[
                    ("a", "pending", 1, "gate", PR),
                    ("b", "pass", 2, "gate", PR),
                ],
                &[("a", Pending), ("b", Pass)],
            ),
            (
                "a check without a run, workflow or event is kept and replaces nothing",
                &[
                    ("status", "fail", 0, "gate", PR),
                    ("no-workflow", "fail", 1, "", PR),
                    ("no-event", "fail", 1, "gate", ""),
                    ("old", "fail", 1, "gate", PR),
                    ("new", "pass", 9, "", PR),
                ],
                &[
                    ("status", Fail),
                    ("no-workflow", Fail),
                    ("no-event", Fail),
                    ("old", Fail),
                    ("new", Pass),
                ],
            ),
            (
                "the order is by run id, not by position",
                &[
                    ("new", "pass", 2, "gate", PR),
                    ("late", "cancel", 1, "gate", PR),
                ],
                &[("new", Pass)],
            ),
        ];
        for (case, rows, expected) in cases {
            let expected: Vec<(String, CheckBucket)> = expected
                .iter()
                .map(|&(name, bucket)| (name.to_owned(), bucket))
                .collect();
            assert_eq!(listed(rows), expected, "{case}");
        }
    }

    #[test]
    fn both_readers_ask_for_what_tells_a_run_apart() {
        let asked: Vec<&str> = CHECK_ROW_FIELDS.split(',').collect();
        assert_eq!(asked, ["name", "bucket", "link", "workflow", "event"]);
        assert!(
            targets_query(&[7]).contains(
                "... on CheckRun { status conclusion checkSuite { workflowRun { databaseId event workflow { name } } } }"
            ),
            "{}",
            targets_query(&[7])
        );
    }

    #[test]
    fn a_targeted_read_ignores_the_failed_checks_of_a_replaced_run() {
        let node = |conclusion: &str, id: u64| {
            format!(
                r#"{{"__typename":"CheckRun","status":"COMPLETED","conclusion":"{conclusion}",
                "checkSuite":{{"workflowRun":{{"databaseId":{id},"event":"pull_request","workflow":{{"name":"gate"}}}}}}}}"#
            )
        };
        let checks = |nodes: &[String]| {
            let text = format!(
                r#"{{"data":{{"repository":{{"p7":{{"number":7,"state":"OPEN","url":"https://github.com/o/r/pull/7",
                "commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"contexts":{{"nodes":[{}]}}}}}}}}]}}}}}}}}}}"#,
                nodes.join(",")
            );
            parse_targets(&text, &[7]).unwrap()[0]
                .as_ref()
                .unwrap()
                .facts
                .checks
        };
        let replaced = [node("CANCELLED", 1), node("FAILURE", 1), node("SUCCESS", 2)];
        assert_eq!(checks(&replaced), ChecksState::Passing);
        assert_eq!(
            checks(&[node("SUCCESS", 1), node("FAILURE", 2)]),
            ChecksState::Failing
        );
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
    fn only_a_repository_or_pull_request_the_host_does_not_know_is_unresolvable() {
        let failed = |message: &str| GitHostError::Failed {
            command: "pr view".to_owned(),
            message: message.to_owned(),
        };
        let cases = [
            (
                "GraphQL: Could not resolve to a Repository with the name 'o/r'. (repository)",
                true,
            ),
            (
                "GraphQL: Could not resolve to a PullRequest with the number of 71.",
                true,
            ),
            ("could not resolve host: github.com", false),
            ("HTTP 401: Bad credentials", false),
            ("timed out", false),
        ];
        for (message, expected) in cases {
            assert_eq!(failed(message).is_unresolvable(), expected, "{message}");
        }
        assert_eq!(
            failed(cases[0].0).lost_repository(),
            Some("o/r"),
            "it names the repository"
        );
        assert_eq!(failed(cases[1].0).lost_repository(), None, "no name");
        let run = GitHostError::Run(std::io::Error::other("no gh"));
        assert!(!run.is_unresolvable(), "gh did not run");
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

    #[test]
    fn the_id_of_a_posted_reply_is_read_from_either_answer() {
        let thread = r#"{"data":{"addPullRequestReviewThreadReply":{"comment":{"id":"PRRC_9"}}}}"#;
        let issue = r#"{"id":5,"node_id":"IC_9","body":"x"}"#;
        assert_eq!(parse_reply_id(thread, true).unwrap(), "PRRC_9");
        assert_eq!(parse_reply_id(issue, false).unwrap(), "IC_9");
        assert!(
            parse_reply_id(issue, true).is_err(),
            "a thread answer has its own shape"
        );
        assert!(parse_reply_id(r#"{"errors":[{"message":"no"}]}"#, true).is_err());
        assert!(parse_reply_id("not json", false).is_err());
    }

    #[test]
    fn the_fake_host_numbers_its_replies_and_keeps_what_was_posted() {
        let git = FakeGit::new();
        let first = git
            .post_pr_reply("https://github.com/o/r/pull/1", Some("T"), "a")
            .unwrap();
        let second = git
            .post_pr_reply("https://github.com/o/r/pull/1", None, "b")
            .unwrap();
        assert_ne!(first, second);
        let posted = git.posted();
        assert_eq!(posted.len(), 2);
        assert_eq!(posted[0].thread.as_deref(), Some("T"));
        assert_eq!(posted[1].thread, None);
        git.set_comments_down(true);
        assert!(
            git.post_pr_reply("https://github.com/o/r/pull/1", None, "c")
                .is_err()
        );
    }

    fn comment_nodes(prefix: &str, from: usize, to: usize) -> Vec<serde_json::Value> {
        (from..to)
            .map(|n| {
                serde_json::json!({
                    "id": format!("{prefix}{n}"),
                    "databaseId": n,
                    "author": {"login": "u"},
                    "body": "text",
                    "createdAt": "2026-12-10T00:00:00Z",
                })
            })
            .collect()
    }

    fn page(nodes: &[serde_json::Value], next: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
            "nodes": nodes,
        })
    }

    fn pull(field: &str, connection: &serde_json::Value) -> String {
        serde_json::json!({"data": {"repository": {"pullRequest": {field: connection}}}})
            .to_string()
    }

    fn thread(id: &str, replies: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "id": id, "isResolved": false, "path": "a.rs", "line": 3, "originalLine": null, "comments": replies,
        })
    }

    #[test]
    fn more_than_a_hundred_items_of_every_kind_are_all_read() {
        let mut asked: Vec<(String, Option<String>)> = Vec::new();
        let mut fetch = |query: &str, variables: &[(&str, String)]| {
            let after = variables
                .iter()
                .find(|(key, _)| *key == "after")
                .map(|(_, value)| value.clone());
            let kind = if query.contains("node(id") {
                "thread-replies"
            } else if query.contains("reviewThreads(") {
                "threads"
            } else if query.contains("reviews(") {
                "reviews"
            } else {
                "comments"
            };
            asked.push((kind.to_owned(), after.clone()));
            Ok(match (kind, after.as_deref()) {
                ("comments", None) => {
                    pull("comments", &page(&comment_nodes("c", 0, 100), Some("c100")))
                }
                ("comments", Some("c100")) => {
                    pull("comments", &page(&comment_nodes("c", 100, 130), None))
                }
                ("reviews", None) => {
                    pull("reviews", &page(&comment_nodes("r", 0, 100), Some("r100")))
                }
                ("reviews", Some("r100")) => {
                    pull("reviews", &page(&comment_nodes("r", 100, 101), None))
                }
                ("threads", None) => pull(
                    "reviewThreads",
                    &page(
                        &[thread(
                            "t0",
                            &page(&comment_nodes("a", 0, 100), Some("a100")),
                        )],
                        Some("t100"),
                    ),
                ),
                ("threads", Some("t100")) => pull(
                    "reviewThreads",
                    &page(
                        &[thread("t1", &page(&comment_nodes("b", 0, 2), None))],
                        None,
                    ),
                ),
                ("thread-replies", Some("a100")) => serde_json::json!({
                    "data": {"node": {"comments": page(&comment_nodes("a", 100, 140), None)}}
                })
                .to_string(),
                other => {
                    return Err(GitHostError::Failed {
                        command: "fetch".to_owned(),
                        message: format!("unexpected request {other:?}"),
                    });
                }
            })
        };
        let base = [
            ("owner", "o".to_owned()),
            ("name", "r".to_owned()),
            ("number", "7".to_owned()),
        ];
        let found = read_pr_comments(&mut fetch, "shown", &base).unwrap();
        let count = |kind: CommentKind| found.iter().filter(|c| c.kind == kind).count();
        assert_eq!(count(CommentKind::Issue), 130, "{asked:?}");
        assert_eq!(count(CommentKind::Review), 101, "{asked:?}");
        assert_eq!(count(CommentKind::Thread), 142, "{asked:?}");
        let late = found.iter().find(|c| c.id == "a139").unwrap();
        assert_eq!(late.thread_id.as_deref(), Some("t0"));
        assert_eq!(late.path.as_deref(), Some("a.rs"));
        assert!(
            found
                .iter()
                .any(|c| c.id == "b1" && c.thread_id.as_deref() == Some("t1"))
        );
    }

    #[test]
    fn an_answer_without_the_pull_request_is_a_parse_error() {
        let mut fetch =
            |_: &str, _: &[(&str, String)]| Ok(r#"{"data":{"repository":null}}"#.to_owned());
        let error = read_pr_comments(&mut fetch, "shown", &[]).unwrap_err();
        assert!(matches!(error, GitHostError::Parse { .. }), "{error:?}");
    }
}
