//! `headwork wait`: block until the event a session waits on happens, so that a background run of it wakes the session.
//!
//! The decisions are in [`headwork_core::wait`]; this module looks at the store and the git host, sleeps with backoff
//! and registers the run in the event log, where the `Stop` guard reads it.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use headwork_adapters::git::{GitHost, PrInfo};
use headwork_adapters::proc;
use headwork_adapters::runtime::{ENV_SESSION, ENV_TASK};
use headwork_core::pr_comments::{DeliveredVia, takes_comments};
use headwork_core::wait::{
    Backoff, FAILURE_WINDOW, FailureRun, GH_CAP, JobFacts, Outcome, PrRef, STORE_CAP, TaskFacts,
    WaitedOn, checks_settled, job_over, pr_merged, review_settled, task_merged,
};
use headwork_core::{Actor, PullState};
use headwork_store::{PrSeen, Store, TaskId};

/// Exit code: the event happened.
pub const EXIT_HOLDS: u8 = 0;
/// Exit code: the timeout ran out first.
pub const EXIT_TIMEOUT: u8 = 1;
/// Exit code: the command cannot tell whether the event happened or will.
pub const EXIT_CANNOT_TELL: u8 = 2;
/// Exit code: a comment of the user's on the pull request arrived; stdout lists it and the wait is run again after the
/// answer.
pub const EXIT_COMMENT: u8 = 3;

/// What is waited on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A pull request merged.
    PrMerged(PrRef),
    /// The checks of a pull request settled.
    Checks(PrRef),
    /// A review no longer worked.
    Review(i64),
    /// A job over.
    Job(i64),
    /// Every pull request of a task merged.
    TaskMerged(String),
}

impl Target {
    /// The target as the command line spells it, as recorded with the run.
    #[must_use]
    pub fn args_text(&self) -> String {
        match self {
            Self::PrMerged(pr) => format!("--pr {} --merged", pr.text()),
            Self::Checks(pr) => format!("--checks {}", pr.text()),
            Self::Review(id) => format!("--review {id}"),
            Self::Job(id) => format!("--job {id}"),
            Self::TaskMerged(name) => format!("--task {name} --merged"),
        }
    }

    /// The target in the structured form the `Stop` guard matches against.
    #[must_use]
    pub fn waited_on(&self) -> WaitedOn {
        match self {
            Self::PrMerged(pr) | Self::Checks(pr) => WaitedOn::Pr(pr.clone()),
            Self::Review(id) => WaitedOn::Review(*id),
            Self::Job(id) => WaitedOn::Job(*id),
            Self::TaskMerged(_) => WaitedOn::Task,
        }
    }

    const fn cap(&self) -> Duration {
        match self {
            Self::PrMerged(_) | Self::Checks(_) => GH_CAP,
            Self::Review(_) | Self::Job(_) | Self::TaskMerged(_) => STORE_CAP,
        }
    }
}

/// How a wait runs.
#[derive(Debug, Clone)]
pub struct Options {
    /// What to wait on.
    pub target: Target,
    /// How long to wait at most.
    pub timeout: Duration,
    /// A fixed delay between looks instead of the backoff; for tests.
    pub poll: Option<Duration>,
    /// How long looks may keep failing before the command gives up; [`FAILURE_WINDOW`] unless a test shortens it.
    pub failure_window: Duration,
}

impl Options {
    /// Options for a target and a timeout, with the usual backoff and failure window.
    #[must_use]
    pub const fn new(target: Target, timeout: Duration) -> Self {
        Self {
            target,
            timeout,
            poll: None,
            failure_window: FAILURE_WINDOW,
        }
    }
}

/// The task and session a run is registered under.
#[derive(Debug, Clone)]
pub struct Registration {
    /// The task the session works for.
    pub task: TaskId,
    /// The session, when it is in the store.
    pub session: Option<String>,
}

impl Registration {
    /// The registration of the calling session, read from its environment.
    ///
    /// None when the environment names no session or task; a session whose task cannot be found warns on `err` that
    /// the `Stop` guard will not see the wait, and so does an unknown session id (which is then left out).
    ///
    /// # Errors
    ///
    /// Fails when the warning cannot be written.
    pub fn from_env(store: &Store, err: &mut impl Write) -> std::io::Result<Option<Self>> {
        let task = std::env::var(ENV_TASK).ok();
        let session = std::env::var(ENV_SESSION)
            .ok()
            .filter(|id| !id.trim().is_empty());
        Self::resolve(store, task.as_deref(), session.as_deref(), err)
    }

