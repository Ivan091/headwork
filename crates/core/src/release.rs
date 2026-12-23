//! The decision `headwork release` takes before it dispatches the release workflow, and what it reads out of a finished
//! run (`docs/autoupdate.md`, "Releasing: `headwork release`").
//!
//! Pure: the runner in the binary gathers [`Facts`] from GitHub, calls [`decide`] and carries out the [`Step`]. A `gate.yml`
//! run of the commit counts unless a pull request started it. That gate tests on Linux only: the full Windows and macOS
//! tests are the release run's own business, which looks for a green `full.yml` run of the commit and else runs them
//! before it builds.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::update::parse_utc;

/// The command, which is also the built-in user-only pattern a worker's `Allow` ask names.
pub const COMMAND: &str = "headwork release";
/// The workflow that releases headwork.
pub const WORKFLOW: &str = "release.yml";
/// The name the release workflow carries, which `gh workflow run` takes too.
pub const WORKFLOW_NAME: &str = "release";
/// The workflow whose run on the commit must be green.
pub const GATE_WORKFLOW: &str = "gate.yml";
/// The branch a release is built from.
pub const BRANCH: &str = "master";
/// How long the command waits for the gate, all commits together.
pub const WAIT_LIMIT_MS: u64 = 60 * 60_000;
/// How long a commit may be without any gate run before the command stops waiting for one to appear.
pub const NO_RUN_GRACE_MS: u64 = 10 * 60_000;

/// The closing jobs of `gate.yml` and `full.yml`, as `scripts/run-class.jq` lists them: one fails because another job
/// did and so says nothing about runners of its own.
const SUMMARY_JOBS: [&str; 2] = ["gate", "full"];
/// How long a job must have waited before its end without a runner counts as "no runner was available", as in
/// `scripts/rerun-unacquired.sh`.
const NO_RUNNER_MIN_MS: u64 = 840_000;

/// One workflow run, with the field names of `gh run list --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    /// Its id.
    #[serde(rename = "databaseId")]
    pub id: i64,
    /// What started it: `push`, `schedule`, `pull_request`, `workflow_dispatch`.
    pub event: String,
    /// `queued`, `in_progress`, `completed` and GitHub's other words for "not over".
    pub status: String,
    /// How it ended; empty or absent while it runs.
    #[serde(default)]
    pub conclusion: Option<String>,
    /// Its page.
    pub url: String,
    /// The commit it runs on.
    pub head_sha: String,
}

impl Run {
    /// Whether the run has ended.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.status == "completed"
    }

    /// Whether the run ended in success.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.is_over() && self.conclusion.as_deref() == Some("success")
    }
}

/// One job of a run, with the field names of GitHub's jobs API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    /// Its name.
    pub name: String,
    /// How it ended.
    #[serde(default)]
    pub conclusion: Option<String>,
    /// The runner that took it; empty or absent when none did.
    #[serde(default)]
    pub runner_name: Option<String>,
    /// Its steps.
    #[serde(default)]
    pub steps: Vec<JobStep>,
    /// When it was created, in UTC.
    #[serde(default)]
    pub created_at: Option<String>,
    /// When it ended, in UTC.
    #[serde(default)]
    pub completed_at: Option<String>,
}

/// One step of a [`Job`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStep {
    /// How it ended.
    #[serde(default)]
    pub conclusion: Option<String>,
}

impl Job {
    /// Whether it is a closing job; a release names the jobs of the workflow it calls `full-tests / <job>`.
    fn is_summary(&self) -> bool {
        self.name
            .rsplit(" / ")
            .next()
            .is_some_and(|name| SUMMARY_JOBS.contains(&name))
    }

    fn failed(&self) -> bool {
        matches!(
            self.conclusion.as_deref(),
            Some("failure" | "cancelled" | "timed_out" | "startup_failure")
        )
    }

    fn had_runner(&self) -> bool {
        self.runner_name
            .as_deref()
            .is_some_and(|name| !name.is_empty())
    }

