//! The analysis runner (`docs/backlog.md`, section 17a; `docs/decisions/2026-12-08-analysis-runner.md`).
//!
//! At any hour it starts an analyzer, as `backlog analyze` does, for the ideas nobody has worked on yet, in the backlog's
//! order, while fewer than `[dispatch] max_analyzers` (default 1; 0 turns it off) analyzers hold a slot and
//! `[watch] many_sessions` leaves room. The analyzer's grill asks the user Go, Park or Drop, so nothing past the analysis
//! starts without the user's word. It always acts as headwork, whoever ran the pump, and only while the machine is in
//! `normal` mode.
//!
//! An idea is an item that is top-level, an agent's, in `backlog` (so not paused, blocked or waiting on a dependency),
//! past its `not_before`, every dependency done, in a project headwork runs, and never worked on: no task was ever linked
//! to it and no analysis of it was ever logged ([`Store::analysis_candidates`]). An item gets at most one automatic
//! analysis: a grill Park, an analyzer that ended without a pick, a Start now or a task that ran all take it out for
//! good, and only the user's own `backlog analyze` brings it back.
//!
//! Each start is a claim first ([`Store::claim_analysis`]), which holds the slot until the analyzer is linked, so two pumps
//! never start more than the cap. A start refused after its claim keeps the slot for
//! [`ANALYSIS_CLAIM_HOLD_S`](headwork_store::ANALYSIS_CLAIM_HOLD_S) seconds, so a failing start is tried again at most that
//! often; its error is logged once as `analysis-runner-error`.

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_core::backlog::{BacklogItem, block_note_from_error};
use headwork_core::{Actor, MachineMode};
use headwork_store::{AnalysisClaim, EVENT_ANALYSIS_RUNNER_ERROR, EVENT_ANALYSIS_RUNNER_OK, Store};

use super::backlog::{analyze, planned_item_project};
use super::spawn::Pumped;
use crate::ops::Env;

/// The event of an analyzer the analysis runner started (`item`, `task`).
pub const EVENT_ANALYSIS_STARTED: &str = "analysis-started";

/// Starts analyzers for ideas never worked on, up to the caps, and returns the queue lines of the spawns.
///
/// Does nothing unless the machine is in `normal` mode and `[dispatch] max_analyzers` is above 0; acts as headwork
/// ([`Actor::Tick`]) whoever ran the pump; never fails the pump. Only a pass that reached the candidates and logged no error
/// ends a failing streak with `analysis-runner-ok`.
pub fn run(store: &mut Store, env: &Env<'_>, git: &dyn GitHost) -> Vec<Pumped> {
    let env = Env {
        actor: Actor::Tick,
        ..*env
    };
    let mut out = Vec::new();
    let mut failed = false;
    let full = match pass(store, &env, git, &mut out, &mut failed) {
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

/// One pass; returns whether it reached the candidates (the machine is normal and the runner is on).
fn pass(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<bool> {
    let max = env.config.dispatch.max_analyzers;
    if max == 0 || store.machine_mode()? != MachineMode::Normal {
        return Ok(false);
    }
    let limit = env.config.watch.many_sessions;
    let live = store.live_session_pids()?.len();
    let room = usize::try_from(limit)
        .unwrap_or(usize::MAX)
        .saturating_sub(live);
    if limit != 0 && room == 0 {
        return Ok(true);
    }
    let mut started = 0_usize;
    for item in store.analysis_candidates()? {
        if limit != 0 && started >= room {
            break;
        }
        if store.analyzers_holding()? >= max {
            break;
        }
        match candidate(store, env, git, &item) {
            Ok(Some(queue)) => {
                started += 1;
                out.extend(queue);
            }
            Ok(None) => {}
            Err(error) => {
                log_error(
                    store,
                    env,
                    &format!("the analysis of #{} did not start: {error:#}", item.id),
                    failed,
                );
                break;
            }
        }
    }
    Ok(true)
}

/// Claims a slot for idea `item` and starts its analyzer; returns the queue lines, or `None` when the item is not one to
/// analyze here (a project headwork does not run) or the claim skipped it.
fn candidate(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    item: &BacklogItem,
) -> Result<Option<Vec<Pumped>>> {
    if planned_item_project(env.config, &item.draft.project).is_err() {
        return Ok(None);
    }
    let AnalysisClaim::Claimed =
        store.claim_analysis(item.id, env.config.dispatch.max_analyzers, env.actor)?
    else {
        return Ok(None);
    };
    let result = analyze(store, env, git, &[item.id], None)?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no analyze result for #{}", item.id))?;
    let Some(spawned) = result.spawned else {
        anyhow::bail!(
            "{}",
            result
                .refused
                .unwrap_or_else(|| "refused with no reason".to_owned())
        );
    };
    store.append_event(
        env.actor,
        None,
        None,
        EVENT_ANALYSIS_STARTED,
        &serde_json::json!({ "item": item.id, "task": spawned.task }),
    )?;
    Ok(Some(spawned.queue))
}
