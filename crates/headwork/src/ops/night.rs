//! The night runner (`docs/decisions/2026-11-29-night-list.md`).
//!
//! While night is on it starts the backlog items the user flagged with `night_ok`, in id order, while fewer than
//! `[night] max_running` flagged items are in progress and `[watch] many_sessions` leaves room. It always acts as headwork,
//! whoever ran the pump.
//!
//! Each start is a claim ([`Store::claim_night_item`]: the item moves to in progress, approved out of its analysis review
//! when it was there), then for a plain item the start of [`start_item`] (its task from its stored plan, linked to it); an
//! epic's runner takes over in the same pump. A start that fails after the claim blocks the item `task_lost` with the
//! error as its note, so it shows in the "Needs you" digest and the dashboard's Retry takes it; the flag stays. A claim
//! no task took within ten minutes is blocked the same way at the start of the next pass.

use anyhow::{Result, anyhow};
use headwork_core::backlog::{
    BacklogActor, BacklogItem, BlockReason, ItemKind, ItemStatus, Target, block_note_from_error,
    item_slug,
};
use headwork_core::night::{NightSwitch, night_active};
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{BacklogMove, NightClaim, NightState, Store, TaskId};
use serde::Serialize;

use super::backlog::{export_after, planned_item_project, planned_item_request, start_item};
use super::spawn::Pumped;
use crate::ops::Env;

/// The event of an item the night runner started (`item`, `task`: the spawned task, none for an epic).
pub const EVENT_NIGHT_STARTED: &str = "night-started";

/// The event of an item the night runner claimed and could not start, now blocked `task_lost` (`item`, `error`).
pub const EVENT_NIGHT_START_FAILED: &str = "night-start-failed";

pub use headwork_store::{EVENT_NIGHT_ERROR, EVENT_NIGHT_OK};

/// The grace a claim gets before the next pass settles it: a spawn takes seconds, so a claim older than this was cut off
/// (a crash, a killed tick, a failed link).
const CLAIM_GRACE_S: u32 = 600;

/// The note of a claim no task took.
const NEVER_LINKED: &str = "claimed but never linked";

/// Starts the flagged items that are ready while night is on and returns the queue lines of the spawns.
///
/// Does nothing unless the machine is in `normal` mode; acts as headwork ([`Actor::Tick`]) whoever ran the pump; never
/// fails the pump.
pub fn run(store: &mut Store, env: &Env<'_>) -> Vec<Pumped> {
    let env = Env {
        actor: Actor::Tick,
        ..*env
    };
    let mut out = Vec::new();
    let mut failed = false;
    if let Err(error) = pass(store, &env, &mut out, &mut failed) {
        log_error(store, &env, &format!("{error:#}"), &mut failed);
    }
    if !failed && store.night_failing().ok().flatten().is_some() {
        drop(store.append_event(
            env.actor,
            None,
            None,
            EVENT_NIGHT_OK,
            &serde_json::json!({}),
        ));
    }
    out
}

/// Logs `night-error` unless the same error was logged since the last error-free pass; marks the pass `failed` either way.
fn log_error(store: &Store, env: &Env<'_>, error: &str, failed: &mut bool) {
    *failed = true;
    let error = block_note_from_error(error);
    if store.night_error_logged(&error).unwrap_or(false) {
        return;
    }
    drop(store.append_event(
        env.actor,
        None,
        None,
        EVENT_NIGHT_ERROR,
        &serde_json::json!({ "error": error }),
    ));
}

