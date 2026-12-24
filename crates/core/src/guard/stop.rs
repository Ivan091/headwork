//! The `Stop` gate: a worker does not end its turn silently while its task is unfinished, and no session ends a turn
//! with a plain-text question.
//!
//! A worker of an open task (working, in review or merged) stops only by one of three ways out: it is done (the `done`
//! tool, or the close a `report done` runs at this stop), an ask of it waits on the user now, or something will wake it: a
//! live `headwork wait`, or a cause of the wait group of the quiet-worker table (`crate::quiet`), which the tick reads too.
//! Review parts and `keep` tasks are exempt, and so are the desk and the console, which are no workers
//! (`docs/decisions/2026-12-24-stop-gate-reads-the-quiet-table.md`).

use super::Decision;
use crate::kanban::is_standing;
use crate::quiet::{Group, StuckCause};
use crate::wait::WaitTarget;
use crate::wake::StalledPart;
use crate::{MergeMode, Role, RuleId, TaskState};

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
    /// Since the last prompt the session asked the user with `AskUserQuestion`, answered or not. The review and pull
    /// request comment rules read it; `stop-unfinished` reads [`StopFacts::ask_open`].
    pub asked: bool,
    /// An ask of the session or its task waits on the user now: open or pending in the store.
    pub ask_open: bool,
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
    /// The task is a review part (kind `review`): `review-unfinished` holds it, not `stop-unfinished`.
    pub review_part: bool,
    /// Why the session would sit quiet after this stop, as the tick judges it.
    pub cause: &'a StuckCause,
    /// The task has a part that will wake it (`crate::wake`).
    pub live_part: bool,
    /// Whether the task merges its pull request by itself.
    pub merge: MergeMode,
    /// Background work of the session will invoke it again: a background `Bash`, `Monitor`, `Agent` or `Workflow` it
    /// started since the session began whose final notification has not come and that no `TaskStop` ended, or a shell
    /// `claude` runs for it.
    pub background_live: bool,
    /// The open part of the lead that will not wake it, named in the refusal (`crate::wake`).
    pub stalled_part: Option<&'a StalledPart>,
    /// The task is a lead whose user asked for a review that it has not started with `review_start`.
    pub review_requested: bool,
    /// The task is a reviewer lead whose review has a ready node and a free parallel slot, or a resolution waiting on its
    /// verdict. It does not hold a lead that waits on its background subagents (`background_live`).
    pub reviewer_busy: bool,
    /// The first thing the task waits on that no live `headwork wait` watches: an open pull request, else the open
    /// review it leads, else its running job.
    pub waiting_on: Option<WaitTarget<'a>>,
    /// A pull request of the task has merged: the store records one merged, or the git host says a pull request the
    /// store still has open is.
    pub merged_pr: bool,
    /// Some `headwork wait` of the task is registered and its process still runs, whatever it waits on: a way out of
    /// `stop-unfinished` even when it watches another target than [`StopFacts::waiting_on`].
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
/// It does when the task is working with no open ask, job, part, background work or wait left and the stop would otherwise
/// be allowed; the stop hook then runs the checked close of the `done` tool.
#[must_use]
pub fn closes_on_stop(facts: &StopFacts<'_>) -> bool {
    facts.role == Role::Worker
        && !facts.keep
        && facts.task == Some(TaskState::Working)
        && facts.reported_done
        && facts.close_refusal.is_none()
        && !facts.ask_open
        && !runs_something(facts)
        && !facts.live_part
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
    if facts.reviewer_busy && !facts.asked && !facts.background_live {
        return Decision::deny(
            RuleId::ReviewUnfinished,
            "your review has nodes ready or answers to re-check: call `review_next` or `review_verdict` before you stop",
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
    if !stops_unfinished(facts) {
        return Decision::Allow;
    }
    if facts.waiting_on.is_none()
        && (facts.merged_pr || matches!(facts.task, Some(TaskState::Merged)))
    {
        return Decision::deny(
            RuleId::StopMergedNotDone,
            facts.stalled_part.map_or_else(
                || {
                    "your pull request merged and nothing is left open: call the headwork `done` tool to close the task \
                     before you stop"
                        .to_owned()
                },
                |part| {
                    format!(
                        "your pull request merged and a part is still open, so `done` is refused until it is closed. \
                         {part}."
                    )
                },
            ),
        );
    }
    refuse_unfinished(facts)
}

/// The `stop-unfinished` refusal: the cause's line, the ways out, the target nothing watches and a part that will not wake.
fn refuse_unfinished(facts: &StopFacts<'_>) -> Decision {
    let leave_open = if matches!(facts.waiting_on, Some(WaitTarget::Pr { .. })) {
        " To leave the pull request open: `item_block` (reason event), then `done` with outcome partial."
    } else {
        ""
    };
    let hint = facts.waiting_on.map_or_else(String::new, |target| {
        format!(
            " You are waiting on {} and nothing will wake you: run {} with run_in_background.",
            target.thing(),
            target.command()
        )
    });
    let part = facts
        .stalled_part
        .filter(|_| !matches!(facts.cause, StuckCause::PartQuiet(_)))
        .map_or_else(String::new, |part| format!(" {part}."));
    let hint_says_it = matches!(facts.waiting_on, Some(WaitTarget::Pr { .. }))
        && matches!(
            facts.cause,
            StuckCause::PrOpen(_) | StuckCause::PrMerged(_) | StuckCause::ReviewFinished(_)
        );
    let line = facts
        .cause
        .line(facts.keep, facts.merge)
        .filter(|_| !hint_says_it)
        .map_or_else(String::new, |line| {
            format!("{} ", line.strip_prefix("headwork: ").unwrap_or(&line))
        });
    Decision::deny(
        RuleId::StopUnfinished,
        format!(
            "{line}Nothing will wake you and no ask is open, so nobody will hear of this task: carry on, ask \
             (AskUserQuestion, or `await_input` for free text), start `headwork wait` in the background, or call \
             `done`.{leave_open}{hint}{part}"
        ),
    )
}

/// Whether something will wake the session: a live `headwork wait` of any target, or a cause the quiet-worker table puts
/// in the wait group.
const fn runs_something(facts: &StopFacts<'_>) -> bool {
    facts.wait_running || matches!(facts.cause.group_beside(facts.live_part), Group::Wait)
}

/// Whether the stop is a worker's of an open task that takes none of the three ways out: done, an ask open now, or
/// something running.
#[must_use]
pub const fn stops_unfinished(facts: &StopFacts<'_>) -> bool {
    let covered = matches!(facts.role, Role::Worker)
        && !facts.review_part
        && match facts.task {
            Some(state @ (TaskState::Working | TaskState::InReview | TaskState::Merged)) => {
                !is_standing(facts.keep, state)
            }
            Some(_) | None => false,
        };
    let done = facts.reported_done && matches!(facts.task, Some(TaskState::Working));
    covered && !done && !facts.ask_open && !runs_something(facts)
}
