//! The cause of a `stuck` finding and the next action, worked out from facts the tick already has.

use serde::{Deserialize, Serialize};

use crate::digest::age;
use crate::vocabulary::{ReviewState, TaskState};
use crate::wake::StalledPart;
use crate::watch::{Screen, idle_prompt};
use crate::{ChecksState, Mergeable};

/// Seconds after which a stall that needs an action is told to the user again.
pub const ESCALATED_RETELL_S: u64 = 3600;

/// A review as the quiet session sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewView {
    /// The review's id.
    pub id: i64,
    /// Where it is.
    pub state: ReviewState,
    /// Whether a reviewer part was ever started.
    pub has_part: bool,
    /// Whether the quiet session is the reviewer part, not the implementing lead.
    pub as_reviewer: bool,
}

/// What the tick knows about a quiet session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StuckFacts {
    /// An open ask of the task or of its review part: its id and how long it has waited.
    pub open_ask: Option<(i64, u64)>,
    /// The task has a running job of its own.
    pub own_job: bool,
    /// The session has a background task or a shell of its own that runs.
    pub background_wait: bool,
    /// The task has a part that will wake it (`crate::wake`).
    pub live_part: bool,
    /// The task has open parts, none of which will wake it: the one to name.
    pub stalled_part: Option<StalledPart>,
    /// The newest review the task leads, or the open review it is the reviewer part of.
    pub review: Option<ReviewView>,
    /// A recorded pull request of the task that was merged.
    pub merged_pr: Option<i64>,
    /// The name of the task whose pull request this task still waits to be merged.
    pub waits_on: Option<String>,
    /// A job of the task that ended while the session sat quiet: its id and whether it failed.
    pub ended_job: Option<(i64, bool)>,
    /// The name of the task this task depended on, when its pull request merged while the session sat quiet.
    pub merged_dependency: Option<String>,
    /// The number of a recorded pull request of the task that is open.
    pub open_pr: Option<i64>,
    /// How the checks of that open pull request stood when the tick last looked.
    pub open_pr_checks: Option<ChecksState>,
    /// Whether that open pull request merged cleanly when the tick last looked.
    pub open_pr_mergeable: Option<Mergeable>,
}

/// Why a session sits quiet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StuckCause {
    /// An open ask waits on the user.
    OpenAsk {
        /// The ask.
        ask: i64,
        /// Seconds it has waited.
        waiting_s: u64,
    },
    /// The task's own job runs.
    OwnJob,
    /// A background task or shell of the session runs.
    BackgroundWait,
    /// A part of the task will wake it.
    LivePart,
    /// The task has open parts and none will wake it.
    PartQuiet(StalledPart),
    /// The reviewer part waits on its lead.
    ReviewerWaitsOnLead(i64),
    /// A review is under way.
    ReviewRunning(i64),
    /// A review was requested and never started.
    ReviewNeverStarted(i64),
    /// A review delivered findings that the lead has not answered.
    ReviewFindingsWait(i64),
    /// A review finished.
    ReviewFinished(i64),
    /// A review failed.
    ReviewFailed(i64),
    /// A pull request merged.
    PrMerged(i64),
    /// A job of the task ended while the session sat quiet.
    JobEnded {
        /// The job.
        job: i64,
        /// Whether it failed.
        failed: bool,
    },
    /// The task waits on another task's pull request.
    DependencyPr(String),
    /// The pull request of the task this task depended on merged while the session sat quiet.
    DependencyMerged(String),
    /// A pull request of the task is open and conflicts with its base.
    PrConflicting(i64),
    /// A pull request of the task is open and has failing checks.
    PrChecksFailing(i64),
    /// A pull request of the task is open: its checks and review run.
    PrOpen(i64),
    /// Nothing pending explains it.
    NothingPending,
}

/// The cause and the next action of a finding, stored as its detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StuckVerdict {
    /// A short word for the cause.
    pub word: String,
    /// The cause, one line.
    pub cause: String,
    /// The next action, one line.
    pub next_action: String,
    /// Whether the finding only waits and tells nobody until it has stood a long time.
    pub informational: bool,
    /// Whether the stall needs an action: its notice is told again until acted on.
    #[serde(default)]
    pub needs_action: bool,
    /// The word of the actionable cause the user was last told of, kept so a cause that flips back is not told again.
    #[serde(default)]
    pub told: Option<String>,
    /// The words of the causes the tick already nudged the session about in this episode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nudged: Vec<String>,
}