    /// Whether the job ended because no runner took it, by the test of `scripts/unacquired-jobs.jq`.
    fn got_no_runner(&self) -> bool {
        let unrun = !self.had_runner()
            && self.steps.iter().all(|step| {
                matches!(
                    step.conclusion.as_deref(),
                    None | Some("skipped" | "cancelled")
                )
            });
        let waited = self
            .created_at
            .as_deref()
            .and_then(parse_utc)
            .zip(self.completed_at.as_deref().and_then(parse_utc))
            .map_or(0, |(created, completed)| completed.saturating_sub(created));
        unrun && waited >= NO_RUNNER_MIN_MS
    }
}

/// Whether every failed or cancelled job of a run got no runner, as `scripts/run-class.jq` sorts it.
///
/// A summary job is left out when it had a runner: it fails because another job did.
#[must_use]
pub fn lacked_runners(jobs: &[Job]) -> bool {
    let mut failed = jobs
        .iter()
        .filter(|job| job.failed() && !(job.is_summary() && job.had_runner()))
        .peekable();
    failed.peek().is_some() && failed.all(Job::got_no_runner)
}

/// The job that failed a run: the first that failed by itself, else the first that was cancelled or timed out. A summary
/// job is named only when no other job failed.
#[must_use]
pub fn failed_job(jobs: &[Job]) -> Option<&str> {
    let own = || jobs.iter().filter(|job| job.failed() && !job.is_summary());
    own()
        .find(|job| job.conclusion.as_deref() == Some("failure"))
        .or_else(|| own().next())
        .or_else(|| jobs.iter().find(|job| job.failed()))
        .map(|job| job.name.as_str())
}

/// The newest release: its tag and the commit it was built from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Released {
    /// Its tag.
    pub tag: String,
    /// The commit the tag names.
    pub commit: String,
}

/// What GitHub said in one round of reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// The newest commit of `master` when the round began.
    pub head: String,
    /// The newest commit of `master` after the other reads, just before a dispatch would go out.
    pub head_now: String,
    /// The newest release, when there is one.
    pub newest: Option<Released>,
    /// The `gate.yml` runs of `head`, newest first.
    pub gates: Vec<Run>,
    /// The newest `release.yml` runs, newest first.
    pub releases: Vec<Run>,
    /// The jobs of the run [`red_gate`] names; empty when there is none or they could not be read.
    pub red_jobs: Vec<Job>,
    /// How long the command has waited so far.
    pub waited_ms: u64,
    /// How long `head` has been the newest commit the command saw.
    pub head_waited_ms: u64,
}

/// What to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Every check passed: dispatch the release.
    Dispatch,
    /// The gate of the commit has not ended; ask again in a while.
    Wait {
        /// The run that is queued or running; `None` while no run has appeared.
        run: Option<String>,
    },
    /// `master` moved during the reads: start the checks again on the new commit.
    Restart,
    /// No release.
    Refuse(Refusal),
}

/// Why no release was dispatched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Another `headwork release` runs on this machine.
    Busy,
    /// A release run is queued or running on GitHub.
    ReleaseRunning {
        /// Its page.
        url: String,
    },
    /// The newest release was built from the newest commit.
    NothingNew {
        /// The release.
        tag: String,
        /// The commit.
        commit: String,
    },
    /// The gate failed on the commit.
    GateRed {
        /// The commit.
        commit: String,
        /// The run's id.
        run: i64,
        /// The run's page.
        url: String,
        /// Whether it failed only for want of a runner.
        no_runner: bool,
    },
    /// The commit has no gate run that counts, and none appeared.
    NoGate {
        /// The commit.
        commit: String,
    },
    /// The gate did not end in time.
    TimedOut {
        /// The commit.
        commit: String,
        /// The run still going, when there is one.
        url: Option<String>,
    },
    /// GitHub could not be read.
    Unreadable {
        /// What the last read said.
        error: String,
    },
    /// GitHub did not take the dispatch.
    NotDispatched {
        /// What it said.
        error: String,
    },
}

