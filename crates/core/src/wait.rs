//! What `headwork wait` decides, from the facts the command observed.
//!
//! Whether the event a session waits on has happened, how long the command sleeps between looks, and how its timeout
//! reads. Pure: the binary observes and sleeps.

use std::time::Duration;

use crate::{JobState, PullState, ReviewState, TaskState};

/// First delay after the immediate first look.
pub const FIRST_DELAY: Duration = Duration::from_secs(10);

/// Longest delay between looks at a target that needs a `gh` call (a pull request or its checks).
pub const GH_CAP: Duration = Duration::from_secs(120);

/// Longest delay between looks at a target kept in the store (a review, a job, a task).
pub const STORE_CAP: Duration = Duration::from_secs(60);

/// How long looks may keep failing, without one success between, before the command gives up with "cannot tell".
pub const FAILURE_WINDOW: Duration = Duration::from_mins(15);

/// How long a `--merge` wait lets a repository with workflows take to register its first check.
pub const NO_CHECK_WINDOW: Duration = Duration::from_mins(10);

/// How long an all-passed set of checks must stay the same before a `--merge` wait merges: a job that needs another
/// registers only once that one ended.
pub const SETTLE: Duration = Duration::from_mins(1);

/// How long a `--merge` wait lets the host refuse a merge over a check still to come before it gives up.
pub const REFUSAL_WINDOW: Duration = Duration::from_mins(30);

/// Since when the registered checks have all passed, as the same set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Green {
    seen: Option<(Vec<String>, Duration)>,
}

impl Green {
    /// Takes the checks seen `at` this long into the wait and says how long this same set has been all passed or
    /// skipped; zero when it is not.
    pub fn observe(&mut self, checks: &[CheckFact], at: Duration) -> Duration {
        let passed = !checks.is_empty()
            && checks
                .iter()
                .all(|check| matches!(check.bucket, CheckBucket::Pass | CheckBucket::Skipped));
        if !passed {
            self.seen = None;
            return Duration::ZERO;
        }
        let mut names: Vec<String> = checks.iter().map(|check| check.name.clone()).collect();
        names.sort();
        match &self.seen {
            Some((known, since)) if *known == names => at.saturating_sub(*since),
            Some(_) | None => {
                self.seen = Some((names, at));
                Duration::ZERO
            }
        }
    }
}

/// A run of failed looks: it starts at the first failure, a success ends it, and it gives up once it has lasted a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureRun {
    since: Option<Duration>,
    window: Duration,
}

impl FailureRun {
    /// No failure yet; it gives up after failures of `window`.
    #[must_use]
    pub const fn new(window: Duration) -> Self {
        Self {
            since: None,
            window,
        }
    }

    /// A look succeeded: the run is over.
    pub const fn succeeded(&mut self) {
        self.since = None;
    }

    /// A look failed `at` this long after the wait started. True when failures have lasted the whole window.
    pub fn failed(&mut self, at: Duration) -> bool {
        let since = *self.since.get_or_insert(at);
        at.saturating_sub(since) >= self.window
    }

    /// How long the failures have lasted at `at`; zero when none is running.
    #[must_use]
    pub fn lasted(&self, at: Duration) -> Duration {
        self.since
            .map_or(Duration::ZERO, |since| at.saturating_sub(since))
    }

    /// Whether a failing run is on.
    #[must_use]
    pub const fn is_failing(&self) -> bool {
        self.since.is_some()
    }
}

/// A pull request as the command line names it: a number in the repository of the current directory, or a full URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrRef {
    /// A number, looked up in the repository checked out in the current directory.
    Number(i64),
    /// A full pull request URL.
    Url(String),
}

impl PrRef {
    /// Reads `157` or `https://github.com/owner/repo/pull/157`.
    ///
    /// # Errors
    ///
    /// Returns why the text is neither a positive number nor an http(s) URL.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if let Ok(number) = text.parse::<i64>() {
            return if number > 0 {
                Ok(Self::Number(number))
            } else {
                Err(format!("`{text}` is not a pull request number"))
            };
        }
        if text.starts_with("https://") || text.starts_with("http://") {
            return Ok(Self::Url(text.to_owned()));
        }
        Err(format!(
            "`{text}` is neither a pull request number nor a pull request URL"
        ))
    }

    /// The reference as the command line spells it.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Number(number) => number.to_string(),
            Self::Url(url) => url.clone(),
        }
    }
}

