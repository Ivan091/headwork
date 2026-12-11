//! The `Stop` gate: a worker does not end its turn silently while its task is unfinished, and no session ends a turn
//! with a plain-text question.

use super::Decision;
use crate::wait::WaitTarget;
use crate::{Role, RuleId, TaskState};

/// Consecutive blocked stops after which the gate lets a session stop, well under Claude's own limit of 8; the tick is
/// the backstop.
pub const MAX_BLOCKS: u32 = 3;

/// What the gate knows about the turn that is ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact the gate reads"
)]
pub struct StopFacts<'a> {
    /// The role.
    pub role: Role,
    /// The task's state; `None` for a session without a task.
    pub task: Option<TaskState>,
    /// Stops already blocked in a row since the last prompt.
    pub blocked_in_row: u32,
    /// Since the last prompt the session asked the user with `AskUserQuestion`.
    pub asked: bool,
    /// Since the last prompt it reported: `done` or `blocked` through the MCP `report` tool, or a `report` output on its
    /// ticket. A message to another session is not a report.
    pub reported: bool,
    /// Since the last prompt it reported `done` through the MCP `report` tool.
    pub reported_done: bool,
    /// Why the checked close the stop made for a task that reported `done` was refused; `None` before the close ran or
    /// when it went through.
    pub close_refusal: Option<&'a str>,
    /// The task is a standing role that does not close when idle.
    pub keep: bool,
    /// The task has a registered job whose process still runs: the worker is waiting on it, not stopping silently.
    pub running_job: bool,
    /// Since the last prompt the session started background work (a background `Bash`, `Monitor`, `Agent` or
    /// `Workflow`) and waits for its notification to be invoked again.
    pub waiting_background: bool,
    /// The task is a lead with a part that is not closed: it may stop and wait for the part's message.
    pub waiting_part: bool,
    /// The user typed a prompt into the session within the push window: they are at the pane and read the reply, so
    /// a turn that answers them in plain text is no silent stop.
    pub user_present: bool,
    /// The task is a lead whose user asked for a review that it has not started with `review_start`.
    pub review_requested: bool,
    /// The task is a reviewer lead whose review has a ready node and a free parallel slot, or a resolution waiting on its
    /// verdict. It does not hold a lead that waits on its background subagents (`waiting_background`).
    pub reviewer_busy: bool,
    /// The first thing the task waits on that no live `headwork wait` watches: an open pull request, else the open
    /// review it leads, else its running job.
    pub waiting_on: Option<WaitTarget<'a>>,
    /// A pull request of the task has merged: the store records one merged, or the git host says a pull request the
    /// store still has open is.
    pub merged_pr: bool,
    /// Some `headwork wait` of the task is registered and its process still runs, whatever it waits on.
    pub wait_running: bool,
    /// The comments of the user's on the task's pull requests that were not delivered yet, as the refusal lists them;
    /// the stop that reads them delivers them.
    pub new_comments: Option<&'a str>,
    /// How many comments of the user's the task has delivered and not answered.
    pub unanswered_comments: u32,
    /// The last assistant message of the turn.
    pub last_message: Option<&'a str>,
}

/// The refusals that deliver a comment of the user's on the task's pull request or hold the stop until it is answered.
fn check_pr_comments(facts: &StopFacts<'_>) -> Option<Decision> {
    let working = facts.role == Role::Worker
        && !facts.keep
        && facts
            .task
            .is_some_and(crate::pr_comments::state_takes_comments);
    if working && let Some(comments) = facts.new_comments {
        return Some(Decision::deny(
            RuleId::StopPrComment,
            format!(
                "the user commented on your pull request; answer each with the headwork `pr_reply` tool (fix what it points \
                 at and push first when it asks for a change), never resolve a thread:\n{comments}"
            ),
        ));
    }
    if working && facts.unanswered_comments > 0 && !facts.asked {
        return Some(Decision::deny(
            RuleId::StopUnfinished,
            format!(
                "{} comment(s) of the user on your pull request are not answered: answer each with the headwork `pr_reply` \
                 tool before you stop",
                facts.unanswered_comments
            ),
        ));
    }
    None
}