impl Refusal {
    /// The short word in the `release-refused` event.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::ReleaseRunning { .. } => "release-running",
            Self::NothingNew { .. } => "nothing-new",
            Self::GateRed {
                no_runner: true, ..
            } => "no-runner",
            Self::GateRed { .. } => "gate-red",
            Self::NoGate { .. } => "no-gate",
            Self::TimedOut { .. } => "timed-out",
            Self::Unreadable { .. } => "unreadable",
            Self::NotDispatched { .. } => "not-dispatched",
        }
    }

    /// The run the refusal is about.
    #[must_use]
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::ReleaseRunning { url } | Self::GateRed { url, .. } => Some(url),
            Self::TimedOut { url, .. } => url.as_deref(),
            Self::Busy
            | Self::NothingNew { .. }
            | Self::NoGate { .. }
            | Self::Unreadable { .. }
            | Self::NotDispatched { .. } => None,
        }
    }

    /// Whether something is wrong that someone has to look at: not when a release is already on its way or out.
    #[must_use]
    pub const fn is_problem(&self) -> bool {
        !matches!(
            self,
            Self::Busy | Self::ReleaseRunning { .. } | Self::NothingNew { .. }
        )
    }
}

/// The first ten characters of a commit id.
#[must_use]
pub fn short(commit: &str) -> &str {
    commit.get(..10).unwrap_or(commit)
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("another `headwork release` is running on this machine"),
            Self::ReleaseRunning { url } => write!(f, "a release is already running: {url}"),
            Self::NothingNew { tag, commit } => write!(
                f,
                "nothing new to release: {tag} was built from {BRANCH}'s newest commit {}",
                short(commit)
            ),
            Self::GateRed {
                commit,
                run,
                url,
                no_runner: true,
            } => write!(
                f,
                "the gate of {} did not finish because no runner was available: {url}; run it again with `gh run rerun \
                 {run} --failed`",
                short(commit)
            ),
            Self::GateRed { commit, url, .. } => {
                write!(f, "the gate is red on {}: {url}", short(commit))
            }
            Self::NoGate { commit } => write!(
                f,
                "{} has no `{GATE_WORKFLOW}` run of a push",
                short(commit)
            ),
            Self::TimedOut { commit, url } => {
                write!(
                    f,
                    "the gate of {} did not end within {} minutes",
                    short(commit),
                    WAIT_LIMIT_MS / 60_000
                )?;
                url.as_ref().map_or(Ok(()), |url| write!(f, ": {url}"))
            }
            Self::Unreadable { error } => write!(f, "GitHub could not be read: {error}"),
            Self::NotDispatched { error } => {
                write!(f, "GitHub did not take the dispatch: {error}")
            }
        }
    }
}

enum Gate<'a> {
    Green,
    Pending(&'a Run),
    Red(&'a Run),
    Missing,
}

fn gate(runs: &[Run]) -> Gate<'_> {
    let counted = || runs.iter().filter(|run| run.event != "pull_request");
    if counted().any(Run::succeeded) {
        return Gate::Green;
    }
    if let Some(run) = counted().find(|run| !run.is_over()) {
        return Gate::Pending(run);
    }
    counted().next().map_or(Gate::Missing, Gate::Red)
}

/// The gate run that makes the commit red, whose jobs [`decide`] wants to see; `None` when it is green or not decided.
#[must_use]
pub fn red_gate(runs: &[Run]) -> Option<&Run> {
    match gate(runs) {
        Gate::Red(run) => Some(run),
        Gate::Green | Gate::Pending(_) | Gate::Missing => None,
    }
}