    /// [`Self::from_env`] with the two variables given.
    ///
    /// # Errors
    ///
    /// Fails when the warning cannot be written.
    pub fn resolve(
        store: &Store,
        task: Option<&str>,
        session: Option<&str>,
        err: &mut impl Write,
    ) -> std::io::Result<Option<Self>> {
        let mut warn = |why: &str| {
            writeln!(
                err,
                "headwork wait: not registered ({why}): the Stop guard will not see this wait"
            )
        };
        let Some(task_text) = task else {
            if session.is_some() {
                warn(&format!("{ENV_TASK} is not set"))?;
            }
            return Ok(None);
        };
        let Some(id) = task_text.trim().parse::<i64>().ok().map(TaskId) else {
            warn(&format!("{ENV_TASK} `{task_text}` is not a task id"))?;
            return Ok(None);
        };
        if store.task(id).is_err() {
            warn(&format!("{ENV_TASK} {} is not a task in the store", id.0))?;
            return Ok(None);
        }
        let session = match session {
            Some(known) if store.session(known).ok().flatten().is_some() => Some(known.to_owned()),
            Some(unknown) => {
                warn(&format!(
                    "{ENV_SESSION} `{unknown}` is not a session in the store"
                ))?;
                None
            }
            None => None,
        };
        Ok(Some(Self { task: id, session }))
    }
}

fn pr_info(git: &dyn GitHost, dir: &Path, pr: &PrRef) -> Result<Option<PrInfo>> {
    Ok(match pr {
        PrRef::Number(number) => git.pr_by_number(dir, *number)?,
        PrRef::Url(url) => git.pr_by_url(url)?,
    })
}

fn pr_checks(
    git: &dyn GitHost,
    dir: &Path,
    pr: &PrRef,
) -> Result<Vec<headwork_adapters::git::CheckInfo>> {
    Ok(match pr {
        PrRef::Number(number) => git.pr_checks(dir, *number)?,
        PrRef::Url(url) => git.pr_checks_by_url(url)?,
    })
}

/// The counting comments of the calling task that the wait's target has and that were not delivered yet: those of the
/// pull request waited on (by URL, or by number among the task's recorded ones) or of the task waited on when it is the
/// caller's own. A wait with no registered task, or whose task takes no comments, has none: the comments of another
/// task are not the caller's to answer.
fn new_comments(
    store: &Store,
    target: &Target,
    task: Option<TaskId>,
) -> Result<Vec<headwork_store::PrCommentRow>> {
    let Some(task) = task else {
        return Ok(Vec::new());
    };
    let own = store.task(task)?;
    if !takes_comments(own.state, &own.kind) {
        return Ok(Vec::new());
    }
    match target {
        Target::PrMerged(PrRef::Url(url)) | Target::Checks(PrRef::Url(url)) => {
            Ok(store.new_pr_comments_on(url, Some(task))?)
        }
        Target::PrMerged(PrRef::Number(number)) | Target::Checks(PrRef::Number(number)) => {
            Ok(store
                .new_pr_comments(task)?
                .into_iter()
                .filter(|row| row.pr_number == *number)
                .collect())
        }
        Target::TaskMerged(name) if own.name.to_string() == *name => {
            Ok(store.new_pr_comments(task)?)
        }
        Target::TaskMerged(_) | Target::Review(_) | Target::Job(_) => Ok(Vec::new()),
    }
}

fn note_pr_state(store: &mut Store, task: Option<TaskId>, seen: &PrInfo) -> Result<()> {
    let Some(task) = task.filter(|_| seen.state != PullState::Open) else {
        return Ok(());
    };
    let recorded = store
        .recorded_prs(task)?
        .into_iter()
        .find(|pr| pr.url == seen.url);
    if let Some(pr) = recorded.filter(|pr| pr.state != seen.state.as_str()) {
        store.record_pr(
            task,
            &PrSeen {
                repo: &pr.repo,
                number: pr.number,
                url: &pr.url,
                state: seen.state.as_str(),
            },
            Actor::Worker,
        )?;
    }
    Ok(())
}

