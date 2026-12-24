//! The facts of `headwork_core::wake` read from the store and the process list, for the `Stop` gate and the tick.

use anyhow::Result;
use headwork_core::SessionState;
use headwork_core::TaskState;
use headwork_core::ladder::QUIET_NUDGE_S;
use headwork_core::reap::Proc;
use headwork_core::wake::{LeadParts, PartFacts, part_wakes};
use headwork_store::{Store, Task};

/// The parts that can wake `task`: every part of a lead that is not closed, or the reviewer part of a part's own review.
///
/// `pr_merged` says a pull request of the task merged and none is left open, which the task's state may not show yet.
/// `procs` is read only for a part whose session had no hook event for [`QUIET_NUDGE_S`].
///
/// # Errors
///
/// Fails when the store fails.
pub(super) fn lead_parts(
    store: &Store,
    task: &Task,
    pr_merged: bool,
    procs: &dyn Fn() -> Vec<Proc>,
) -> Result<LeadParts> {
    let lead = task.shape.is_lead();
    if !lead && !super::review::reviewable(task) {
        return Ok(LeadParts::default());
    }
    let review = store
        .open_review(task.id)?
        .filter(|review| review.task_id == task.id);
    let ids = if lead {
        store.parts(task.id)?
    } else {
        review.iter().filter_map(|review| review.part_id).collect()
    };
    let merged = pr_merged || task.state == TaskState::Merged;
    let mut parts = Vec::new();
    for id in ids {
        let part = store.task(id)?;
        if part.state == TaskState::Closed {
            continue;
        }
        let mut facts = PartFacts {
            state: part.state,
            review: review
                .as_ref()
                .filter(|review| review.part_id == Some(id))
                .map(|review| (review.id, review.state)),
            quiet: false,
        };
        if part_wakes(&facts, merged).is_ok() {
            facts.quiet = quiet(store, &part, procs)?;
        }
        parts.push((part.name.to_string(), facts));
    }
    Ok(LeadParts::of(parts, merged))
}

/// Whether the part's live session had no hook event for [`QUIET_NUDGE_S`], no ask of it is open, it waits on no dialog
/// and runs nothing; a `claude` of unknown pid counts as running.
fn quiet(store: &Store, part: &Task, procs: &dyn Fn() -> Vec<Proc>) -> Result<bool> {
    let Some(session) = store.session_of(part.id)? else {
        return Ok(false);
    };
    let old = session.state == SessionState::Live
        && store
            .session_clock(&session.id)?
            .idle_age_s
            .is_some_and(|idle| idle >= QUIET_NUDGE_S);
    if !old
        || session.claude_pid.is_none()
        || store.ask_open(&session.id, Some(part.id))?
        || store.session_waiting_marked(&session.id)?
    {
        return Ok(false);
    }
    let busy = super::waiting::busy_facts(store, part.id, &session.id, session.claude_pid, procs)?;
    Ok(!busy.running_job && !busy.background_work && !busy.shell_running)
}
