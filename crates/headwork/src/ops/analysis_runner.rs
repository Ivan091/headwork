//! The analysis runner (`docs/backlog.md`, section 17a; `docs/decisions/2026-12-08-analysis-runner.md`).
//!
//! At any hour it starts an analyzer, as `backlog analyze` does, for the ideas nobody has worked on yet, in the backlog's
//! order, every one of them at once while `[watch] many_sessions` leaves room beside the live sessions and the queued tasks;
//! the board's column limits do not hold it back. The analyzer's grill asks the user Go, Park or Drop, so nothing past the
//! analysis starts without the user's word. It always acts as headwork, whoever ran the pump, and only while the machine is
//! in `normal` mode, so a dispatch pause stops it.
//!
//! An idea is an item that is top-level, an agent's, in `backlog` (so not paused, blocked or waiting on a dependency),
//! past its `not_before`, every dependency done, in a project headwork runs, and never worked on: no task was ever linked
//! to it and no analysis of it was ever logged ([`Store::analysis_candidates`]). An item gets at most one automatic
//! analysis: a grill Park, an analyzer that ended without a pick, a Start now or a task that ran all take it out for
//! good, and only the user's own `backlog analyze` brings it back.
//!
//! Each start is a claim first ([`Store::claim_analysis`]), so two pumps never start one idea twice; a start that lost its
//! item to a live task that way is left without an error. A start refused after its claim is recorded
//! ([`Store::analysis_start_failed`]): that idea waits
//! [`ANALYSIS_RETRY_AFTER_S`](headwork_store::ANALYSIS_RETRY_AFTER_S) seconds, and the pass goes on with the next
//! idea, so one idea that cannot start never holds up the others. Its error is logged once as
//! `analysis-runner-error`; `analysis-runner-ok` follows only a pass that tried every idea, with none waiting out a failed start.
//! An analyzer whose folder cannot be made has a task, which failed: its idea is blocked `task_lost` for the user, and no other idea
//! of the project starts for the same hour, unless an analyzer of the project starts meanwhile.

use std::collections::BTreeSet;

use anyhow::Result;
use headwork_core::Actor;
use headwork_core::backlog::{BacklogItem, block_note_from_error};
use headwork_core::config::Config;
use headwork_store::{AnalysisClaim, EVENT_ANALYSIS_RUNNER_ERROR, EVENT_ANALYSIS_RUNNER_OK, Store};

use super::backlog::{FailedAtLaunch, Started, analyze_one, has_live_task, planned_item_project};
use super::spawn::Pumped;
use crate::ops::Env;

/// The event of an analyzer the analysis runner started (`item`, `task`).
pub const EVENT_ANALYSIS_STARTED: &str = "analysis-started";

/// The runner's queue, which the board's Analyze column shows: every idea of [`Store::analysis_candidates`] in a project
/// headwork runs.
///
/// # Errors
///
/// Returns the store's failure.
pub fn queue(store: &Store, config: &Config) -> Result<BTreeSet<i64>> {
    Ok(store
        .analysis_candidates()?
        .into_iter()
        .filter(|item| planned_item_project(config, &item.draft.project).is_ok())
        .map(|item| item.id)
        .collect())
}

/// Starts analyzers for ideas never worked on, while there is room, and returns the queue lines of the spawns.
///
/// Does nothing unless the machine is in `normal` mode; acts as headwork
/// ([`Actor::Tick`]) whoever ran the pump; never fails the pump. Only a pass that reached the candidates and logged no error
/// ends a failing streak with `analysis-runner-ok`.
pub fn run(store: &mut Store, env: &Env<'_>) -> Vec<Pumped> {
    let env = Env {
        actor: Actor::Tick,
        ..*env
    };
    let mut out = Vec::new();
    let mut failed = false;
    let full = match pass(store, &env, &mut out, &mut failed) {
        Ok(full) => full,
        Err(error) => {
            log_error(store, &env, &format!("{error:#}"), &mut failed);
            false
        }
    };
    if full && !failed && store.analysis_runner_failing().unwrap_or(false) {
        drop(store.append_event(
            env.actor,
            None,
            None,
            EVENT_ANALYSIS_RUNNER_OK,
            &serde_json::json!({}),
        ));
    }
    out
}

