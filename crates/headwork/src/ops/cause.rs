//! The facts of `headwork_core::quiet::StuckFacts` read from the store, for the `Stop` gate and the tick stage `quiet`, so
//! parts, jobs, background work and reviews are judged once (`docs/decisions/2026-12-24-stop-gate-reads-the-quiet-table.md`).

use anyhow::Result;
use headwork_core::quiet::{ReviewView, StuckFacts};
use headwork_core::reap::Proc;
use headwork_core::slots::WaitFacts;
use headwork_core::{PullState, ReviewState};
use headwork_store::{RecordedPr, Store, Task};

use super::wake;

/// What the caller settled before the facts are read.
#[derive(Debug, Clone, Copy)]
pub(super) struct Seen<'a> {
    /// The session's jobs and parts, from [`super::waiting::stored_busy_facts`] or [`super::waiting::busy_facts`].
    pub(super) busy: WaitFacts,
    /// Background work or a shell of the session runs, as the caller counts an unknown `claude`.
    pub(super) background_wait: bool,
    /// The pull requests the git host says merged while the store still has them open; they count as merged.
    pub(super) host_merged: &'a [i64],
}

/// The state of a recorded pull request, merged when the host says so before the store does.
fn state_of<'a>(pr: &'a RecordedPr, host_merged: &[i64]) -> &'a str {
    if host_merged.contains(&pr.number) {
        PullState::Merged.as_str()
    } else {
        pr.state.as_str()
    }
}

/// The facts of one quiet or stopping session of `task`; `procs` is read only for a part that has been quiet.
///
/// # Errors
///
/// Fails when the store fails.
pub(super) fn stuck_facts(
    store: &Store,
    task: &Task,
    session: &str,
    seen: Seen<'_>,
    procs: &dyn Fn() -> Vec<Proc>,
) -> Result<StuckFacts> {
    let id = task.id;
    let prs = store.recorded_prs(id)?;
    let last = |state: PullState| {
        prs.iter()
            .rev()
            .find(|pr| state_of(pr, seen.host_merged) == state.as_str())
    };
    let merged_pr = last(PullState::Merged).map(|pr| pr.number);
    let open_row = last(PullState::Open);
    let open_pr = open_row.map(|pr| pr.number);
    let lead_merged = merged_pr.is_some() && open_pr.is_none();
    let parts = wake::lead_parts(store, task, lead_merged, procs)?;
    let review = match store.open_review_of_part(id)? {
        Some(review) => Some((review, true)),
        None => store.reviews_of(id)?.pop().map(|review| (review, false)),
    }
    .map(|(review, as_reviewer)| ReviewView {
        id: review.id,
        state: review.state,
        has_part: review.part_id.is_some(),
        as_reviewer,
    });
    let review = match review {
        Some(view)
            if task.keep
                && task.loop_spec.is_some()
                && is_result(view)
                && !store.review_in_open_cycle(id, view.id)? =>
        {
            None
        }
        other => other,
    };
    Ok(StuckFacts {
        open_ask: store.open_ask_for_task(id)?,
        own_job: seen.busy.running_job,
        background_wait: seen.background_wait,
        live_part: parts.wakes,
        stalled_part: parts.stalled,
        review,
        merged_pr,
        open_pr,
        open_pr_checks: open_row.and_then(|pr| pr.checks_state),
        open_pr_mergeable: open_row.and_then(|pr| pr.mergeable),
        waits_on: store
            .waiting_dependency(task)?
            .map(|dependency| dependency.name.to_string()),
        ended_job: store.job_ended_while_quiet(id, session)?,
        merged_dependency: store
            .dependency_merged_while_quiet(id, session)?
            .map(|dependency| store.task(dependency).map(|task| task.name.to_string()))
            .transpose()?,
        loop_turn: None,
    })
}

/// Whether the review is over, so that its lead reads a result: a loop takes one only from its open cycle.
const fn is_result(review: ReviewView) -> bool {
    !review.as_reviewer && matches!(review.state, ReviewState::Done | ReviewState::Failed)
}
