//! The cause of a `stuck` finding and the next action, worked out from facts the tick already has.

use serde::{Deserialize, Serialize};

use crate::TaskState;
use crate::digest::age;
use crate::quiet::{Group, Stall};
pub use crate::quiet::{ReviewView, StuckCause, StuckFacts};

/// The cause and the next action of a finding and its stall, stored as its detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StuckVerdict {
    /// A short word for the cause.
    pub word: String,
    /// The cause, one line.
    pub cause: String,
    /// The next action, one line.
    pub next_action: String,
    /// Whether the worker can act on the cause; false when something will wake it.
    #[serde(default, alias = "needs_action")]
    pub acts: bool,
    /// The task's state on the last look.
    #[serde(default)]
    pub state: Option<TaskState>,
    /// The stall; none in a detail an older build wrote.
    #[serde(default)]
    pub stall: Option<Stall>,
}

impl StuckVerdict {
    /// The cause and the next action in one line.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{}; next: {}", self.cause, self.next_action)
    }
}

impl StuckCause {
    /// The cause and the next action, with no stall yet.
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
                format!("review {id} failed: its reviewer could not be started or brought back"),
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
                "merge it, or ask for the merge".to_owned(),
            ),
            Self::NextCycle => (
                "the loop's next cycle may start".to_owned(),
                "start it with loop_cycle".to_owned(),
            ),
            Self::CycleOpen(n) => (
                format!("cycle {n} of its loop is open and nothing runs"),
                "carry on, and end it with loop_cycle".to_owned(),
            ),
            Self::NothingPending => (
                "ended its turn with nothing pending".to_owned(),
                "tell it what to do, or close it".to_owned(),
            ),
        };
        StuckVerdict {
            word: self.word().to_owned(),
            cause,
            next_action,
            acts: self.group() == Group::Act,
            state: None,
            stall: None,
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;
    use crate::wake::{NoWake, StalledPart};
    use crate::{ChecksState, Mergeable, ReviewState};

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
    fn an_open_ask_only_waits() {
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
        assert!(!got.verdict().acts, "informational");
        assert_eq!(
            got.verdict().cause,
            "waiting on the user: ask 7, 7h",
            "cause"
        );
    }

    #[test]
    fn an_own_job_only_waits() {
        let got = cause(&StuckFacts {
            own_job: true,
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::OwnJob, "job");
        assert!(!got.verdict().acts, "informational");
    }

    #[test]
    fn a_background_wait_only_waits() {
        let got = cause(&StuckFacts {
            background_wait: true,
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::BackgroundWait, "background");
        assert!(!got.verdict().acts, "informational");
    }

    #[test]
    fn a_live_part_only_waits() {
        let got = cause(&StuckFacts {
            live_part: true,
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::LivePart, "part");
        assert!(!got.verdict().acts, "informational");
    }

    #[test]
    fn a_reviewer_waiting_on_its_lead_only_waits() {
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
        assert!(!got.verdict().acts, "informational");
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
    fn a_review_under_way_only_waits() {
        for state in [
            ReviewState::Running,
            ReviewState::Rechecking,
            ReviewState::Asking,
        ] {
            let got = with_review(lead(state, true), None);
            assert_eq!(got, StuckCause::ReviewRunning(4), "{state:?}");
            assert!(!got.verdict().acts, "{state:?}");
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
        assert!(got.verdict().acts, "actionable");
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
        assert!(got.verdict().acts, "actionable");
    }

    #[test]
    fn a_finished_review_is_actionable() {
        let got = with_review(lead(ReviewState::Done, true), None);
        assert_eq!(got, StuckCause::ReviewFinished(4), "finished");
        assert!(got.verdict().acts, "actionable");
    }

    #[test]
    fn a_failed_review_is_actionable() {
        let got = with_review(lead(ReviewState::Failed, true), None);
        assert_eq!(got, StuckCause::ReviewFailed(4), "failed");
        assert!(got.verdict().acts, "actionable");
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
        assert!(got.verdict().acts, "actionable");
    }

    #[test]
    fn nothing_pending_tells_to_direct_or_close_it() {
        let got = cause(&StuckFacts::default());
        assert_eq!(got, StuckCause::NothingPending, "nothing");
        assert!(got.verdict().acts, "actionable");
        assert_eq!(
            got.verdict().next_action,
            "tell it what to do, or close it",
            "action"
        );
    }

    #[test]
    fn the_detail_of_an_older_build_parses_with_no_stall() {
        let old = r#"{"word":"pr-merged","cause":"PR #5 merged","next_action":"report and close","informational":false,
            "needs_action":true,"told":"pr-merged","nudged":["pr-merged"],"state":"in_review"}"#;
        let parsed: StuckVerdict = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.stall, None, "no stall");
        assert!(parsed.acts, "needs an action");
        assert_eq!(parsed.state, Some(TaskState::InReview), "state");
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
    fn an_open_pull_request_can_be_acted_on_and_comes_last_before_nothing_pending() {
        let got = cause(&StuckFacts {
            open_pr: Some(7),
            ..StuckFacts::default()
        });
        assert_eq!(got, StuckCause::PrOpen(7), "open pr");
        assert!(got.verdict().acts, "the worker can merge it or ask");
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
        assert!(failing.verdict().acts, "actionable");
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
}