/// Logs `analysis-runner-error` unless the same error was logged since the last error-free pass; marks the pass `failed`
/// either way.
fn log_error(store: &Store, env: &Env<'_>, error: &str, failed: &mut bool) {
    *failed = true;
    let error = block_note_from_error(error);
    if store.analysis_runner_error_logged(&error).unwrap_or(false) {
        return;
    }
    drop(store.append_event(
        env.actor,
        None,
        None,
        EVENT_ANALYSIS_RUNNER_ERROR,
        &serde_json::json!({ "error": error }),
    ));
}

/// One pass; returns whether it was a full one: the machine is normal, every idea was tried (no lack of
/// room stopped the pass early) and none waits out a failed start. Only a full pass can tell the runner works again.
fn pass(
    store: &mut Store,
    env: &Env<'_>,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<bool> {
    if !env.config.dispatch.analysis_runner || !super::dispatch::may_dispatch(store)? {
        return Ok(false);
    }
    for item in store.analysis_candidates()? {
        if !has_room(store, env)? {
            return Ok(false);
        }
        match candidate(store, env, &item, failed) {
            Ok(Some(queue)) => out.extend(queue),
            Ok(None) => {}
            Err(error) => log_error(
                store,
                env,
                &format!("the analysis of #{} did not start: {error:#}", item.id),
                failed,
            ),
        }
    }
    Ok(!store.analysis_retry_waiting()?)
}

/// Whether `[watch] many_sessions` leaves room for one more analyzer; 0 sets no limit. A queued task counts beside the live
/// sessions, since it opens one as soon as it can, and both are read before each start, so another pump's starts count too.
fn has_room(store: &Store, env: &Env<'_>) -> Result<bool> {
    let limit = usize::try_from(env.config.watch.many_sessions).unwrap_or(usize::MAX);
    let taken = store.live_session_pids()?.len() + store.queued()?.len();
    Ok(limit == 0 || taken < limit)
}

/// Claims idea `item` and starts its analyzer; returns the queue lines, or `None` when the item is not one to
/// analyze here (a project headwork does not run) or the claim skipped it. A start refused after the claim is recorded
/// ([`Store::analysis_start_failed`]) before its error is returned, so the idea waits out its hour.
fn candidate(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    failed: &mut bool,
) -> Result<Option<Vec<Pumped>>> {
    if planned_item_project(env.config, &item.draft.project).is_err() {
        return Ok(None);
    }
    let AnalysisClaim::Claimed = store.claim_analysis(item.id, env.actor)? else {
        return Ok(None);
    };
    let spawned = match start(store, env, item.id) {
        Ok(spawned) => spawned,
        Err(_) if has_live_task(store, item.id)? => {
            store.release_analysis_claim(item.id, env.actor)?;
            return Ok(None);
        }
        Err(error) => {
            let note = block_note_from_error(&format!("{error:#}"));
            let launched = error.is::<FailedAtLaunch>();
            store.analysis_start_failed(item.id, &note, launched, env.actor)?;
            return Err(error);
        }
    };
    if let Err(error) = store.append_event(
        env.actor,
        None,
        None,
        EVENT_ANALYSIS_STARTED,
        &serde_json::json!({ "item": item.id, "task": spawned.task }),
    ) {
        log_error(
            store,
            env,
            &format!(
                "the analyzer of #{} started, but its event failed: {error:#}",
                item.id
            ),
            failed,
        );
    }
    Ok(Some(spawned.queue))
}

/// Starts the analyzer of item `id` as `backlog analyze` does.
fn start(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Started> {
    analyze_one(store, env, id, (None, false))
}