fn pass(store: &mut Store, env: &Env<'_>, out: &mut Vec<Pumped>, failed: &mut bool) -> Result<()> {
    if store.machine_mode()? != MachineMode::Normal {
        return Ok(());
    }
    reconcile(store, env, failed)?;
    let night = &env.config.night;
    let switch = store.night_switch()?.map(|state| state.mode);
    if !night_active(
        store.local_hour()?,
        night.from_hour,
        night.until_hour,
        switch,
    ) {
        return Ok(());
    }
    let limit = env.config.watch.many_sessions;
    let live = store.live_session_pids()?.len();
    let mut room = (limit != 0).then(|| {
        usize::try_from(limit)
            .unwrap_or(usize::MAX)
            .saturating_sub(live)
    });
    for item in store.night_candidates()? {
        if room == Some(0) {
            break;
        }
        if !ready(store, env, &item)? {
            continue;
        }
        let NightClaim::Claimed(claimed) =
            store.claim_night_item(item.id, night.max_running, env.actor)?
        else {
            continue;
        };
        match begin(store, env, &claimed) {
            Ok(task) => {
                if task.is_some()
                    && let Some(left) = room.as_mut()
                {
                    *left = left.saturating_sub(1);
                }
                let name = task.as_ref().map(|(name, _)| name.as_str());
                if let Err(error) = store.append_event(
                    env.actor,
                    None,
                    None,
                    EVENT_NIGHT_STARTED,
                    &serde_json::json!({ "item": item.id, "task": name }),
                ) {
                    log_error(store, env, &format!("{error:#}"), failed);
                }
                if let Some((_, pumped)) = task {
                    out.extend(pumped);
                }
            }
            Err(error) => fail(store, env, item.id, &format!("{error:#}"), failed),
        }
    }
    Ok(())
}

/// Whether a candidate is worth a claim: its project is one headwork runs, it was analyzed, it is in the backlog or
/// blocked by its analysis, and a plain item's stored plan makes a task request. The claim checks the item again.
fn ready(store: &Store, env: &Env<'_>, item: &BacklogItem) -> Result<bool> {
    if planned_item_project(env.config, &item.draft.project).is_err()
        || !store.item_analyzed(item.id)?
    {
        return Ok(false);
    }
    if item.draft.status.kind() != ItemStatus::Backlog && !store.analysis_blocked(item.id)? {
        return Ok(false);
    }
    if item.kind == ItemKind::Epic {
        return Ok(true);
    }
    let plan = store.backlog_plan(item.id)?;
    Ok(planned_item_request(store, env, item, &plan).is_ok())
}

/// Starts claimed item `item`: nothing more for an epic (its runner takes over), the task of a plain item. Returns the
/// task's name and its queue lines; a task that runs without the link is a failure.
fn begin(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
) -> Result<Option<(String, Vec<Pumped>)>> {
    if item.kind == ItemKind::Epic {
        drop(export_after(store, env));
        return Ok(None);
    }
    let started = start_item(store, env, item.id)?
        .spawned
        .ok_or_else(|| anyhow!("the start of #{} spawned no task", item.id))?;
    if let Some(why) = started.unlinked {
        return Err(anyhow!(why));
    }
    Ok(Some((started.task, started.queue)))
}

/// Blocks claimed item `id` `task_lost` with `error` as its note and logs `night-start-failed`; a write that fails is
/// logged as `night-error` with the start's error, never in its place.
fn fail(store: &mut Store, env: &Env<'_>, id: i64, error: &str, failed: &mut bool) {
    let note = block_note_from_error(error);
    if let Err(blocked) = lost(store, env, id, &note) {
        log_error(
            store,
            env,
            &format!("blocking #{id} failed: {blocked:#} (after its start failed: {note})"),
            failed,
        );
    }
    if let Err(logged) = store.append_event(
        env.actor,
        None,
        None,
        EVENT_NIGHT_START_FAILED,
        &serde_json::json!({ "item": id, "error": note }),
    ) {
        log_error(
            store,
            env,
            &format!("{logged:#} (after the start of #{id} failed: {note})"),
            failed,
        );
    }
    drop(export_after(store, env));
}

fn lost(store: &mut Store, env: &Env<'_>, id: i64, note: &str) -> Result<()> {
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some(block_note_from_error(note)),
        },
        BacklogActor::Headwork,
        env.actor,
        true,
    );
    store.move_backlog_item(id, &block)?;
    Ok(())
}

