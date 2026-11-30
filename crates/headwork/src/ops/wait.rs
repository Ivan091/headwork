//! `headwork wait`: block until the event a session waits on happens, so that a background run of it wakes the session.
//!
//! The decisions are in [`headwork_core::wait`]; this module looks at the store and the git host, sleeps with backoff
//! and registers the run in the event log, where the `Stop` guard reads it.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use headwork_adapters::git::{GitHost, GitHostError};
use headwork_adapters::proc;
use headwork_adapters::runtime::{ENV_SESSION, ENV_TASK};
use headwork_core::PullState;
use headwork_core::wait::{
    Backoff, GH_CAP, GH_FAILURE_LIMIT, JobFacts, Outcome, STORE_CAP, TaskFacts, checks_settled,
    job_over, pr_merged, review_settled, task_merged,
};
use headwork_store::{Store, TaskId};

/// Exit code: the event happened.
pub const EXIT_HOLDS: u8 = 0;
/// Exit code: the timeout ran out first.
pub const EXIT_TIMEOUT: u8 = 1;
/// Exit code: the command cannot tell whether the event happened or will.
pub const EXIT_CANNOT_TELL: u8 = 2;

/// What is waited on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A pull request merged.
    PrMerged(i64),
    /// The checks of a pull request settled.
    Checks(i64),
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
            Self::PrMerged(number) => format!("--pr {number} --merged"),
            Self::Checks(number) => format!("--checks {number}"),
            Self::Review(id) => format!("--review {id}"),
            Self::Job(id) => format!("--job {id}"),
            Self::TaskMerged(name) => format!("--task {name} --merged"),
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
    /// The registration of the calling session, read from its environment: none without `HEADWORK_TASK`.
    #[must_use]
    pub fn from_env(store: &Store) -> Option<Self> {
        let task = std::env::var(ENV_TASK)
            .ok()
            .and_then(|id| id.trim().parse::<i64>().ok())?;
        let session = std::env::var(ENV_SESSION)
            .ok()
            .filter(|id| store.session(id).ok().flatten().is_some());
        Some(Self {
            task: TaskId(task),
            session,
        })
    }
}

enum Looked {
    Outcome(Outcome),
    HostFailed(GitHostError),
}

fn pr_state(
    git: &dyn GitHost,
    dir: &Path,
    number: i64,
) -> Result<std::result::Result<PullState, Outcome>, GitHostError> {
    Ok(git.pr_by_number(dir, number)?.map_or_else(
        || Err(Outcome::CannotTell(format!("no pull request {number}"))),
        |pr| Ok(pr.state),
    ))
}

fn look(store: &Store, git: &dyn GitHost, dir: &Path, target: &Target) -> Result<Looked> {
    let outcome = match target {
        Target::PrMerged(number) => match pr_state(git, dir, *number) {
            Err(error) => return Ok(Looked::HostFailed(error)),
            Ok(Err(missing)) => missing,
            Ok(Ok(state)) => pr_merged(*number, state),
        },
        Target::Checks(number) => {
            let seen = pr_state(git, dir, *number).and_then(|state| {
                let checks = git.pr_checks(dir, *number)?;
                Ok((state, checks))
            });
            match seen {
                Err(error) => return Ok(Looked::HostFailed(error)),
                Ok((Err(missing), _)) => missing,
                Ok((Ok(state), checks)) => checks_settled(*number, state, &checks),
            }
        }
        Target::Review(id) => review_settled(*id, store.review(*id)?.map(|review| review.state)),
        Target::Job(id) => job_over(
            *id,
            store.job(*id)?.map(|job| JobFacts {
                state: job.state,
                alive: super::jobs::liveness(&job).is_none_or(|now| now.is_alive()),
            }),
        ),
        Target::TaskMerged(name) => {
            let facts = match store.find_task(name)? {
                Some(task) => Some(TaskFacts {
                    state: task.state,
                    prs: store
                        .recorded_prs(task.id)?
                        .iter()
                        .map(|pr| pr.state.parse().unwrap_or(PullState::Open))
                        .collect(),
                }),
                None => None,
            };
            task_merged(name, facts.as_ref())
        }
    };
    Ok(Looked::Outcome(outcome))
}