impl StuckVerdict {
    /// The nudge line due for `cause` on this look, when every condition holds.
    ///
    /// The cause has a nudge, it was not nudged yet in this episode, the task is `working` or `in_review` (a merged task
    /// is closed by the tick, a closing one is being ended), and the screen shows the
    /// idle prompt.
    #[must_use]
    pub fn nudge_due(
        &self,
        cause: &StuckCause,
        state: TaskState,
        screen: &Screen,
        keep: bool,
    ) -> Option<String> {
        let line = cause.nudge_for(keep)?;
        let due = matches!(state, TaskState::Working | TaskState::InReview)
            && !self.nudged.iter().any(|done| done == cause.word())
            && idle_prompt(screen);
        due.then_some(line)
    }

    /// The cause and the next action in one line.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{}; next: {}", self.cause, self.next_action)
    }
}

impl StuckCause {
    /// The word of [`Self::PartQuiet`].
    pub const PART_QUIET: &'static str = "part-quiet";

    /// Picks the cause in order: an open ask, a job or background wait, a review the task must act on, parts that will not
    /// wake it, the review under way, a part that will, the pull request, a job that ended, a dependency that merged, a
    /// dependency still waited on.
    #[must_use]
    pub fn of(facts: &StuckFacts) -> Self {
        if let Some((ask, waiting_s)) = facts.open_ask {
            return Self::OpenAsk { ask, waiting_s };
        }
        if facts.own_job {
            return Self::OwnJob;
        }
        if facts.background_wait {
            return Self::BackgroundWait;
        }
        let review = facts
            .review
            .and_then(|review| Self::of_review(review, facts.merged_pr.is_some()));
        let waiting = matches!(
            review,
            Some(Self::ReviewRunning(_) | Self::ReviewerWaitsOnLead(_))
        );
        if !waiting && let Some(cause) = review.clone() {
            return cause;
        }
        if let Some(part) = &facts.stalled_part {
            return Self::PartQuiet(part.clone());
        }
        if let Some(cause) = review {
            return cause;
        }
        if facts.live_part {
            return Self::LivePart;
        }
        if let Some(number) = facts.merged_pr {
            return Self::PrMerged(number);
        }
        if let Some((job, failed)) = facts.ended_job {
            return Self::JobEnded { job, failed };
        }
        if let Some(name) = &facts.merged_dependency {
            return Self::DependencyMerged(name.clone());
        }
        if let Some(name) = &facts.waits_on {
            return Self::DependencyPr(name.clone());
        }
        if let Some(number) = facts.open_pr {
            if facts.open_pr_mergeable == Some(Mergeable::Conflicting) {
                return Self::PrConflicting(number);
            }
            if facts.open_pr_checks == Some(ChecksState::Failing) {
                return Self::PrChecksFailing(number);
            }
            return Self::PrOpen(number);
        }
        Self::NothingPending
    }

    fn of_review(review: ReviewView, merged: bool) -> Option<Self> {
        let id = review.id;
        if review.as_reviewer {
            return (review.state == ReviewState::Delivered)
                .then_some(Self::ReviewerWaitsOnLead(id));
        }
        match review.state {
            ReviewState::Requested if !review.has_part => Some(Self::ReviewNeverStarted(id)),
            ReviewState::Requested
            | ReviewState::Running
            | ReviewState::Rechecking
            | ReviewState::Asking => Some(Self::ReviewRunning(id)),
            ReviewState::Delivered => Some(Self::ReviewFindingsWait(id)),
            ReviewState::Done => (!merged).then_some(Self::ReviewFinished(id)),
            ReviewState::Failed => (!merged).then_some(Self::ReviewFailed(id)),
            ReviewState::Cancelled => None,
        }
    }

    /// Whether the session waits on something that is not a stall: the finding is logged and tells nobody until it has
    /// stood for the retell period.
    #[must_use]
    pub const fn informational(&self) -> bool {
        matches!(
            self,
            Self::OpenAsk { .. }
                | Self::OwnJob
                | Self::BackgroundWait
                | Self::LivePart
                | Self::ReviewerWaitsOnLead(_)
                | Self::ReviewRunning(_)
                | Self::PrOpen(_)
        )
    }