/// Settles each flagged item the runner claimed over [`CLAIM_GRACE_S`] ago that no task holds: linked to the live task
/// named for it (its item slug, or that slug with a number), else blocked `task_lost` as [`NEVER_LINKED`]. A move that
/// fails is logged and the next item is settled.
fn reconcile(store: &mut Store, env: &Env<'_>, failed: &mut bool) -> Result<()> {
    let stale = store.stale_night_claims(CLAIM_GRACE_S)?;
    for id in &stale {
        if let Err(error) = relink_or_lose(store, env, *id) {
            log_error(
                store,
                env,
                &format!("settling the claim of #{id} failed: {error:#}"),
                failed,
            );
        }
    }
    if !stale.is_empty() {
        drop(export_after(store, env));
    }
    Ok(())
}

fn relink_or_lose(store: &mut Store, env: &Env<'_>, id: i64) -> Result<()> {
    let item = store.backlog_item(id)?;
    let base = item_slug(id, &item.draft.text);
    match store.live_task_runner_named(&item.draft.project, &base)? {
        Some(task) => link(store, env, id, task),
        None => lost(store, env, id, NEVER_LINKED),
    }
}

fn link(store: &mut Store, env: &Env<'_>, id: i64, task: TaskId) -> Result<()> {
    let link = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::Headwork, env.actor, true)
    };
    store.move_backlog_item(id, &link)?;
    Ok(())
}

/// The event of `headwork night on|off` (`mode`, `until`).
pub const EVENT_NIGHT_SWITCH: &str = "night-switch";

/// Whether night is on, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NightStatus {
    /// Whether the runner starts items now.
    pub active: bool,
    /// `switch` when a switch in force decides, else `window`.
    pub by: &'static str,
    /// The switch in force.
    pub switch: Option<NightState>,
    /// The local hour the answer is for.
    pub local_hour: u8,
    /// The window's first hour.
    pub from_hour: u8,
    /// The window's last hour, exclusive.
    pub until_hour: u8,
}

impl NightStatus {
    /// The status as the CLI prints it.
    #[must_use]
    pub fn text(&self) -> String {
        let state = if self.active {
            "night is on"
        } else {
            "night is off"
        };
        match &self.switch {
            Some(held) => format!(
                "{state}: switched {} until {} (UTC)\n",
                held.mode.as_str(),
                held.until
            ),
            None if self.from_hour == self.until_hour => {
                format!("{state}: the window is off (from_hour = until_hour)\n")
            }
            None => format!(
                "{state}: the window is {:02}:00 to {:02}:00, it is {:02}:00 local\n",
                self.from_hour, self.until_hour, self.local_hour
            ),
        }
    }
}

/// Reads whether night is on.
///
/// # Errors
///
/// Fails when the store fails.
pub fn status(store: &Store, config: &Config) -> Result<NightStatus> {
    let switch = store.night_switch()?;
    let local_hour = store.local_hour()?;
    let night = &config.night;
    Ok(NightStatus {
        active: night_active(
            local_hour,
            night.from_hour,
            night.until_hour,
            switch.as_ref().map(|held| held.mode),
        ),
        by: if switch.is_some() { "switch" } else { "window" },
        switch,
        local_hour,
        from_hour: night.from_hour,
        until_hour: night.until_hour,
    })
}

/// Holds night `mode` until the next `[night] until_hour`, logs `night-switch` and returns the new status.
///
/// # Errors
///
/// Fails when the store fails.
pub fn set(store: &Store, config: &Config, actor: Actor, mode: NightSwitch) -> Result<NightStatus> {
    let held = store.set_night_switch(mode, config.night.until_hour)?;
    store.append_event(
        actor,
        None,
        None,
        EVENT_NIGHT_SWITCH,
        &serde_json::json!({ "mode": mode.as_str(), "until": held.until }),
    )?;
    status(store, config)
}