/// What one look at the target found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The event happened; the line says what.
    Holds(String),
    /// The event happened with a failed result; the line says what.
    Failed(String),
    /// Not yet: look again later.
    Pending,
    /// The event can no longer be told, or never could; the reason says why.
    CannotTell(String),
}

/// How one check of a pull request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckBucket {
    /// Passed.
    Pass,
    /// Failed or was cancelled.
    Fail,
    /// Queued or running.
    Pending,
    /// Skipped; counts as settled and not failed.
    Skipped,
}

/// One check of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFact {
    /// The check's name.
    pub name: String,
    /// Where it stands.
    pub bucket: CheckBucket,
}

/// What a session that is about to stop is waiting on, with nothing to wake it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitTarget<'a> {
    /// An open pull request of the task.
    Pr {
        /// Its number.
        number: i64,
        /// Its URL, which the wait commands take so that they cannot read another repository's pull request.
        url: &'a str,
        /// Whether `headwork wait --merge` may merge it: the task merges by itself and its project has no delivery
        /// script. `None` when that is not known.
        merges: Option<bool>,
    },
    /// An open review the task leads, by id.
    Review(i64),
    /// A running job of the task, by id.
    Job(i64),
}

impl WaitTarget<'_> {
    /// What it is, for a message: `pull request 157`.
    #[must_use]
    pub fn thing(&self) -> String {
        match self {
            Self::Pr { number, .. } => format!("pull request {number}"),
            Self::Review(id) => format!("review {id}"),
            Self::Job(id) => format!("job {id}"),
        }
    }

    /// The commands that wake the session when the target settles; for a pull request, the one for its checks and the
    /// one for a merge by someone else.
    #[must_use]
    pub fn command(&self) -> String {
        match self {
            Self::Pr { url, merges, .. } => {
                let checks = match merges {
                    Some(true) => {
                        format!("`headwork wait --checks {url} --merge` (checks, then the merge)")
                    }
                    Some(false) => format!("`headwork wait --checks {url}` (checks)"),
                    None => format!(
                        "`headwork wait --checks {url} --merge` (checks, then the merge) or `headwork wait --checks \
                         {url}` (checks only, on `merge: ask`)"
                    ),
                };
                format!("{checks} or `headwork wait --pr {url} --merged` (a merge by someone else)")
            }
            Self::Review(id) => format!("`headwork wait --review {id}`"),
            Self::Job(id) => format!("`headwork wait --job {id}`"),
        }
    }
}

/// What a recorded `headwork wait` waits on, as the command line named it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitedOn {
    /// `--pr` or `--checks`, by number or by URL.
    Pr(PrRef),
    /// `--review ID`.
    Review(i64),
    /// `--job ID`.
    Job(i64),
    /// `--task NAME`: matches no target of the `Stop` guard.
    Task,
}

impl WaitedOn {
    /// Whether this wait watches the target. A pull request by number alone never does: the number resolves in the
    /// wait's own folder, which may be another repository than the recorded pull request's.
    #[must_use]
    pub fn matches(&self, target: &WaitTarget<'_>) -> bool {
        match (self, target) {
            (Self::Pr(PrRef::Url(url)), WaitTarget::Pr { url: wanted, .. }) => url == wanted,
            (Self::Review(id), WaitTarget::Review(wanted))
            | (Self::Job(id), WaitTarget::Job(wanted)) => id == wanted,
            _ => false,
        }
    }
}

/// The first target, in the order given, that no live wait watches.
#[must_use]
pub fn first_unwatched<'a>(
    targets: &[WaitTarget<'a>],
    waits: &[WaitedOn],
) -> Option<WaitTarget<'a>> {
    targets
        .iter()
        .find(|target| !waits.iter().any(|wait| wait.matches(target)))
        .copied()
}

fn closed_unmerged(number: i64) -> Outcome {
    Outcome::CannotTell(format!("pull request {number} was closed unmerged"))
}

/// A pull request merged, as `--pr N --merged` reads it.
#[must_use]
pub fn pr_merged(number: i64, state: PullState) -> Outcome {
    match state {
        PullState::Merged => Outcome::Holds(format!("pull request {number} merged")),
        PullState::Closed => closed_unmerged(number),
        PullState::Open => Outcome::Pending,
    }
}