fn poll(
    store: &Store,
    git: &dyn GitHost,
    dir: &Path,
    options: &Options,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8> {
    let started = Instant::now();
    let mut backoff = options
        .poll
        .map_or_else(|| Backoff::new(options.target.cap()), Backoff::fixed);
    let mut failures = 0_u32;
    loop {
        match look(store, git, dir, &options.target)? {
            Looked::Outcome(Outcome::Holds(line)) => {
                writeln!(out, "{line}")?;
                return Ok(EXIT_HOLDS);
            }
            Looked::Outcome(Outcome::CannotTell(reason)) => {
                writeln!(err, "headwork wait: {reason}")?;
                return Ok(EXIT_CANNOT_TELL);
            }
            Looked::Outcome(Outcome::Pending) => failures = 0,
            Looked::HostFailed(error) => {
                failures += 1;
                if failures >= GH_FAILURE_LIMIT {
                    writeln!(
                        err,
                        "headwork wait: the git host failed {failures} times in a row: {error}"
                    )?;
                    return Ok(EXIT_CANNOT_TELL);
                }
            }
        }
        let remaining = options.timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            writeln!(
                err,
                "headwork wait: timed out after {}s waiting on {}",
                options.timeout.as_secs(),
                options.target.args_text()
            )?;
            return Ok(EXIT_TIMEOUT);
        }
        std::thread::sleep(backoff.next_delay().min(remaining));
    }
}

/// Waits on the target until it holds, the timeout runs out or it cannot be told, and returns the exit code.
///
/// With a registration, a `wait-started` event is logged first and a `wait-ended` one on every way out, so the `Stop`
/// guard can tell that this session has something that will wake it.
///
/// # Errors
///
/// Fails when the output cannot be written.
pub fn run(
    store: &Store,
    git: &dyn GitHost,
    dir: &Path,
    options: &Options,
    registration: Option<&Registration>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<u8> {
    let pid = std::process::id();
    if let Some(registered) = registration {
        store
            .wait_started(
                registered.task,
                registered.session.as_deref(),
                pid,
                proc::identify(pid).as_ref(),
                &options.target.args_text(),
            )
            .context("recording the wait")?;
    }
    let code = match poll(store, git, dir, options, out, err) {
        Ok(code) => code,
        Err(error) => {
            writeln!(err, "headwork wait: {error:#}")?;
            EXIT_CANNOT_TELL
        }
    };
    if let Some(registered) = registration {
        store
            .wait_ended(registered.task, registered.session.as_deref(), pid, code)
            .context("recording the end of the wait")?;
    }
    Ok(code)
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use headwork_adapters::git::{CheckBucket, CheckInfo, FakeGit, PrInfo, PrState};

    use super::*;

    fn options(target: Target) -> Options {
        Options {
            target,
            timeout: Duration::from_millis(300),
            poll: Some(Duration::from_millis(5)),
        }
    }

    fn pr(number: i64, state: PrState) -> PrInfo {
        PrInfo {
            repo: "o/r".to_owned(),
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            state,
            created_at: None,
        }
    }

    fn waited(git: &dyn GitHost, target: Target) -> (u8, String, String) {
        let store = Store::open_in_memory().unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &store,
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
        let (code, out, _) = waited(&git, Target::PrMerged(1));
        assert_eq!((code, out.trim()), (EXIT_HOLDS, "pull request 1 merged"));
        let (code, _, err) = waited(&git, Target::PrMerged(2));
        assert_eq!(code, EXIT_TIMEOUT, "{err}");
        let (code, _, err) = waited(&git, Target::PrMerged(3));
        assert_eq!(code, EXIT_CANNOT_TELL, "{err}");
        assert!(err.contains("closed unmerged"), "{err}");
        let (code, _, err) = waited(&git, Target::PrMerged(9));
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
        let (code, _, _) = waited(&git, Target::Checks(5));
        assert_eq!(code, EXIT_TIMEOUT, "no check has reported");
        git.set_checks(
            5,
            vec![
                check("a", CheckBucket::Pass),
                check("b", CheckBucket::Pending),
            ],
        );
        let (code, _, _) = waited(&git, Target::Checks(5));
        assert_eq!(code, EXIT_TIMEOUT, "one still runs");
        git.set_checks(
            5,
            vec![check("a", CheckBucket::Pass), check("b", CheckBucket::Pass)],
        );
        let (code, out, _) = waited(&git, Target::Checks(5));
        assert_eq!((code, out.trim()), (EXIT_HOLDS, "checks passed"));
        git.set_checks(
            5,
            vec![check("a", CheckBucket::Pass), check("b", CheckBucket::Fail)],
        );
        let (code, out, _) = waited(&git, Target::Checks(5));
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
    }

    fn down() -> GitHostError {
        GitHostError::Failed {
            command: "pr view".to_owned(),
            message: "HTTP 502".to_owned(),
        }
    }

    #[test]
    fn three_failures_in_a_row_of_the_git_host_cannot_tell() {
        let (code, _, err) = waited(&Down, Target::PrMerged(1));
        assert_eq!(code, EXIT_CANNOT_TELL, "{err}");
        assert!(err.contains("HTTP 502"), "{err}");
    }
}