fn look(
    store: &mut Store,
    git: &dyn GitHost,
    dir: &Path,
    target: &Target,
    task: Option<TaskId>,
    err: &mut impl Write,
) -> Result<Outcome> {
    Ok(match target {
        Target::PrMerged(pr) => match pr_info(git, dir, pr)? {
            None => Outcome::CannotTell(format!("no pull request {}", pr.text())),
            Some(seen) => {
                if let Err(error) = note_pr_state(store, task, &seen) {
                    writeln!(
                        err,
                        "headwork wait: could not record the pull request's state: {error:#}"
                    )?;
                }
                pr_merged(seen.number, seen.state)
            }
        },
        Target::Checks(pr) => match pr_info(git, dir, pr)? {
            None => Outcome::CannotTell(format!("no pull request {}", pr.text())),
            Some(seen) => {
                if let Err(error) = note_pr_state(store, task, &seen) {
                    writeln!(
                        err,
                        "headwork wait: could not record the pull request's state: {error:#}"
                    )?;
                }
                checks_settled(seen.number, seen.state, &pr_checks(git, dir, pr)?)
            }
        },
        Target::Review(id) => review_settled(*id, store.review(*id)?.map(|review| review.state)),
        Target::Job(id) => job_over(
            *id,
            store.job(*id)?.map(|job| JobFacts {
                state: job.state,
                alive: super::jobs::liveness(&job).is_none_or(|now| now.is_alive()),
            }),
        ),
        Target::TaskMerged(name) => match store.find_task(name)? {
            None => task_merged(name, None),
            Some(found) => {
                let recorded = store.recorded_prs(found.id)?;
                let states: Option<Vec<PullState>> = recorded
                    .iter()
                    .map(|pr| pr.state.parse::<PullState>().ok())
                    .collect();
                match states {
                    Some(prs) => task_merged(
                        name,
                        Some(&TaskFacts {
                            state: found.state,
                            prs,
                        }),
                    ),
                    None => Outcome::CannotTell(format!(
                        "task {name} has a pull request in a state that does not read"
                    )),
                }
            }
        },
    })
}

/// The time a wait measures and spends: wall time in production, a counter in tests.
trait Clock {
    /// Time since the wait started.
    fn elapsed(&self) -> Duration;

    /// Lets `delay` pass.
    fn sleep(&mut self, delay: Duration);
}

#[derive(Debug)]
struct WallClock {
    started: Instant,
}

impl Clock for WallClock {
    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn sleep(&mut self, delay: Duration) {
        std::thread::sleep(delay);
    }
}