/// The line that reports failed checks of the pull request at `url`, with how to read why.
#[must_use]
pub fn checks_failed<S: std::borrow::Borrow<str>>(names: &[S], url: &str) -> String {
    format!(
        "checks failed: {}; `gh pr checks {url}` links each run, `gh run view <id> --log-failed` reads its log; rebase only if its base \
         already has the fix",
        names.join(", ")
    )
}

/// The checks of a pull request settled, as `--checks N` reads it.
///
/// No check reported yet keeps waiting. A pull request that merged or closed before its checks settled ends the wait.
#[must_use]
pub fn checks_settled(number: i64, url: &str, state: PullState, checks: &[CheckFact]) -> Outcome {
    let settled = !checks.is_empty()
        && checks
            .iter()
            .all(|check| check.bucket != CheckBucket::Pending);
    if settled {
        let failed: Vec<&str> = checks
            .iter()
            .filter(|check| check.bucket == CheckBucket::Fail)
            .map(|check| check.name.as_str())
            .collect();
        return if failed.is_empty() {
            Outcome::Holds("checks passed".to_owned())
        } else {
            Outcome::Failed(checks_failed(&failed, url))
        };
    }
    pr_merged(number, state)
}

/// What one look of `--checks N --merge` saw.
#[derive(Debug, Clone, Copy)]
pub struct MergeLook<'a> {
    /// Where the pull request is.
    pub state: PullState,
    /// The head commit seen when the wait started, the only one it may merge.
    pub pinned: &'a str,
    /// The head commit now.
    pub head: Option<&'a str>,
    /// Whether the host says it conflicts with its base.
    pub conflicting: bool,
    /// The checks registered for the head.
    pub checks: &'a [CheckFact],
    /// Whether the repository has GitHub workflows; read only when no check is registered.
    pub workflows: bool,
    /// How long the wait has run.
    pub waited: Duration,
    /// How long a repository with workflows may take to register a check.
    pub window: Duration,
    /// How long the same set of checks has been all passed ([`Green::observe`]).
    pub green_for: Duration,
    /// How long it must have been.
    pub settle: Duration,
}

/// What `--checks N --merge` does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeStep {
    /// Someone already merged it.
    Merged,
    /// It was closed unmerged.
    Closed,
    /// Its head is no longer the one the wait started on.
    HeadMoved,
    /// These checks failed or were cancelled.
    Failed(Vec<String>),
    /// No check is registered and it conflicts, so none will be.
    Conflict,
    /// No check registered within the window, though the repository has workflows.
    NoCheck,
    /// Not yet: look again later.
    Pending,
    /// Every check has stayed passed or skipped, or the repository has no workflows: merge the pinned commit.
    Merge,
}

/// Decides one look of a waiting merge. A failed check ends the wait without waiting for the others.
#[must_use]
pub fn merge_step(look: &MergeLook<'_>) -> MergeStep {
    match look.state {
        PullState::Merged => return MergeStep::Merged,
        PullState::Closed => return MergeStep::Closed,
        PullState::Open => {}
    }
    if look.head != Some(look.pinned) {
        return MergeStep::HeadMoved;
    }
    let failed: Vec<String> = look
        .checks
        .iter()
        .filter(|check| check.bucket == CheckBucket::Fail)
        .map(|check| check.name.clone())
        .collect();
    if !failed.is_empty() {
        return MergeStep::Failed(failed);
    }
    if look.checks.is_empty() {
        return if look.conflicting {
            MergeStep::Conflict
        } else if !look.workflows {
            MergeStep::Merge
        } else if look.waited >= look.window {
            MergeStep::NoCheck
        } else {
            MergeStep::Pending
        };
    }
    if look
        .checks
        .iter()
        .any(|check| check.bucket == CheckBucket::Pending)
        || look.green_for < look.settle
    {
        MergeStep::Pending
    } else {
        MergeStep::Merge
    }
}

/// Why the host refused a merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A required check is missing or still running: it may yet register, as a summary job does after the jobs it needs.
    RequiredCheck,
    /// Another merge moved the base branch meanwhile: the same merge may go through on the next look.
    BaseMoved,
    /// The branches conflict.
    Conflict,
    /// The head is not the pinned commit.
    HeadMoved,
    /// Anything else.
    Other,
}

