//! The night runner (`docs/decisions/2026-11-29-night-list.md`).
//!
//! While night is on it starts the backlog items the user flagged with `night_ok`, in id order, while fewer than
//! `[night] max_running` flagged items are in progress.
//!
//! A start is the user's `backlog start` without that call's own pump: an epic moves to `in_progress` and its runner takes
//! over, a plain item spawns from its stored plan. A start that fails clears the item's flag, so it is tried once.

use anyhow::Result;
use headwork_core::backlog::{BacklogItem, ItemKind, ItemStatus, Target, block_note_from_error};
use headwork_core::night::{NightSwitch, night_active};
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{NightState, Store};
use serde::Serialize;

use super::backlog::{move_item, planned_item_project, spawn_planned};
use super::spawn::Pumped;
use crate::ops::Env;

/// The event of an item the night runner started (`item`, `task`: the spawned task, none for an epic).
pub const EVENT_NIGHT_STARTED: &str = "night-started";

/// The event of an item the night runner could not start, whose flag it cleared (`item`, `error`).
pub const EVENT_NIGHT_START_FAILED: &str = "night-start-failed";

/// The event of a pass that failed on the store (`error`).
pub const EVENT_NIGHT_ERROR: &str = "night-error";

/// Starts the flagged items that are ready while night is on and returns the queue lines of the spawns. Does nothing
/// unless the machine is in `normal` mode; never fails the pump.
pub fn run(store: &mut Store, env: &Env<'_>) -> Vec<Pumped> {
    let mut out = Vec::new();
    if let Err(error) = pass(store, env, &mut out) {
        drop(store.append_event(
            env.actor,
            None,
            None,
            EVENT_NIGHT_ERROR,
            &serde_json::json!({ "error": block_note_from_error(&format!("{error:#}")) }),
        ));
    }
    out
}

fn pass(store: &mut Store, env: &Env<'_>, out: &mut Vec<Pumped>) -> Result<()> {
    if store.machine_mode()? != MachineMode::Normal {
        return Ok(());
    }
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
    let running = store.night_running()?;
    let mut room = (night.max_running != 0).then(|| night.max_running.saturating_sub(running));
    for item in store.night_candidates()? {
        if room == Some(0) {
            break;
        }
        if !ready(store, env, &item)? {
            continue;
        }
        match start(store, env, &item) {
            Ok((task, pumped)) => {
                out.extend(pumped);
                store.append_event(
                    env.actor,
                    None,
                    None,
                    EVENT_NIGHT_STARTED,
                    &serde_json::json!({ "item": item.id, "task": task }),
                )?;
                room = room.map(|room| room.saturating_sub(1));
            }
            Err(error) => {
                store.clear_night_ok(item.id, env.actor)?;
                store.append_event(
                    env.actor,
                    None,
                    None,
                    EVENT_NIGHT_START_FAILED,
                    &serde_json::json!({
                        "item": item.id,
                        "error": block_note_from_error(&format!("{error:#}")),
                    }),
                )?;
            }
        }
    }
    Ok(())
}

fn ready(store: &Store, env: &Env<'_>, item: &BacklogItem) -> Result<bool> {
    if planned_item_project(env.config, &item.draft.project).is_err()
        || !store.item_analyzed(item.id)?
    {
        return Ok(false);
    }
    Ok(item.draft.status.kind() == ItemStatus::Backlog || store.analysis_blocked(item.id)?)
}

fn start(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
) -> Result<(Option<String>, Vec<Pumped>)> {
    let reviewed = item.draft.status.kind() == ItemStatus::Blocked;
    if reviewed {
        move_item(store, env, None, item.id, Target::Unblock, None)?;
    }
    if item.kind == ItemKind::Epic {
        if !reviewed {
            move_item(store, env, None, item.id, Target::InProgress, None)?;
        }
        return Ok((None, Vec::new()));
    }
    let current = store.backlog_item(item.id)?;
    let started = spawn_planned(store, env, &current)?;
    Ok((Some(started.task), started.queue))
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