fn poll(
    store: &mut Store,
    git: &dyn GitHost,
    dir: &Path,
    options: &Options,
    task: Option<TaskId>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8> {
    let mut clock = WallClock {
        started: Instant::now(),
    };
    poll_with(&mut clock, store, git, dir, options, task, out, err)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the clock joins the arguments of poll"
)]
fn poll_with(
    clock: &mut impl Clock,
    store: &mut Store,
    git: &dyn GitHost,
    dir: &Path,
    options: &Options,
    task: Option<TaskId>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8> {
    let mut backoff = options
        .poll
        .map_or_else(|| Backoff::new(options.target.cap()), Backoff::fixed);
    let mut failures = FailureRun::new(options.failure_window);
    let mut last_error = String::new();
    loop {
        let fresh = new_comments(store, &options.target, task)?;
        if !fresh.is_empty() {
            writeln!(
                out,
                "headwork wait: the user commented on your pull request; answer each with the `pr_reply` tool (fix and push \
                 first when it asks for a change), then run this wait again:\n{}",
                super::pr_comments::describe(&fresh)
            )?;
            store.mark_pr_comments_delivered(&fresh, DeliveredVia::Wait, None, Actor::Worker)?;
            return Ok(EXIT_COMMENT);
        }
        match look(store, git, dir, &options.target, task, err) {
            Ok(Outcome::Holds(line)) => {
                writeln!(out, "{line}")?;
                return Ok(EXIT_HOLDS);
            }
            Ok(Outcome::CannotTell(reason)) => {
                writeln!(err, "headwork wait: {reason}")?;
                return Ok(EXIT_CANNOT_TELL);
            }
            Ok(Outcome::Pending) => failures.succeeded(),
            Err(error) => {
                last_error = format!("{error:#}");
                if failures.failed(clock.elapsed()) {
                    return gave_up(err, options, &failures, clock.elapsed(), &last_error);
                }
            }
        }
        let remaining = options.timeout.saturating_sub(clock.elapsed());
        if remaining.is_zero() {
            if failures.is_failing() {
                return gave_up(err, options, &failures, clock.elapsed(), &last_error);
            }
            writeln!(
                err,
                "headwork wait: timed out after {}s waiting on {}",
                options.timeout.as_secs(),
                options.target.args_text()
            )?;
            return Ok(EXIT_TIMEOUT);
        }
        clock.sleep(backoff.next_delay().min(remaining));
    }
}

fn gave_up(
    err: &mut impl Write,
    options: &Options,
    failures: &FailureRun,
    at: Duration,
    last_error: &str,
) -> Result<u8> {
    writeln!(
        err,
        "headwork wait: cannot tell about {}: every look failed for {}s, the last with: {last_error}",
        options.target.args_text(),
        failures.lasted(at).as_secs()
    )?;
    Ok(EXIT_CANNOT_TELL)
}

/// Waits on the target until it holds, the timeout runs out or it cannot be told, and returns the exit code.
///
/// With a registration, a `wait-started` event is logged first and a `wait-ended` one on every way out, so the `Stop`
/// guard can tell that this session has something that will wake it. A registration that cannot be written warns and
/// the wait runs unregistered; one that cannot be closed warns and the exit code stands. Looks that fail are retried
/// until they have failed for the whole [`Options::failure_window`] or the timeout.
///
/// A pull request seen merged or closed is written to the task's recorded pull request, so the guard stops asking for a
/// wait on it.
///
/// # Errors
///
/// Fails when the output cannot be written.
pub fn run(
    store: &mut Store,
    git: &dyn GitHost,
    dir: &Path,
    options: &Options,
    registration: Option<&Registration>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8> {
    let pid = std::process::id();
    let registered = match registration {
        Some(found) => {
            let started = store.wait_started(
                found.task,
                found.session.as_deref(),
                pid,
                proc::identify(pid).as_ref(),
                &options.target.waited_on(),
                &options.target.args_text(),
            );
            match started {
                Ok(()) => Some(found),
                Err(error) => {
                    writeln!(
                        err,
                        "headwork wait: not registered ({error}): the Stop guard will not see this wait"
                    )?;
                    None
                }
            }
        }
        None => None,
    };
    let code = match poll(
        store,
        git,
        dir,
        options,
        registration.map(|found| found.task),
        out,
        err,
    ) {
        Ok(code) => code,
        Err(error) => {
            writeln!(err, "headwork wait: {error:#}")?;
            EXIT_CANNOT_TELL
        }
    };
    if let Some(found) = registered
        && let Err(error) = store.wait_ended(found.task, found.session.as_deref(), pid, code)
    {
        writeln!(
            err,
            "headwork wait: the end of the wait was not recorded: {error}"
        )?;
    }
    Ok(code)
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use headwork_adapters::git::{
        CheckBucket, CheckInfo, FakeGit, GitHostError, PrActivity, PrBatchRead, PrComment, PrInfo,
        PrState,
    };

    use super::*;

    fn options(target: Target) -> Options {
        Options {
            poll: Some(Duration::from_millis(5)),
            failure_window: Duration::from_millis(60),
            ..Options::new(target, Duration::from_millis(300))
        }
    }

    fn number(number: i64) -> PrRef {
        PrRef::Number(number)
    }

    fn pr(number: i64, state: PrState) -> PrInfo {
        PrInfo {
            repo: "o/r".to_owned(),
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            state,
            created_at: None,
            facts: headwork_core::PrFacts::default(),
        }
    }

    fn waited(git: &dyn GitHost, target: Target) -> (u8, String, String) {
        let mut store = Store::open_in_memory().unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &mut store,
            git,
            Path::new("."),
            &options(target),
            None,
            &mut out,
            &mut err,
        )
        .unwrap();
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn a_pull_request_wait_ends_on_merge_and_not_on_open_or_unknown() {
        let git = FakeGit::new();
        git.set("merged", pr(1, PrState::Merged));
        git.set("open", pr(2, PrState::Open));
        git.set("closed", pr(3, PrState::Closed));
        let (code, out, _) = waited(&git, Target::PrMerged(number(1)));
        assert_eq!((code, out.trim()), (EXIT_HOLDS, "pull request 1 merged"));
        let (code, _, err) = waited(&git, Target::PrMerged(number(2)));
        assert_eq!(code, EXIT_TIMEOUT, "{err}");
        let (code, _, err) = waited(&git, Target::PrMerged(number(3)));
        assert_eq!(code, EXIT_CANNOT_TELL, "{err}");
        assert!(err.contains("closed unmerged"), "{err}");
        let (code, _, err) = waited(&git, Target::PrMerged(number(9)));
        assert_eq!(code, EXIT_CANNOT_TELL, "{err}");
    }

    #[test]
    fn a_checks_wait_ends_when_every_check_completed() {
        let git = FakeGit::new();
        git.set("branch", pr(5, PrState::Open));
        let check = |name: &str, bucket| CheckInfo {
            name: name.to_owned(),
            bucket,
        };
        let (code, _, _) = waited(&git, Target::Checks(number(5)));
        assert_eq!(code, EXIT_TIMEOUT, "no check has reported");
        git.set_checks(
            5,
            vec![
                check("a", CheckBucket::Pass),
                check("b", CheckBucket::Pending),
            ],
        );
        let (code, _, _) = waited(&git, Target::Checks(number(5)));
        assert_eq!(code, EXIT_TIMEOUT, "one still runs");
        git.set_checks(
            5,
            vec![check("a", CheckBucket::Pass), check("b", CheckBucket::Pass)],
        );
        let (code, out, _) = waited(&git, Target::Checks(number(5)));
        assert_eq!((code, out.trim()), (EXIT_HOLDS, "checks passed"));
        git.set_checks(
            5,
            vec![check("a", CheckBucket::Pass), check("b", CheckBucket::Fail)],
        );
        let (code, out, _) = waited(&git, Target::Checks(number(5)));
        assert_eq!((code, out.trim()), (EXIT_HOLDS, "checks failed: b"));
    }

    #[derive(Debug)]
    struct Down;

    impl GitHost for Down {
        fn pr_for_branch(&self, _: &Path, _: &str) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_by_url(&self, _: &str) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_by_number(&self, _: &Path, _: i64) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_checks(&self, _: &Path, _: i64) -> Result<Vec<CheckInfo>, GitHostError> {
            Err(down())
        }

        fn pr_checks_by_url(&self, _: &str) -> Result<Vec<CheckInfo>, GitHostError> {
            Err(down())
        }

        fn pr_text_by_url(&self, _: &str) -> Result<String, GitHostError> {
            Err(down())
        }

        fn pr_comments(&self, _: &str) -> Result<Vec<PrComment>, GitHostError> {
            Err(down())
        }

        fn pr_activity(&self, _: &str, _: Option<&str>) -> Result<Vec<PrActivity>, GitHostError> {
            Err(down())
        }

        fn pr_comments_many(&self, _: &str, _: &[i64]) -> Result<Vec<PrBatchRead>, GitHostError> {
            Err(down())
        }

        fn post_pr_reply(&self, _: &str, _: Option<&str>, _: &str) -> Result<String, GitHostError> {
            Err(down())
        }

        fn current_user(&self) -> Result<String, GitHostError> {
            Err(down())
        }
    }

    fn down() -> GitHostError {
        GitHostError::Failed {
            command: "pr view".to_owned(),
            message: "HTTP 502".to_owned(),
        }
    }

    #[test]
    fn looks_that_fail_for_the_whole_window_cannot_tell_and_name_the_target_and_the_error() {
        let (code, _, err) = waited(&Down, Target::PrMerged(number(1)));
        assert_eq!(code, EXIT_CANNOT_TELL, "{err}");
        assert!(err.contains("HTTP 502"), "{err}");
        assert!(err.contains("--pr 1 --merged"), "{err}");
    }

    #[test]
    fn a_timeout_that_comes_first_while_looks_fail_cannot_tell() {
        let store = &mut Store::open_in_memory().unwrap();
        let options = Options {
            failure_window: Duration::from_secs(3600),
            ..options(Target::Checks(number(1)))
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            store,
            &Down,
            Path::new("."),
            &options,
            None,
            &mut out,
            &mut err,
        )
        .unwrap();
        let err = String::from_utf8(err).unwrap();
        assert_eq!(code, EXIT_CANNOT_TELL, "{err}");
        assert!(err.contains("HTTP 502"), "{err}");
    }

    #[derive(Debug, Default)]
    struct Flapping {
        calls: std::cell::Cell<u32>,
    }

    impl GitHost for Flapping {
        fn pr_for_branch(&self, _: &Path, _: &str) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_by_url(&self, _: &str) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_by_number(&self, _: &Path, number: i64) -> Result<Option<PrInfo>, GitHostError> {
            self.calls.set(self.calls.get() + 1);
            if self.calls.get().is_multiple_of(2) || self.calls.get() > 5 {
                Ok(Some(pr(number, PrState::Open)))
            } else {
                Err(down())
            }
        }

        fn pr_checks(&self, _: &Path, _: i64) -> Result<Vec<CheckInfo>, GitHostError> {
            Err(down())
        }

        fn pr_checks_by_url(&self, _: &str) -> Result<Vec<CheckInfo>, GitHostError> {
            Err(down())
        }

        fn pr_text_by_url(&self, _: &str) -> Result<String, GitHostError> {
            Err(down())
        }

        fn pr_comments(&self, _: &str) -> Result<Vec<PrComment>, GitHostError> {
            Err(down())
        }

        fn pr_activity(&self, _: &str, _: Option<&str>) -> Result<Vec<PrActivity>, GitHostError> {
            Err(down())
        }

        fn pr_comments_many(&self, _: &str, _: &[i64]) -> Result<Vec<PrBatchRead>, GitHostError> {
            Err(down())
        }

        fn post_pr_reply(&self, _: &str, _: Option<&str>, _: &str) -> Result<String, GitHostError> {
            Err(down())
        }

        fn current_user(&self) -> Result<String, GitHostError> {
            Err(down())
        }
    }

    #[derive(Debug, Default)]
    struct FakeClock {
        now: Duration,
    }

    impl Clock for FakeClock {
        fn elapsed(&self) -> Duration {
            self.now
        }

        fn sleep(&mut self, delay: Duration) {
            self.now += delay;
        }
    }

    #[test]
    fn a_success_between_failures_starts_the_failure_window_over() {
        let git = Flapping::default();
        let options = Options {
            poll: Some(Duration::from_millis(10)),
            failure_window: Duration::from_millis(20),
            ..options(Target::PrMerged(number(1)))
        };
        let mut store = Store::open_in_memory().unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut clock = FakeClock::default();
        let code = poll_with(
            &mut clock,
            &mut store,
            &git,
            Path::new("."),
            &options,
            None,
            &mut out,
            &mut err,
        )
        .unwrap();
        let err = String::from_utf8(err).unwrap();
        assert_eq!(code, EXIT_TIMEOUT, "{err}");
        assert!(git.calls.get() > 5, "{}", git.calls.get());
    }

    #[test]
    fn a_pull_request_is_found_by_url_and_its_checks_too() {
        let git = FakeGit::new();
        git.set("branch", pr(5, PrState::Merged));
        let url = PrRef::Url("https://github.com/o/r/pull/5".to_owned());
        let (code, out, _) = waited(&git, Target::PrMerged(url.clone()));
        assert_eq!((code, out.trim()), (EXIT_HOLDS, "pull request 5 merged"));
        git.set_checks(
            5,
            vec![CheckInfo {
                name: "a".to_owned(),
                bucket: CheckBucket::Pass,
            }],
        );
        let (code, out, _) = waited(&git, Target::Checks(url));
        assert_eq!((code, out.trim()), (EXIT_HOLDS, "checks passed"));
        let missing = PrRef::Url("https://github.com/o/r/pull/6".to_owned());
        let (code, _, err) = waited(&git, Target::PrMerged(missing));
        assert_eq!(code, EXIT_CANNOT_TELL, "{err}");
    }

    #[test]
    fn a_registration_names_a_task_and_warns_when_it_cannot() {
        let store = Store::open_in_memory().unwrap();
        let cases: [(Option<&str>, Option<&str>, bool, &str); 5] = [
            (None, None, false, ""),
            (None, Some("sess"), false, "HEADWORK_TASK is not set"),
            (Some("x"), Some("sess"), false, "is not a task id"),
            (
                Some("77"),
                Some("sess"),
                false,
                "is not a task in the store",
            ),
            (Some("77"), None, false, "is not a task in the store"),
        ];
        for (task, session, registered, warning) in cases {
            let mut err = Vec::new();
            let found = Registration::resolve(&store, task, session, &mut err).unwrap();
            let err = String::from_utf8(err).unwrap();
            assert_eq!(found.is_some(), registered, "{task:?} {session:?}");
            assert_eq!(err.is_empty(), warning.is_empty(), "{err}");
            assert!(err.contains(warning), "{err}");
            if !warning.is_empty() {
                assert!(
                    err.starts_with("headwork wait: not registered (")
                        && err
                            .trim_end()
                            .ends_with("the Stop guard will not see this wait"),
                    "{err}"
                );
            }
        }
    }
}