/// Reads the text `gh pr merge` refused with.
///
/// `gh` says only "the base branch policy prohibits the merge" for a blocked pull request, which is a missing check
/// unless a review is what blocks it (`review_blocks`).
#[must_use]
pub fn refusal(message: &str, conflicting: bool, review_blocks: bool) -> Refusal {
    let text = message.to_lowercase();
    let has = |part: &str| text.contains(part);
    if has("head branch was modified") {
        Refusal::HeadMoved
    } else if has("base branch was modified") {
        Refusal::BaseMoved
    } else if conflicting || has("merge conflict") || has("cannot be cleanly created") {
        Refusal::Conflict
    } else if (has("required status check")
        && (has("expected") || has("pending") || has("queued") || has("in progress")))
        || (has("base branch policy prohibits the merge") && !review_blocks)
    {
        Refusal::RequiredCheck
    } else {
        Refusal::Other
    }
}

/// A review no longer being worked, as `--review N` reads it; `None` is an unknown id.
#[must_use]
pub fn review_settled(id: i64, state: Option<ReviewState>) -> Outcome {
    match state {
        None => Outcome::CannotTell(format!("no review {id}")),
        Some(ReviewState::Requested | ReviewState::Running | ReviewState::Rechecking) => {
            Outcome::Pending
        }
        Some(state) => Outcome::Holds(format!("review {id} is {state}")),
    }
}

/// What the binary saw of a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobFacts {
    /// The job's state in the store.
    pub state: JobState,
    /// Its process still runs as itself (or it has no pid to check).
    pub alive: bool,
}

/// A job being over, as `--job N` reads it; `None` is an unknown id.
#[must_use]
pub fn job_over(id: i64, job: Option<JobFacts>) -> Outcome {
    let Some(job) = job else {
        return Outcome::CannotTell(format!("no job {id}"));
    };
    match job.state {
        JobState::Done | JobState::Failed => Outcome::Holds(format!("job {id} is {}", job.state)),
        JobState::Running | JobState::Stopping if !job.alive => {
            Outcome::Holds(format!("job {id} is over: its process ended"))
        }
        JobState::Running | JobState::Stopping | JobState::Parked => Outcome::Pending,
    }
}

/// What the binary saw of a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFacts {
    /// The task's state.
    pub state: TaskState,
    /// The state of each pull request recorded for it.
    pub prs: Vec<PullState>,
}

/// A task's pull requests all merged, as `--task <name> --merged` reads it; `None` is an unknown task.
#[must_use]
pub fn task_merged(name: &str, task: Option<&TaskFacts>) -> Outcome {
    let Some(task) = task else {
        return Outcome::CannotTell(format!("no task {name}"));
    };
    if !task.prs.is_empty() && task.prs.iter().all(|state| *state == PullState::Merged) {
        return Outcome::Holds(format!("task {name}: every pull request merged"));
    }
    if task.prs.contains(&PullState::Closed) {
        return Outcome::CannotTell(format!("task {name} has a pull request closed unmerged"));
    }
    if matches!(
        task.state,
        TaskState::Closed | TaskState::Dropped | TaskState::Failed
    ) {
        return Outcome::CannotTell(format!(
            "task {name} ended ({}) without every pull request merged",
            task.state
        ));
    }
    Outcome::Pending
}

/// The delays between looks: starts at [`FIRST_DELAY`], grows by half each time, stops growing at `cap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    next: Duration,
    cap: Duration,
}

impl Backoff {
    /// A schedule that stops growing at `cap`.
    #[must_use]
    pub const fn new(cap: Duration) -> Self {
        Self {
            next: FIRST_DELAY,
            cap,
        }
    }

    /// A schedule of one fixed delay, for tests that must not wait.
    #[must_use]
    pub const fn fixed(delay: Duration) -> Self {
        Self {
            next: delay,
            cap: delay,
        }
    }

    /// The delay before the next look; the one after is longer until the cap.
    pub fn next_delay(&mut self) -> Duration {
        let now = self.next.min(self.cap);
        self.next = (now * 3 / 2).min(self.cap);
        now
    }
}