    /// Whether the stall needs an action: a dead or never started review, a review whose
    /// result or findings the lead has not picked up, a merged pull request, or a turn ended with nothing pending.
    /// Such a notice is told again after [`ESCALATED_RETELL_S`].
    #[must_use]
    pub const fn needs_action(&self) -> bool {
        matches!(
            self,
            Self::ReviewNeverStarted(_)
                | Self::ReviewFindingsWait(_)
                | Self::ReviewFinished(_)
                | Self::ReviewFailed(_)
                | Self::PartQuiet(_)
                | Self::PrMerged(_)
                | Self::PrConflicting(_)
                | Self::PrChecksFailing(_)
                | Self::NothingPending
        )
    }

    /// A short word for the cause.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::OpenAsk { .. } => "open-ask",
            Self::OwnJob => "own-job",
            Self::BackgroundWait => "background-wait",
            Self::LivePart => "live-part",
            Self::PartQuiet(_) => Self::PART_QUIET,
            Self::ReviewerWaitsOnLead(_) => "reviewer-waits",
            Self::ReviewRunning(_) => "review-running",
            Self::ReviewNeverStarted(_) => "review-never-started",
            Self::ReviewFindingsWait(_) => "review-findings",
            Self::ReviewFinished(_) => "review-finished",
            Self::ReviewFailed(_) => "review-failed",
            Self::PrMerged(_) => "pr-merged",
            Self::JobEnded { .. } => "job-ended",
            Self::DependencyPr(_) => "dependency-pr",
            Self::DependencyMerged(_) => "dependency-merged",
            Self::PrConflicting(_) => "pr-conflicting",
            Self::PrChecksFailing(_) => "pr-checks-failing",
            Self::PrOpen(_) => "pr-open",
            Self::NothingPending => "nothing-pending",
        }
    }

    /// The cause, the next action and whether the finding is informational.
    #[must_use]
    pub fn verdict(&self) -> StuckVerdict {
        let (cause, next_action) = match self {
            Self::OpenAsk { ask, waiting_s } => (
                format!("waiting on the user: ask {ask}, {}", age(*waiting_s)),
                "answer the ask".to_owned(),
            ),
            Self::OwnJob => (
                "waiting on its own running job".to_owned(),
                "none: the job's end wakes it".to_owned(),
            ),
            Self::BackgroundWait => (
                "waiting on its own background task or shell".to_owned(),
                "none: its end wakes the session".to_owned(),
            ),
            Self::LivePart => (
                "waiting on a live part".to_owned(),
                "none: the part's report wakes it".to_owned(),
            ),
            Self::PartQuiet(part) => (
                format!("{} will not wake it: {}", part.name, part.why),
                part.way_out()
                    .unwrap_or("wait for headwork to close it")
                    .to_owned(),
            ),
            Self::ReviewerWaitsOnLead(id) => (
                format!("review {id}: the reviewer waits on its lead's answers"),
                "none: the implementing lead answers".to_owned(),
            ),
            Self::ReviewRunning(id) => (
                format!("review {id} is under way"),
                "none: its delivery wakes the lead".to_owned(),
            ),
            Self::ReviewNeverStarted(id) => (
                format!("review {id} was requested and never started"),
                "start the review or cancel it".to_owned(),
            ),
            Self::ReviewFindingsWait(id) => (
                format!("review {id} delivered findings the lead has not answered"),
                "answer the findings with review_resolve".to_owned(),
            ),
            Self::ReviewFinished(id) => (
                format!("review {id} finished"),
                "read its result, then report and close".to_owned(),
            ),
            Self::ReviewFailed(id) => (
                format!("review {id} failed: its reviewer part died"),
                "request a new review or report without one".to_owned(),
            ),
            Self::PrMerged(number) => (
                format!("PR #{number} merged"),
                "report and close".to_owned(),
            ),
            Self::JobEnded { job, failed } => (
                format!(
                    "job {job} ended ({})",
                    if *failed { "failed" } else { "done" }
                ),
                "read its log and carry on".to_owned(),
            ),
            Self::DependencyMerged(name) => (
                format!("{name} merged"),
                "rebase onto the default branch and push with --force-with-lease".to_owned(),
            ),
            Self::DependencyPr(name) => (
                format!("waits on the pull request of {name}"),
                format!("wait for {name} to merge, then rebase"),
            ),
            Self::PrConflicting(number) => (
                format!("PR #{number} conflicts with its base"),
                "rebase onto the default branch and push with --force-with-lease".to_owned(),
            ),
            Self::PrChecksFailing(number) => (
                format!("PR #{number} has failing checks"),
                "read the failing checks with gh pr checks, fix and push".to_owned(),
            ),
            Self::PrOpen(number) => (
                format!("PR #{number} is open"),
                "none: its checks and review run".to_owned(),
            ),
            Self::NothingPending => (
                "ended its turn with nothing pending".to_owned(),
                "nudge it".to_owned(),
            ),
        };
        StuckVerdict {
            word: self.word().to_owned(),
            cause,
            next_action,
            informational: self.informational(),
            needs_action: self.needs_action(),
            told: None,
            nudged: Vec::new(),
        }
    }

    /// The line the tick types into a quiet lead's pane when the cause is one the lead can act on now; none for a cause
    /// that only waits, that the lead cannot resolve, or whose reason is unknown.
    #[must_use]
    pub fn nudge(&self) -> Option<String> {
        self.nudge_for(false)
    }

    /// [`Self::nudge`] for a task that is `keep` or not: a keep task's session stays open, so a merged pull request
    /// tells it to store the report and write a recap instead of calling `done`.
    #[must_use]
    pub fn nudge_for(&self, keep: bool) -> Option<String> {
        let line = match self {
            Self::ReviewFinished(id) => {
                format!("review {id} finished: read its result, then report and call done")
            }
            Self::ReviewFailed(id) => format!(
                "review {id} failed and was cancelled: request a new review with review_start, or report without one"
            ),
            Self::ReviewFindingsWait(id) => format!(
                "your reviewer waits on your answers to review {id}: fix or dispute the findings, then call review_resolve"
            ),
            Self::PrMerged(number) if keep => {
                format!("PR #{number} merged: store its report, write a recap and wait")
            }
            Self::PrMerged(number) => format!("PR #{number} merged: report and call done"),
            Self::JobEnded { job, failed } => format!(
                "job {job} ended ({}): read its log with job_status and carry on",
                if *failed { "failed" } else { "done" }
            ),
            Self::DependencyMerged(name) => format!(
                "{name} merged: rebase onto the default branch (git fetch, git rebase) and push with --force-with-lease"
            ),
            Self::PrConflicting(number) => format!(
                "PR #{number} conflicts with its base: rebase onto the default branch (git fetch, git rebase) \
                 and push with --force-with-lease"
            ),
            Self::PrChecksFailing(number) => format!(
                "PR #{number} has failing checks: read them with gh pr checks, fix and push"
            ),
            Self::OpenAsk { .. }
            | Self::OwnJob
            | Self::BackgroundWait
            | Self::LivePart
            | Self::PartQuiet(_)
            | Self::ReviewerWaitsOnLead(_)
            | Self::ReviewRunning(_)
            | Self::ReviewNeverStarted(_)
            | Self::DependencyPr(_)
            | Self::PrOpen(_)
            | Self::NothingPending => return None,
        };
        Some(format!("headwork: {line}."))
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;
    use crate::wake::NoWake;

    fn cause(facts: &StuckFacts) -> StuckCause {
        StuckCause::of(facts)
    }

    fn lead(state: ReviewState, has_part: bool) -> ReviewView {
        ReviewView {
            id: 4,
            state,
            has_part,
            as_reviewer: false,
        }
    }

    fn with_review(review: ReviewView, merged_pr: Option<i64>) -> StuckCause {
        cause(&StuckFacts {
            review: Some(review),
            merged_pr,
            ..StuckFacts::default()
        })
    }

    #[test]
    fn an_open_ask_is_informational() {
        let got = cause(&StuckFacts {
            open_ask: Some((7, 7 * 3600)),
            own_job: true,
            ..StuckFacts::default()
        });
        assert_eq!(
            got,
            StuckCause::OpenAsk {
                ask: 7,
                waiting_s: 7 * 3600
            },
            "ask first"
        );
        assert!(got.informational(), "informational");
        assert_eq!(
            got.verdict().cause,
            "waiting on the user: ask 7, 7h",
            "cause"
        );
    }

    #[test]
    fn an_own_job_is_informational() {
        let got = cause(&StuckFacts {
            own_job: true,
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::OwnJob, "job");
        assert!(got.informational(), "informational");
    }

    #[test]
    fn a_background_wait_is_informational() {
        let got = cause(&StuckFacts {
            background_wait: true,
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::BackgroundWait, "background");
        assert!(got.informational(), "informational");
    }

    #[test]
    fn a_live_part_is_informational() {
        let got = cause(&StuckFacts {
            live_part: true,
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::LivePart, "part");
        assert!(got.informational(), "informational");
    }

    #[test]
    fn a_reviewer_waiting_on_its_lead_is_informational() {
        let got = with_review(
            ReviewView {
                id: 4,
                state: ReviewState::Delivered,
                has_part: true,
                as_reviewer: true,
            },
            None,
        );
        assert_eq!(got, StuckCause::ReviewerWaitsOnLead(4), "reviewer");
        assert!(got.informational(), "informational");
    }

    #[test]
    fn a_reviewer_quiet_in_any_other_state_has_nothing_pending() {
        let got = with_review(
            ReviewView {
                id: 4,
                state: ReviewState::Running,
                has_part: true,
                as_reviewer: true,
            },
            None,
        );
        assert_eq!(got, StuckCause::NothingPending, "a reviewer that stalled");
    }

    #[test]
    fn a_review_under_way_is_informational() {
        for state in [
            ReviewState::Running,
            ReviewState::Rechecking,
            ReviewState::Asking,
        ] {
            let got = with_review(lead(state, true), None);
            assert_eq!(got, StuckCause::ReviewRunning(4), "{state:?}");
            assert!(got.informational(), "{state:?}");
        }
        assert_eq!(
            with_review(lead(ReviewState::Requested, true), None),
            StuckCause::ReviewRunning(4),
            "requested with a part"
        );
    }

    #[test]
    fn a_review_never_started_tells_to_start_or_cancel() {
        let got = with_review(lead(ReviewState::Requested, false), None);
        assert_eq!(got, StuckCause::ReviewNeverStarted(4), "never started");
        assert!(!got.informational(), "actionable");
        assert_eq!(
            got.verdict().next_action,
            "start the review or cancel it",
            "action"
        );
    }

    #[test]
    fn delivered_findings_wait_on_the_lead() {
        let got = with_review(lead(ReviewState::Delivered, true), None);
        assert_eq!(got, StuckCause::ReviewFindingsWait(4), "findings");
        assert!(!got.informational(), "actionable");
    }

    #[test]
    fn a_finished_review_is_actionable() {
        let got = with_review(lead(ReviewState::Done, true), None);
        assert_eq!(got, StuckCause::ReviewFinished(4), "finished");
        assert!(!got.informational(), "actionable");
    }

    #[test]
    fn a_failed_review_is_actionable() {
        let got = with_review(lead(ReviewState::Failed, true), None);
        assert_eq!(got, StuckCause::ReviewFailed(4), "failed");
        assert!(!got.informational(), "actionable");
    }

    #[test]
    fn a_cancelled_review_explains_nothing() {
        let got = with_review(lead(ReviewState::Cancelled, true), None);
        assert_eq!(got, StuckCause::NothingPending, "cancelled");
    }

    #[test]
    fn a_merged_pull_request_tells_to_report_and_close() {
        let got = cause(&StuckFacts {
            merged_pr: Some(141),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::PrMerged(141), "merged");
        assert_eq!(got.verdict().cause, "PR #141 merged", "cause");
        assert_eq!(got.verdict().next_action, "report and close", "action");
    }

    #[test]
    fn a_finished_or_failed_review_gives_way_to_a_merged_pull_request() {
        for state in [ReviewState::Done, ReviewState::Failed] {
            let got = with_review(lead(state, true), Some(3));
            assert_eq!(got, StuckCause::PrMerged(3), "{state:?}");
        }
        let got = with_review(lead(ReviewState::Delivered, true), Some(3));
        assert_eq!(
            got,
            StuckCause::ReviewFindingsWait(4),
            "open findings still win"
        );
    }

    #[test]
    fn a_dependency_not_merged_names_the_task() {
        let got = cause(&StuckFacts {
            waits_on: Some("demo-first".to_owned()),
            ..StuckFacts::default()
        });
        assert_eq!(
            got,
            StuckCause::DependencyPr("demo-first".to_owned()),
            "dependency"
        );
        assert!(!got.informational(), "actionable");
    }

    #[test]
    fn nothing_pending_tells_to_nudge() {
        let got = cause(&StuckFacts::default());
        assert_eq!(got, StuckCause::NothingPending, "nothing");
        assert!(!got.informational(), "actionable");
        assert_eq!(got.verdict().next_action, "nudge it", "action");
    }

    #[test]
    fn the_verdict_round_trips_through_json_and_renders_one_line() {
        let verdict = StuckCause::PrMerged(5).verdict();
        let text = serde_json::to_string(&verdict).unwrap();
        let back: StuckVerdict = serde_json::from_str(&text).unwrap();
        assert_eq!(back, verdict, "round trip");
        assert_eq!(back.line(), "PR #5 merged; next: report and close", "line");
        assert_eq!(back.word, "pr-merged", "word");
    }

    #[test]
    fn each_resolvable_cause_has_its_exact_nudge_line() {
        let cases = [
            (
                StuckCause::ReviewFinished(4),
                "headwork: review 4 finished: read its result, then report and call done.",
            ),
            (
                StuckCause::ReviewFailed(4),
                "headwork: review 4 failed and was cancelled: request a new review with review_start, or report without one.",
            ),
            (
                StuckCause::ReviewFindingsWait(4),
                "headwork: your reviewer waits on your answers to review 4: fix or dispute the findings, then call review_resolve.",
            ),
            (
                StuckCause::PrMerged(9),
                "headwork: PR #9 merged: report and call done.",
            ),
            (
                StuckCause::JobEnded {
                    job: 3,
                    failed: false,
                },
                "headwork: job 3 ended (done): read its log with job_status and carry on.",
            ),
            (
                StuckCause::JobEnded {
                    job: 3,
                    failed: true,
                },
                "headwork: job 3 ended (failed): read its log with job_status and carry on.",
            ),
            (
                StuckCause::DependencyMerged("demo-first".to_owned()),
                "headwork: demo-first merged: rebase onto the default branch (git fetch, git rebase) and push with --force-with-lease.",
            ),
        ];
        for (cause, line) in cases {
            assert_eq!(cause.nudge().as_deref(), Some(line), "{cause:?}");
        }
    }

    #[test]
    fn a_keep_task_is_told_to_store_the_report_and_wait_after_a_merge() {
        assert_eq!(
            StuckCause::PrMerged(9).nudge_for(true).as_deref(),
            Some("headwork: PR #9 merged: store its report, write a recap and wait."),
            "keep"
        );
        assert_eq!(
            StuckCause::PrMerged(9).nudge_for(false),
            StuckCause::PrMerged(9).nudge(),
            "not keep"
        );
    }

    #[test]
    fn a_cause_that_waits_or_is_unknown_has_no_nudge() {
        let causes = [
            StuckCause::OpenAsk {
                ask: 1,
                waiting_s: 60,
            },
            StuckCause::OwnJob,
            StuckCause::BackgroundWait,
            StuckCause::LivePart,
            StuckCause::ReviewerWaitsOnLead(4),
            StuckCause::ReviewRunning(4),
            StuckCause::ReviewNeverStarted(4),
            StuckCause::DependencyPr("demo-first".to_owned()),
            StuckCause::PrOpen(3),
            StuckCause::NothingPending,
        ];
        for cause in causes {
            assert_eq!(cause.nudge(), None, "{cause:?}");
        }
    }

    #[test]
    fn an_ended_job_and_a_merged_dependency_are_picked_in_order() {
        let ended = Some((5, true));
        let dependency = Some("demo-first".to_owned());
        let waits = Some("demo-first".to_owned());
        assert_eq!(
            cause(&StuckFacts {
                ended_job: ended,
                ..StuckFacts::default()
            }),
            StuckCause::JobEnded {
                job: 5,
                failed: true
            },
            "an ended job"
        );
        assert_eq!(
            cause(&StuckFacts {
                merged_dependency: dependency.clone(),
                ..StuckFacts::default()
            }),
            StuckCause::DependencyMerged("demo-first".to_owned()),
            "a merged dependency"
        );
        assert_eq!(
            cause(&StuckFacts {
                merged_pr: Some(9),
                ended_job: ended,
                merged_dependency: dependency.clone(),
                waits_on: waits.clone(),
                ..StuckFacts::default()
            }),
            StuckCause::PrMerged(9),
            "a merged pull request beats an ended job"
        );
        assert_eq!(
            cause(&StuckFacts {
                ended_job: ended,
                merged_dependency: dependency.clone(),
                waits_on: waits.clone(),
                ..StuckFacts::default()
            }),
            StuckCause::JobEnded {
                job: 5,
                failed: true
            },
            "an ended job beats a merged dependency"
        );
        assert_eq!(
            cause(&StuckFacts {
                merged_dependency: dependency,
                waits_on: waits,
                ..StuckFacts::default()
            }),
            StuckCause::DependencyMerged("demo-first".to_owned()),
            "a merged dependency beats a wait"
        );
    }

    #[test]
    fn a_review_or_a_live_part_beats_an_ended_job_and_a_merged_dependency() {
        let pending = StuckFacts {
            ended_job: Some((5, false)),
            merged_dependency: Some("demo-first".to_owned()),
            ..StuckFacts::default()
        };
        assert_eq!(
            cause(&StuckFacts {
                live_part: true,
                ..pending.clone()
            }),
            StuckCause::LivePart,
            "a live part"
        );
        assert_eq!(
            cause(&StuckFacts {
                review: Some(lead(ReviewState::Running, true)),
                ..pending
            }),
            StuckCause::ReviewRunning(4),
            "a review under way"
        );
    }

    #[test]
    fn a_verdict_with_nudged_causes_round_trips_and_an_old_one_parses() {
        let mut verdict = StuckCause::PrMerged(5).verdict();
        verdict.nudged = vec!["pr-merged".to_owned()];
        let text = serde_json::to_string(&verdict).unwrap();
        let back: StuckVerdict = serde_json::from_str(&text).unwrap();
        assert_eq!(back, verdict, "round trip");
        assert_eq!(back.nudged, ["pr-merged"], "nudged words");
        let old = r#"{"word":"pr-merged","cause":"PR #5 merged","next_action":"report and close","informational":false}"#;
        let parsed: StuckVerdict = serde_json::from_str(old).unwrap();
        assert!(parsed.nudged.is_empty(), "an old verdict has none");
        let plain = serde_json::to_string(&StuckCause::PrMerged(5).verdict()).unwrap();
        assert!(!plain.contains("nudged"), "{plain}");
    }

    #[test]
    fn a_nudge_is_due_only_when_every_condition_holds() {
        const IDLE: &str = "────
> 
────";
        const BUSY: &str = "✻ Thinking… (esc to interrupt)
> ";
        let pr = StuckCause::PrMerged(5);
        let due = pr.nudge();
        assert!(due.is_some(), "a merged pull request has a nudge");
        let work = TaskState::Working;
        let rows = [
            ("working", false, work, "demo-sand", IDLE, true),
            (
                "in review",
                false,
                TaskState::InReview,
                "demo-sand",
                IDLE,
                true,
            ),
            ("already nudged", true, work, "demo-sand", IDLE, false),
            ("merged", false, TaskState::Merged, "demo-sand", IDLE, false),
            (
                "closing",
                false,
                TaskState::Closing,
                "demo-sand",
                IDLE,
                false,
            ),
            ("queued", false, TaskState::Queued, "demo-sand", IDLE, false),
            ("busy", false, work, "demo-sand", BUSY, false),
            ("draft", false, work, "demo-sand", "> half typed", false),
            ("no prompt", false, work, "demo-sand", "output only", false),
        ];
        for (label, was_nudged, state, _, screen, want) in rows {
            let mut verdict = pr.verdict();
            if was_nudged {
                verdict.nudged = vec!["pr-merged".to_owned()];
            }
            let got = verdict.nudge_due(&pr, state, &Screen::plain(screen.to_owned()), false);
            assert_eq!(got, want.then(|| due.clone()).flatten(), "{label}");
        }
    }

    #[test]
    fn a_cause_with_no_line_is_never_nudged() {
        let own_job = StuckCause::OwnJob;
        let got =
            own_job
                .verdict()
                .nudge_due(&own_job, TaskState::Working, &Screen::plain("> "), false);
        assert_eq!(got, None, "no line");
    }

    #[test]
    fn an_open_pull_request_is_informational_and_comes_last_before_nothing_pending() {
        let got = cause(&StuckFacts {
            open_pr: Some(7),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::PrOpen(7), "open pr");
        assert!(got.informational(), "informational");
        let got = cause(&StuckFacts {
            open_pr: Some(7),
            waits_on: Some("demo-first".to_owned()),
            ..StuckFacts::default()
        });
        assert_eq!(
            got,
            StuckCause::DependencyPr("demo-first".to_owned()),
            "dependency first"
        );
    }

    #[test]
    fn only_stalls_with_an_action_need_action() {
        let acting = [
            StuckCause::ReviewNeverStarted(1),
            StuckCause::ReviewFindingsWait(1),
            StuckCause::ReviewFinished(1),
            StuckCause::ReviewFailed(1),
            StuckCause::PrMerged(1),
            StuckCause::PrConflicting(1),
            StuckCause::PrChecksFailing(1),
            StuckCause::NothingPending,
        ];
        for cause in acting {
            assert!(cause.needs_action(), "{cause:?}");
            assert!(cause.verdict().needs_action, "{cause:?}");
        }
        let silent = [
            StuckCause::OpenAsk {
                ask: 1,
                waiting_s: 5,
            },
            StuckCause::OwnJob,
            StuckCause::BackgroundWait,
            StuckCause::LivePart,
            StuckCause::ReviewerWaitsOnLead(1),
            StuckCause::ReviewRunning(1),
            StuckCause::DependencyPr("x".to_owned()),
            StuckCause::PrOpen(1),
        ];
        for cause in silent {
            assert!(!cause.needs_action(), "{cause:?}");
        }
    }

    fn open_with(checks: Option<ChecksState>, mergeable: Option<Mergeable>) -> StuckCause {
        cause(&StuckFacts {
            open_pr: Some(7),
            open_pr_checks: checks,
            open_pr_mergeable: mergeable,
            ..StuckFacts::default()
        })
    }

    #[test]
    fn an_open_pull_request_with_failing_checks_or_a_conflict_names_the_cause() {
        let failing = open_with(Some(ChecksState::Failing), Some(Mergeable::Mergeable));
        assert_eq!(failing, StuckCause::PrChecksFailing(7), "failing checks");
        assert!(!failing.informational(), "actionable");
        assert_eq!(failing.verdict().cause, "PR #7 has failing checks", "cause");
        let conflicting = open_with(Some(ChecksState::Failing), Some(Mergeable::Conflicting));
        assert_eq!(conflicting, StuckCause::PrConflicting(7), "conflict first");
        assert_eq!(
            conflicting.verdict().cause,
            "PR #7 conflicts with its base",
            "cause"
        );
        assert_eq!(
            open_with(Some(ChecksState::Passing), Some(Mergeable::Mergeable)),
            StuckCause::PrOpen(7),
            "healthy"
        );
        assert_eq!(
            open_with(Some(ChecksState::Pending), Some(Mergeable::Unknown)),
            StuckCause::PrOpen(7),
            "pending"
        );
        assert_eq!(open_with(None, None), StuckCause::PrOpen(7), "unseen");
    }

    #[test]
    fn a_failing_pull_request_has_a_nudge_line() {
        assert_eq!(
            StuckCause::PrChecksFailing(7).nudge().as_deref(),
            Some("headwork: PR #7 has failing checks: read them with gh pr checks, fix and push."),
            "checks"
        );
        assert!(
            StuckCause::PrConflicting(7)
                .nudge()
                .is_some_and(|line| line.contains("--force-with-lease")),
            "conflict"
        );
    }

    fn stalled() -> StalledPart {
        StalledPart {
            name: "demo-sand-review".to_owned(),
            why: NoWake::Quiet,
        }
    }

    #[test]
    fn parts_that_will_not_wake_come_after_a_review_to_act_on_and_before_one_under_way() {
        let with = |state, merged_pr| {
            cause(&StuckFacts {
                review: Some(lead(state, true)),
                stalled_part: Some(stalled()),
                merged_pr,
                open_pr: Some(3),
                ..StuckFacts::default()
            })
        };
        assert_eq!(
            with(ReviewState::Delivered, None),
            StuckCause::ReviewFindingsWait(4),
            "findings"
        );
        assert_eq!(
            with(ReviewState::Done, None),
            StuckCause::ReviewFinished(4),
            "finished"
        );
        assert_eq!(
            with(ReviewState::Failed, None),
            StuckCause::ReviewFailed(4),
            "failed"
        );
        for state in [ReviewState::Running, ReviewState::Rechecking] {
            assert_eq!(
                with(state, Some(3)),
                StuckCause::PartQuiet(stalled()),
                "{state}"
            );
        }
        assert_eq!(
            with(ReviewState::Done, Some(3)),
            StuckCause::PartQuiet(stalled()),
            "done and merged"
        );
        let asked = StuckFacts {
            stalled_part: Some(stalled()),
            open_ask: Some((1, 2)),
            ..StuckFacts::default()
        };
        assert_eq!(cause(&asked).word(), "open-ask", "an ask first");
        let background = StuckFacts {
            stalled_part: Some(stalled()),
            background_wait: true,
            ..StuckFacts::default()
        };
        assert_eq!(
            cause(&background),
            StuckCause::BackgroundWait,
            "background first"
        );
    }

    #[test]
    fn a_quiet_part_needs_action() {
        let got = StuckCause::PartQuiet(stalled());
        assert!(got.needs_action(), "action");
        assert!(!got.informational(), "told");
        assert_eq!(got.nudge(), None, "only the quiet nudge types it");
    }
}
