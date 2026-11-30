//! The cause of a `stuck` finding and the next action, worked out from facts the tick already has.

use serde::Serialize;

/// Where a review stands, seen from the session that is quiet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewFact {
    /// The user asked for it and no reviewer part ever started.
    NeverStarted(i64),
    /// The review is the quiet session's own and its findings wait on the answers of the quiet session.
    FindingsWaitOnLead(i64),
    /// The quiet session is the reviewer part and the review waits on its implementing lead's answers.
    ReviewerWaitsOnLead(i64),
    /// The review finished.
    Finished(i64),
    /// The review ended because its reviewer part died.
    Failed(i64),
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
    /// The review the task leads or is the reviewer part of.
    pub review: Option<ReviewFact>,
    /// A recorded pull request of the task that was merged.
    pub merged_pr: Option<i64>,
    /// The name of the task whose pull request this task still waits to be merged.
    pub waits_on: Option<String>,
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
    /// The reviewer part waits on its lead.
    ReviewerWaitsOnLead(i64),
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
    /// The task waits on another task's pull request.
    DependencyPr(String),
    /// Nothing pending explains it.
    NothingPending,
}

/// The cause and the next action of a finding, as stored in its detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StuckVerdict {
    /// The cause, one line.
    pub cause: String,
    /// The next action, one line.
    pub next_action: String,
    /// Whether the finding is only logged and sends no notice.
    pub informational: bool,
}

impl StuckCause {
    /// Picks the cause in order: an open ask, a job or background wait, the review, the pull request, a dependency.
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
        match facts.review {
            Some(ReviewFact::ReviewerWaitsOnLead(id)) => return Self::ReviewerWaitsOnLead(id),
            Some(ReviewFact::NeverStarted(id)) => return Self::ReviewNeverStarted(id),
            Some(ReviewFact::FindingsWaitOnLead(id)) => return Self::ReviewFindingsWait(id),
            Some(ReviewFact::Finished(id)) => return Self::ReviewFinished(id),
            Some(ReviewFact::Failed(id)) => return Self::ReviewFailed(id),
            None => {}
        }
        if let Some(number) = facts.merged_pr {
            return Self::PrMerged(number);
        }
        if let Some(name) = &facts.waits_on {
            return Self::DependencyPr(name.clone());
        }
        Self::NothingPending
    }

    /// Whether the session waits on something that is not a stall: the finding is logged and tells nobody.
    #[must_use]
    pub const fn informational(&self) -> bool {
        matches!(
            self,
            Self::OpenAsk { .. }
                | Self::OwnJob
                | Self::BackgroundWait
                | Self::ReviewerWaitsOnLead(_)
        )
    }

    /// A short word for the cause, used in the finding's key.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::OpenAsk { .. } => "open-ask",
            Self::OwnJob => "own-job",
            Self::BackgroundWait => "background-wait",
            Self::ReviewerWaitsOnLead(_) => "reviewer-waits",
            Self::ReviewNeverStarted(_) => "review-never-started",
            Self::ReviewFindingsWait(_) => "review-findings",
            Self::ReviewFinished(_) => "review-finished",
            Self::ReviewFailed(_) => "review-failed",
            Self::PrMerged(_) => "pr-merged",
            Self::DependencyPr(_) => "dependency-pr",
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
            Self::ReviewerWaitsOnLead(id) => (
                format!("review {id}: the reviewer waits on its lead's answers"),
                "none: the implementing lead answers".to_owned(),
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
            Self::DependencyPr(name) => (
                format!("waits on the pull request of {name}"),
                format!("wait for {name} to merge, then rebase"),
            ),
            Self::NothingPending => (
                "ended its turn with nothing pending".to_owned(),
                "nudge it".to_owned(),
            ),
        };
        StuckVerdict {
            cause,
            next_action,
            informational: self.informational(),
        }
    }
}

fn age(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{} h", seconds / 3600)
    } else {
        format!("{} min", seconds / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cause(facts: &StuckFacts) -> StuckCause {
        StuckCause::of(facts)
    }

    #[test]
    fn an_open_ask_is_informational() {
        let facts = StuckFacts {
            open_ask: Some((7, 7 * 3600)),
            own_job: true,
            ..StuckFacts::default()
        };
        let got = cause(&facts);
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
            "waiting on the user: ask 7, 7 h",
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
    fn a_reviewer_waiting_on_its_lead_is_informational() {
        let got = cause(&StuckFacts {
            review: Some(ReviewFact::ReviewerWaitsOnLead(4)),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::ReviewerWaitsOnLead(4), "reviewer");
        assert!(got.informational(), "informational");
    }

    #[test]
    fn a_review_never_started_tells_to_start_or_cancel() {
        let got = cause(&StuckFacts {
            review: Some(ReviewFact::NeverStarted(9)),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::ReviewNeverStarted(9), "never started");
        assert!(!got.informational(), "actionable");
        assert_eq!(
            got.verdict().next_action,
            "start the review or cancel it",
            "action"
        );
    }

    #[test]
    fn delivered_findings_wait_on_the_lead() {
        let got = cause(&StuckFacts {
            review: Some(ReviewFact::FindingsWaitOnLead(2)),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::ReviewFindingsWait(2), "findings");
        assert!(!got.informational(), "actionable");
    }

    #[test]
    fn a_finished_review_is_actionable() {
        let got = cause(&StuckFacts {
            review: Some(ReviewFact::Finished(3)),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::ReviewFinished(3), "finished");
        assert!(!got.informational(), "actionable");
    }

    #[test]
    fn a_failed_review_is_actionable() {
        let got = cause(&StuckFacts {
            review: Some(ReviewFact::Failed(5)),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::ReviewFailed(5), "failed");
        assert!(!got.informational(), "actionable");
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
    fn the_review_outranks_a_merged_pull_request() {
        let got = cause(&StuckFacts {
            review: Some(ReviewFact::Finished(1)),
            merged_pr: Some(3),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::ReviewFinished(1), "review first");
    }
}