/// Reads a timeout such as `90s`, `30m`, `6h` or `1d`.
///
/// # Errors
///
/// Returns why the text is not a whole number followed by `s`, `m`, `h` or `d`, or is zero.
pub fn parse_timeout(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let bad = || format!("`{text}` is not a timeout: use 90s, 30m, 6h or 1d");
    let unit = text.chars().last().ok_or_else(bad)?;
    let seconds: u64 = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => return Err(bad()),
    };
    let amount: u64 = text
        .get(..text.len() - 1)
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(bad)?;
    match amount.checked_mul(seconds) {
        Some(0) => Err("the timeout must be above zero".to_owned()),
        Some(total) => Ok(Duration::from_secs(total)),
        None => Err(format!("`{text}` is too long a timeout")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, bucket: CheckBucket) -> CheckFact {
        CheckFact {
            name: name.to_owned(),
            bucket,
        }
    }

    fn holds(text: &str) -> Outcome {
        Outcome::Holds(text.to_owned())
    }

    fn cannot(text: &str) -> Outcome {
        Outcome::CannotTell(text.to_owned())
    }

    #[test]
    fn a_pull_request_is_waited_on_until_it_merges() {
        let cases = [
            (PullState::Open, Outcome::Pending),
            (PullState::Merged, holds("pull request 7 merged")),
            (
                PullState::Closed,
                cannot("pull request 7 was closed unmerged"),
            ),
        ];
        for (state, expected) in cases {
            assert_eq!(pr_merged(7, state), expected, "{state}");
        }
    }

    #[test]
    fn checks_settle_with_pass_or_fail_and_no_checks_keep_waiting() {
        use CheckBucket::{Fail, Pass, Pending, Skipped};
        const URL: &str = "https://example.test/pull/7";
        let cases = [
            (PullState::Open, vec![], Outcome::Pending),
            (
                PullState::Open,
                vec![check("a", Pass), check("b", Pending)],
                Outcome::Pending,
            ),
            (
                PullState::Open,
                vec![check("a", Pass), check("b", Skipped)],
                holds("checks passed"),
            ),
            (
                PullState::Open,
                vec![check("a", Pass), check("b", Fail), check("c", Fail)],
                Outcome::Failed(checks_failed(&["b", "c"], URL)),
            ),
            (
                PullState::Merged,
                vec![check("a", Pending)],
                holds("pull request 7 merged"),
            ),
            (
                PullState::Closed,
                vec![],
                cannot("pull request 7 was closed unmerged"),
            ),
            (
                PullState::Merged,
                vec![check("a", Fail)],
                Outcome::Failed(checks_failed(&["a"], URL)),
            ),
        ];
        for (state, checks, expected) in cases {
            assert_eq!(
                checks_settled(7, URL, state, &checks),
                expected,
                "{state} {checks:?}"
            );
        }
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "one table row per case")]
    fn a_waiting_merge_merges_only_a_pinned_head_whose_checks_are_settled() {
        use CheckBucket::{Fail, Pass, Pending, Skipped};
        let green = [check("a", Pass), check("b", Skipped)];
        let running = [check("a", Pass), check("b", Pending)];
        let red = [check("a", Fail), check("b", Pending)];
        let base = MergeLook {
            state: PullState::Open,
            pinned: "c1",
            head: Some("c1"),
            conflicting: false,
            checks: &green,
            workflows: true,
            waited: Duration::ZERO,
            window: NO_CHECK_WINDOW,
            green_for: SETTLE,
            settle: SETTLE,
        };
        let none = MergeLook {
            checks: &[],
            ..base
        };
        let failed = MergeStep::Failed(vec!["a".to_owned()]);
        let cases = [
            ("green", base, MergeStep::Merge),
            (
                "just green",
                MergeLook {
                    green_for: Duration::ZERO,
                    ..base
                },
                MergeStep::Pending,
            ),
            (
                "running",
                MergeLook {
                    checks: &running,
                    ..base
                },
                MergeStep::Pending,
            ),
            (
                "one failed",
                MergeLook {
                    checks: &red,
                    ..base
                },
                failed,
            ),
            (
                "merged",
                MergeLook {
                    state: PullState::Merged,
                    checks: &red,
                    ..base
                },
                MergeStep::Merged,
            ),
            (
                "closed",
                MergeLook {
                    state: PullState::Closed,
                    ..base
                },
                MergeStep::Closed,
            ),
            (
                "pushed",
                MergeLook {
                    head: Some("c2"),
                    ..base
                },
                MergeStep::HeadMoved,
            ),
            (
                "no head",
                MergeLook { head: None, ..base },
                MergeStep::HeadMoved,
            ),
            ("no check yet", none, MergeStep::Pending),
            (
                "no check",
                MergeLook {
                    waited: NO_CHECK_WINDOW,
                    ..none
                },
                MergeStep::NoCheck,
            ),
            (
                "no workflows",
                MergeLook {
                    workflows: false,
                    ..none
                },
                MergeStep::Merge,
            ),
            (
                "conflict",
                MergeLook {
                    conflicting: true,
                    ..none
                },
                MergeStep::Conflict,
            ),
        ];
        for (name, look, expected) in cases {
            assert_eq!(merge_step(&look), expected, "{name}");
        }
    }

    #[test]
    fn checks_count_as_green_from_the_first_look_that_saw_this_set_pass() {
        let at = Duration::from_secs;
        let one = [check("a", CheckBucket::Pass)];
        let two = [
            check("b", CheckBucket::Skipped),
            check("a", CheckBucket::Pass),
        ];
        let running = [check("a", CheckBucket::Pending)];
        let mut green = Green::default();
        assert_eq!(green.observe(&one, at(10)), Duration::ZERO);
        assert_eq!(green.observe(&one, at(40)), at(30));
        assert_eq!(
            green.observe(&two, at(50)),
            Duration::ZERO,
            "a late check starts over"
        );
        assert_eq!(green.observe(&two, at(120)), at(70));
        assert_eq!(green.observe(&running, at(130)), Duration::ZERO);
        assert_eq!(green.observe(&two, at(140)), Duration::ZERO);
    }

    #[test]
    fn a_refused_merge_reads_by_its_text() {
        let policy =
            "Pull request #5 is not mergeable: the base branch policy prohibits the merge.";
        let cases = [
            (
                "GraphQL: Required status check \"gate\" is expected. (mergePullRequest)",
                false,
                false,
                Refusal::RequiredCheck,
            ),
            (
                "Repository rule violations found\n\n2 of 2 required status checks are pending.",
                false,
                false,
                Refusal::RequiredCheck,
            ),
            (
                "Required status check \"gate\" is failing.",
                false,
                false,
                Refusal::Other,
            ),
            (policy, false, false, Refusal::RequiredCheck),
            (policy, false, true, Refusal::Other),
            (policy, true, false, Refusal::Conflict),
            (
                "is not mergeable: the merge commit cannot be cleanly created.",
                false,
                false,
                Refusal::Conflict,
            ),
            (
                "GraphQL: Head branch was modified. Review and try the merge again.",
                false,
                false,
                Refusal::HeadMoved,
            ),
            (
                "HTTP 403: Resource not accessible",
                false,
                false,
                Refusal::Other,
            ),
            (
                "GraphQL: Base branch was modified. Review and try the merge again.",
                false,
                false,
                Refusal::BaseMoved,
            ),
        ];
        for (message, conflicting, review, expected) in cases {
            assert_eq!(refusal(message, conflicting, review), expected, "{message}");
        }
    }

    #[test]
    fn a_wait_target_names_merge_only_where_the_wait_may_merge() {
        let hint = |merges| {
            WaitTarget::Pr {
                number: 157,
                url: URL_157,
                merges,
            }
            .command()
        };
        assert!(
            hint(Some(true)).starts_with(&format!("`headwork wait --checks {URL_157} --merge`"))
        );
        assert!(!hint(Some(false)).contains("--merge`"));
    }

    #[test]
    fn a_review_is_waited_on_while_requested_running_or_rechecking() {
        let cases = [
            (None, cannot("no review 3")),
            (Some(ReviewState::Requested), Outcome::Pending),
            (Some(ReviewState::Running), Outcome::Pending),
            (Some(ReviewState::Rechecking), Outcome::Pending),
            (Some(ReviewState::Delivered), holds("review 3 is delivered")),
            (Some(ReviewState::Asking), holds("review 3 is asking")),
            (Some(ReviewState::Done), holds("review 3 is done")),
            (Some(ReviewState::Cancelled), holds("review 3 is cancelled")),
            (Some(ReviewState::Failed), holds("review 3 is failed")),
        ];
        for (state, expected) in cases {
            assert_eq!(review_settled(3, state), expected, "{state:?}");
        }
    }

    #[test]
    fn a_job_is_over_when_finished_or_its_process_is_gone() {
        let job = |state, alive| Some(JobFacts { state, alive });
        let ended = holds("job 4 is over: its process ended");
        let cases = [
            (None, cannot("no job 4")),
            (job(JobState::Running, true), Outcome::Pending),
            (job(JobState::Running, false), ended.clone()),
            (job(JobState::Stopping, true), Outcome::Pending),
            (job(JobState::Stopping, false), ended),
            (job(JobState::Parked, false), Outcome::Pending),
            (job(JobState::Done, true), holds("job 4 is done")),
            (job(JobState::Failed, false), holds("job 4 is failed")),
        ];
        for (facts, expected) in cases {
            assert_eq!(job_over(4, facts), expected, "{facts:?}");
        }
    }

    #[test]
    fn a_task_is_waited_on_until_every_pull_request_merged() {
        use PullState::{Closed, Merged, Open};
        let task = |state, prs: &[PullState]| {
            Some(TaskFacts {
                state,
                prs: prs.to_vec(),
            })
        };
        let all_merged = holds("task t: every pull request merged");
        let ended = |state: &str| {
            cannot(&format!(
                "task t ended ({state}) without every pull request merged"
            ))
        };
        let cases = [
            (None, cannot("no task t")),
            (task(TaskState::InReview, &[]), Outcome::Pending),
            (task(TaskState::Working, &[Open]), Outcome::Pending),
            (task(TaskState::InReview, &[Merged, Open]), Outcome::Pending),
            (
                task(TaskState::Merged, &[Merged, Merged]),
                all_merged.clone(),
            ),
            (task(TaskState::Closed, &[Merged]), all_merged),
            (
                task(TaskState::InReview, &[Merged, Closed]),
                cannot("task t has a pull request closed unmerged"),
            ),
            (task(TaskState::Dropped, &[Open]), ended("dropped")),
            (task(TaskState::Failed, &[]), ended("failed")),
            (task(TaskState::Closed, &[]), ended("closed")),
            (task(TaskState::Interrupted, &[Open]), Outcome::Pending),
        ];
        for (facts, expected) in cases {
            assert_eq!(task_merged("t", facts.as_ref()), expected, "{facts:?}");
        }
    }

    #[test]
    fn the_delays_grow_by_half_up_to_the_cap() {
        let mut gh = Backoff::new(GH_CAP);
        let seconds: Vec<u64> = (0..9).map(|_| gh.next_delay().as_secs()).collect();
        assert_eq!(seconds, [10, 15, 22, 33, 50, 75, 113, 120, 120]);
        let mut store = Backoff::new(STORE_CAP);
        let seconds: Vec<u64> = (0..6).map(|_| store.next_delay().as_secs()).collect();
        assert_eq!(seconds, [10, 15, 22, 33, 50, 60]);
        let mut fixed = Backoff::fixed(Duration::from_millis(5));
        assert_eq!(fixed.next_delay(), Duration::from_millis(5));
        assert_eq!(fixed.next_delay(), Duration::from_millis(5));
    }

    #[test]
    fn a_wait_target_names_the_command_that_waits_on_it() {
        let cases = [
            (
                pr(157),
                "pull request 157",
                "`headwork wait --checks https://github.com/o/r/pull/157 --merge` (checks, then the merge) or \
                 `headwork wait --checks https://github.com/o/r/pull/157` (checks only, on `merge: ask`) or \
                 `headwork wait --pr https://github.com/o/r/pull/157 --merged` (a merge by someone else)",
            ),
            (
                WaitTarget::Review(12),
                "review 12",
                "`headwork wait --review 12`",
            ),
            (WaitTarget::Job(4), "job 4", "`headwork wait --job 4`"),
        ];
        for (target, thing, command) in cases {
            assert_eq!(target.thing(), thing);
            assert_eq!(target.command(), command);
        }
    }

    const URL_157: &str = "https://github.com/o/r/pull/157";
    const URL_158: &str = "https://github.com/o/r/pull/158";

    fn pr(number: i64) -> WaitTarget<'static> {
        WaitTarget::Pr {
            number,
            url: if number == 157 { URL_157 } else { URL_158 },
            merges: None,
        }
    }

    fn by_url(url: &str) -> WaitedOn {
        WaitedOn::Pr(PrRef::Url(url.to_owned()))
    }

    #[test]
    fn a_wait_matches_only_the_target_it_names() {
        let cases = [
            (by_url(URL_157), pr(157), true),
            (by_url(URL_158), pr(157), false),
            (WaitedOn::Pr(PrRef::Number(157)), pr(157), false),
            (WaitedOn::Pr(PrRef::Number(158)), pr(157), false),
            (WaitedOn::Review(3), WaitTarget::Review(3), true),
            (WaitedOn::Review(3), WaitTarget::Review(4), false),
            (WaitedOn::Job(3), WaitTarget::Job(3), true),
            (WaitedOn::Job(3), WaitTarget::Review(3), false),
            (WaitedOn::Job(3), pr(157), false),
            (WaitedOn::Task, pr(157), false),
            (WaitedOn::Task, WaitTarget::Job(3), false),
            (by_url(URL_157), WaitTarget::Job(157), false),
        ];
        for (wait, target, expected) in cases {
            assert_eq!(wait.matches(&target), expected, "{wait:?} {target:?}");
        }
    }

    #[test]
    fn the_first_target_without_a_matching_wait_is_the_one_to_deny() {
        let targets = [pr(157), pr(158), WaitTarget::Review(3), WaitTarget::Job(4)];
        let cases = [
            (vec![], Some(pr(157))),
            (vec![WaitedOn::Job(4)], Some(pr(157))),
            (vec![WaitedOn::Task], Some(pr(157))),
            (vec![by_url(URL_157)], Some(pr(158))),
            (
                vec![by_url(URL_157), WaitedOn::Pr(PrRef::Number(158))],
                Some(pr(158)),
            ),
            (
                vec![by_url(URL_157), by_url(URL_158), WaitedOn::Review(3)],
                Some(WaitTarget::Job(4)),
            ),
            (
                vec![
                    by_url(URL_157),
                    by_url(URL_158),
                    WaitedOn::Review(3),
                    WaitedOn::Job(4),
                ],
                None,
            ),
        ];
        for (waits, expected) in cases {
            assert_eq!(first_unwatched(&targets, &waits), expected, "{waits:?}");
        }
        assert_eq!(first_unwatched(&[], &[]), None);
    }

    #[test]
    fn a_pull_request_reads_as_a_number_or_a_url() {
        assert_eq!(PrRef::parse(" 157 "), Ok(PrRef::Number(157)));
        assert_eq!(PrRef::parse(URL_157), Ok(PrRef::Url(URL_157.to_owned())));
        for bad in ["", "0", "-3", "abc", "github.com/o/r/pull/1", "ftp://x/1"] {
            assert!(PrRef::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(PrRef::Number(7).text(), "7");
        assert_eq!(PrRef::Url(URL_157.to_owned()).text(), URL_157);
    }

    #[test]
    fn failures_give_up_after_a_window_and_a_success_starts_it_over() {
        let at = Duration::from_secs;
        let mut run = FailureRun::new(at(900));
        assert!(!run.is_failing());
        assert!(!run.failed(at(100)));
        assert!(run.is_failing());
        assert!(!run.failed(at(999)));
        assert_eq!(run.lasted(at(999)), at(899));
        assert!(run.failed(at(1000)));
        run.succeeded();
        assert!(!run.is_failing());
        assert_eq!(run.lasted(at(1050)), Duration::ZERO);
        assert!(!run.failed(at(1100)));
        assert!(!run.failed(at(1999)));
        assert!(run.failed(at(2000)));
    }

    #[test]
    fn timeouts_read_seconds_minutes_hours_and_days() {
        let cases = [
            ("90s", Some(90)),
            ("30m", Some(1800)),
            ("6h", Some(21_600)),
            ("1d", Some(86_400)),
            (" 2h ", Some(7200)),
            ("0s", None),
            ("", None),
            ("h", None),
            ("6", None),
            ("6x", None),
            ("-1h", None),
            ("1.5h", None),
        ];
        for (text, expected) in cases {
            assert_eq!(
                parse_timeout(text).ok().map(|span| span.as_secs()),
                expected,
                "{text:?}"
            );
        }
    }
}