/// Whether the stop of a worker that reported `done` closes its task.
///
/// It does when the task is working with no ask, job, part or wait left and the stop would otherwise be allowed; the stop
/// hook then runs the checked close of the `done` tool.
#[must_use]
pub fn closes_on_stop(facts: &StopFacts<'_>) -> bool {
    facts.role == Role::Worker
        && !facts.keep
        && facts.task == Some(TaskState::Working)
        && facts.reported_done
        && facts.close_refusal.is_none()
        && !facts.asked
        && !facts.running_job
        && !facts.waiting_part
        && !facts.waiting_background
        && !facts.wait_running
        && !facts.reviewer_busy
        && facts.blocked_in_row < MAX_BLOCKS
        && check_stop(facts) == Decision::Allow
}

/// Decides a stop.
#[must_use]
pub fn check_stop(facts: &StopFacts<'_>) -> Decision {
    if facts.blocked_in_row >= MAX_BLOCKS {
        return Decision::Allow;
    }
    let question = facts.role != Role::Console
        && facts.last_message.is_some_and(|message| {
            message
                .trim_end()
                .trim_end_matches(['*', '_', '`'])
                .ends_with('?')
        });
    if question {
        return Decision::deny(
            RuleId::StopPlainQuestion,
            "your turn ends with a question in plain text, which notifies nobody: ask it with AskUserQuestion \
             (concrete numbered options, recommendation first)",
        );
    }
    if let Some(decision) = check_pr_comments(facts) {
        return decision;
    }
    if facts.review_requested && !facts.asked && !facts.reported {
        return Decision::deny(
            RuleId::ReviewUnstarted,
            "the user asked for a review: call the headwork `review_start` tool before you stop",
        );
    }
    if facts.reviewer_busy && !facts.asked && !facts.waiting_background {
        return Decision::deny(
            RuleId::ReviewUnfinished,
            "your review has nodes ready or answers to re-check: call `review_next` or `review_verdict` before you stop",
        );
    }
    let unwatched = facts.role == Role::Worker
        && !facts.keep
        && matches!(
            facts.task,
            Some(TaskState::Working | TaskState::InReview | TaskState::Merged)
        )
        && !facts.asked
        && !facts.reported
        && !facts.waiting_background
        && !facts.waiting_part
        && !facts.user_present;
    if let Some(target) = facts.waiting_on.filter(|_| unwatched) {
        return Decision::deny(
            RuleId::StopWaitUnwatched,
            format!(
                "you are waiting on {} and nothing will wake you: run {} with run_in_background before you stop",
                target.thing(),
                target.command()
            ),
        );
    }
    if let Some(refusal) = facts.close_refusal
        && facts.role == Role::Worker
        && facts.task == Some(TaskState::Working)
    {
        return Decision::deny(
            RuleId::StopReportedDone,
            format!(
                "you reported done: call the headwork `done` tool, which closes the task. The close was refused: {refusal}"
            ),
        );
    }
    let unfinished = facts.role == Role::Worker
        && !facts.keep
        && facts.task == Some(TaskState::Working)
        && !facts.asked
        && !facts.reported
        && !facts.running_job
        && !facts.wait_running
        && !facts.waiting_background
        && !facts.waiting_part
        && !facts.user_present;
    if unfinished {
        return Decision::deny(
            RuleId::StopUnfinished,
            "your task is still working: carry on, ask the user with AskUserQuestion if you are blocked, call the headwork \
             `report` tool with `blocked` or `done`, or close yourself when it is finished",
        );
    }
    let merged_not_done = unwatched
        && facts.merged_pr
        && !facts.reported
        && !facts.running_job
        && !facts.wait_running
        && !facts.waiting_background
        && !facts.waiting_part
        && !facts.reviewer_busy;
    if merged_not_done {
        return Decision::deny(
            RuleId::StopMergedNotDone,
            "your pull request merged and nothing is left open: call the headwork `done` tool to close the task \
             before you stop",
        );
    }
    Decision::Allow
}