/// Decides whether the release may go out now.
#[must_use]
pub fn decide(facts: &Facts) -> Step {
    if let Some(run) = facts.releases.iter().find(|run| !run.is_over()) {
        return Step::Refuse(Refusal::ReleaseRunning {
            url: run.url.clone(),
        });
    }
    let commit = facts.head.clone();
    let in_time = facts.waited_ms < WAIT_LIMIT_MS;
    let timed_out = |url| {
        Step::Refuse(Refusal::TimedOut {
            commit: facts.head_now.clone(),
            url,
        })
    };
    if facts.head_now != facts.head {
        return if in_time {
            Step::Restart
        } else {
            timed_out(None)
        };
    }
    if let Some(newest) = facts
        .newest
        .as_ref()
        .filter(|newest| newest.commit == facts.head)
    {
        return Step::Refuse(Refusal::NothingNew {
            tag: newest.tag.clone(),
            commit,
        });
    }
    match gate(&facts.gates) {
        Gate::Green => Step::Dispatch,
        Gate::Red(run) => Step::Refuse(Refusal::GateRed {
            commit,
            run: run.id,
            url: run.url.clone(),
            no_runner: lacked_runners(&facts.red_jobs),
        }),
        Gate::Pending(run) if in_time => Step::Wait {
            run: Some(run.url.clone()),
        },
        Gate::Pending(run) => timed_out(Some(run.url.clone())),
        Gate::Missing if facts.head_waited_ms >= NO_RUN_GRACE_MS => {
            Step::Refuse(Refusal::NoGate { commit })
        }
        Gate::Missing if in_time => Step::Wait { run: None },
        Gate::Missing => timed_out(None),
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaa";
    const OLD: &str = "bbbbbbbbbbbbbbbbbbbb";

    fn run(id: i64, event: &str, state: &str) -> Run {
        let over = !matches!(state, "queued" | "in_progress");
        Run {
            id,
            event: event.to_owned(),
            status: if over { "completed" } else { state }.to_owned(),
            conclusion: over.then(|| state.to_owned()),
            url: format!("https://example.test/runs/{id}"),
            head_sha: HEAD.to_owned(),
        }
    }

    fn facts(gates: Vec<Run>) -> Facts {
        Facts {
            head: HEAD.to_owned(),
            head_now: HEAD.to_owned(),
            newest: Some(Released {
                tag: "v2026.12.20.1".to_owned(),
                commit: OLD.to_owned(),
            }),
            gates,
            releases: vec![run(1, "workflow_dispatch", "failure")],
            red_jobs: Vec::new(),
            waited_ms: 0,
            head_waited_ms: 0,
        }
    }

    fn job(name: &str, conclusion: &str, runner: &str, waited_min: u64) -> Job {
        Job {
            name: name.to_owned(),
            conclusion: Some(conclusion.to_owned()),
            runner_name: Some(runner.to_owned()),
            steps: Vec::new(),
            created_at: Some("2026-12-22T14:00:00Z".to_owned()),
            completed_at: Some(format!("2026-12-22T14:{waited_min:02}:00Z")),
        }
    }

    fn outcome(facts: &Facts) -> String {
        match decide(facts) {
            Step::Dispatch => "dispatch".to_owned(),
            Step::Wait { run } => format!("wait {}", run.is_some()),
            Step::Restart => "restart".to_owned(),
            Step::Refuse(refusal) => refusal.reason().to_owned(),
        }
    }

    fn green() -> Vec<Run> {
        vec![run(5, "push", "success")]
    }

    fn check(table: Vec<(&str, Facts, &str)>) {
        for (name, facts, want) in table {
            assert_eq!(outcome(&facts), want, "{name}");
        }
    }

    #[test]
    fn the_decision_by_the_gate() {
        let unacquired = vec![
            job("base-is-master", "success", "r1", 1),
            job("macos", "cancelled", "", 15),
            job("gate", "failure", "r2", 1),
        ];
        check(vec![
            ("green", facts(green()), "dispatch"),
            (
                "green on the schedule after a red push",
                facts(vec![
                    run(6, "schedule", "success"),
                    run(5, "push", "failure"),
                ]),
                "dispatch",
            ),
            (
                "only the pull request's run is green",
                facts(vec![run(5, "pull_request", "success")]),
                "wait false",
            ),
            ("queued", facts(vec![run(5, "push", "queued")]), "wait true"),
            (
                "a rerun of a red gate is waited for",
                facts(vec![
                    run(6, "schedule", "in_progress"),
                    run(5, "push", "failure"),
                ]),
                "wait true",
            ),
            (
                "timed out",
                Facts {
                    waited_ms: WAIT_LIMIT_MS,
                    ..facts(vec![run(5, "push", "in_progress")])
                },
                "timed-out",
            ),
            (
                "green at the last moment still goes",
                Facts {
                    waited_ms: WAIT_LIMIT_MS,
                    ..facts(green())
                },
                "dispatch",
            ),
            (
                "no gate run appeared",
                Facts {
                    waited_ms: NO_RUN_GRACE_MS,
                    head_waited_ms: NO_RUN_GRACE_MS,
                    ..facts(Vec::new())
                },
                "no-gate",
            ),
            ("red", facts(vec![run(5, "push", "failure")]), "gate-red"),
            (
                "red for want of a runner",
                Facts {
                    red_jobs: unacquired,
                    ..facts(vec![run(5, "push", "failure")])
                },
                "no-runner",
            ),
        ]);
    }

    #[test]
    fn the_decision_by_the_releases_and_a_moving_master() {
        check(vec![
            (
                "a release is queued",
                Facts {
                    releases: vec![run(9, "workflow_dispatch", "queued")],
                    ..facts(green())
                },
                "release-running",
            ),
            (
                "nothing new",
                Facts {
                    newest: Some(Released {
                        tag: "v1".to_owned(),
                        commit: HEAD.to_owned(),
                    }),
                    ..facts(green())
                },
                "nothing-new",
            ),
            (
                "no release yet",
                Facts {
                    newest: None,
                    ..facts(green())
                },
                "dispatch",
            ),
            (
                "master moved",
                Facts {
                    head_now: OLD.to_owned(),
                    ..facts(green())
                },
                "restart",
            ),
            (
                "master moved at the deadline",
                Facts {
                    head_now: OLD.to_owned(),
                    waited_ms: WAIT_LIMIT_MS,
                    ..facts(green())
                },
                "timed-out",
            ),
        ]);
    }

    #[test]
    fn a_run_lacked_runners_only_when_every_failed_job_did() {
        let table = [
            ("no failed job", vec![job("a", "success", "r", 1)], false),
            (
                "one without a runner",
                vec![job("a", "cancelled", "", 15)],
                true,
            ),
            (
                "one more that failed on its runner",
                vec![job("a", "cancelled", "", 15), job("b", "failure", "r", 1)],
                false,
            ),
            (
                "cancelled before the wait counts",
                vec![job("a", "cancelled", "", 3)],
                false,
            ),
            (
                "a failed Linux job beside one without a runner",
                vec![
                    job("a", "cancelled", "", 15),
                    job("test-linux (1)", "failure", "r", 1),
                ],
                false,
            ),
            (
                "a release whose full tests got no Mac",
                vec![
                    job("full-tests / macos", "cancelled", "", 15),
                    job("full-tests / full", "failure", "r", 1),
                ],
                true,
            ),
            (
                "a release whose full tests failed",
                vec![
                    job("full-tests / macos", "failure", "r", 15),
                    job("full-tests / full", "failure", "r", 1),
                ],
                false,
            ),
            (
                "only the summary, without a runner",
                vec![job("gate", "cancelled", "", 15)],
                true,
            ),
            (
                "only the summary",
                vec![job("gate", "failure", "r", 1)],
                false,
            ),
        ];
        for (name, jobs, want) in table {
            assert_eq!(lacked_runners(&jobs), want, "{name}");
        }
    }

    #[test]
    fn the_refusals_name_what_to_look_at() {
        let red = Refusal::GateRed {
            commit: HEAD.to_owned(),
            run: 77,
            url: "https://example.test/runs/77".to_owned(),
            no_runner: true,
        };
        let text = red.to_string();
        assert!(
            text.contains("no runner was available")
                && text.contains("gh run rerun 77 --failed")
                && text.contains("runs/77"),
            "{text}"
        );
        assert_eq!(red.url(), Some("https://example.test/runs/77"), "its page");
        assert!(red.is_problem(), "someone has to look");
        assert!(!Refusal::Busy.is_problem(), "nothing is wrong");
    }

    #[test]
    fn the_failed_job_is_the_one_that_failed_not_one_it_cancelled() {
        let jobs = [
            job("build (macos)", "cancelled", "r", 1),
            job("full-gate", "failure", "r", 1),
        ];
        assert_eq!(failed_job(&jobs), Some("full-gate"), "the failure");
        assert_eq!(
            failed_job(jobs.get(..1).unwrap()),
            Some("build (macos)"),
            "else the cancelled one"
        );
        assert_eq!(failed_job(&[]), None, "none");
        let full = [
            job("full-tests / full", "failure", "r", 1),
            job("full-tests / macos", "cancelled", "", 15),
        ];
        assert_eq!(
            failed_job(&full),
            Some("full-tests / macos"),
            "not the summary it failed"
        );
        assert_eq!(
            failed_job(full.get(..1).unwrap()),
            Some("full-tests / full"),
            "the summary when it is alone"
        );
    }
}
