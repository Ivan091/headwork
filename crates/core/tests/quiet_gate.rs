//! The `Stop` gate and the tick stage `quiet` read one table: every cause goes through both.

use headwork_core::guard::Decision;
use headwork_core::guard::stop::{StopFacts, check_stop};
use headwork_core::quiet::{Group, LINE_AFTER_S, QuietWorker, Step, StuckCause, next_step};
use headwork_core::{MergeMode, Role, TaskState};

const fn stop_facts(
    cause: &StuckCause,
    state: TaskState,
    keep: bool,
    live_part: bool,
) -> StopFacts<'_> {
    StopFacts {
        role: Role::Worker,
        task: Some(state),
        blocked_in_row: 0,
        asked: false,
        ask_open: false,
        reported: false,
        reported_done: false,
        close_refusal: None,
        keep,
        review_part: false,
        cause,
        live_part,
        merge: MergeMode::Auto,
        background_live: false,
        stalled_part: None,
        review_requested: false,
        reviewer_busy: false,
        waiting_on: None,
        merged_pr: false,
        wait_running: false,
        new_comments: None,
        unanswered_comments: 0,
        last_message: None,
    }
}

const fn quiet_worker(
    cause: &StuckCause,
    state: TaskState,
    keep: bool,
    live_part: bool,
) -> QuietWorker<'_> {
    QuietWorker {
        cause,
        stalled_s: LINE_AFTER_S,
        line_typed: false,
        told_ago_s: None,
        can_type: true,
        state,
        keep,
        part: false,
        live_part,
    }
}

#[test]
fn the_gate_never_lets_a_worker_stop_for_a_cause_the_tick_would_nudge() {
    let mut nudged = 0_u32;
    for cause in StuckCause::rows() {
        for state in [TaskState::Working, TaskState::InReview, TaskState::Merged] {
            for live_part in [false, true] {
                let at = format!(
                    "{} in {state} beside a live part: {live_part}",
                    cause.word()
                );
                let allowed =
                    check_stop(&stop_facts(&cause, state, false, live_part)) == Decision::Allow;
                let step = next_step(&quiet_worker(&cause, state, false, live_part));
                if step == Some(Step::Nudge) {
                    nudged += 1;
                    assert!(!allowed, "the tick nudges, so the gate refuses: {at}");
                }
                assert_eq!(
                    allowed,
                    cause.group_beside(live_part) == Group::Wait,
                    "the group decides: {at}"
                );
                assert_eq!(
                    check_stop(&stop_facts(&cause, state, true, live_part)),
                    Decision::Allow,
                    "a keep task is exempt at the gate, whatever the tick does: {at}"
                );
            }
        }
    }
    assert!(nudged > 20, "the table was walked: {nudged}");
}
