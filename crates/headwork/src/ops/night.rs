//! The night runner (`docs/decisions/2026-11-29-night-list.md`).
//!
//! While night is on it starts the backlog items the user flagged with `night_ok`, in id order, while fewer than
//! `[night] max_running` flagged items are in progress and `[watch] many_sessions` leaves room. It always acts as headwork,
//! whoever ran the pump.
//!
//! Each start is a claim ([`Store::claim_night_item`]: the item moves to in progress, approved out of its analysis review
//! when it was there), then for a plain item the start of [`start_item`] (its task from its stored plan, linked to it); an
//! epic's runner takes over in the same pump. A start that fails after the claim (a stored plan that does not parse
//! included) blocks the item `task_lost` with the error as its note, so it shows in the "Needs you" digest and the
//! dashboard's Retry takes it; the flag stays. A task that started but was not linked counts as started. A claim no task
//! took within ten minutes is linked to the live task named for it, else blocked the same way, at the start of the next
//! pass.

use anyhow::{Result, anyhow};
use headwork_adapters::git::GitHost;
use headwork_core::backlog::{
    BacklogActor, BacklogItem, BlockReason, ItemKind, ItemStatus, Target, block_note_from_error,
    item_slug,
};
use headwork_core::night::{NightPhase, NightSwitch, night_active};
use headwork_core::night_candidates::{NightCandidates, night_candidates};
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{
    BacklogFilter, BacklogMove, EVENT_NIGHT_CANDIDATES_PUSHED, NightClaim, NightState, Store,
    TaskId,
};
use serde::Serialize;

use super::backlog::{planned_item_project, start_item};
use super::spawn::Pumped;
use crate::ops::Env;

/// The event of an item the night runner started (`item`, `task`: the spawned task, none for an epic).
///
/// A task whose spawn could not link it adds `unlinked: true`, `linked` (whether the link made again right away took)
/// and `why`.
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
/// fails the pump. Only a pass that reached the candidates and logged no error ends a failing streak with `night-ok`.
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
    if full && !failed && store.night_failing().ok().flatten().is_some() {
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

/// The items that can run tonight and the chains that would stop the night, by the runner's own readiness rule.
///
/// # Errors
///
/// Returns the store's failure.
pub fn tonight(store: &Store, config: &Config) -> Result<NightCandidates> {
    let open = store.backlog_items(&BacklogFilter {
        statuses: ItemStatus::OPEN.to_vec(),
        ..BacklogFilter::default()
    })?;
    let mut analyzed = std::collections::BTreeSet::new();
    for item in &open {
        if store.item_analyzed(item.id)? {
            analyzed.insert(item.id);
        }
    }
    let today = store.backlog_today()?;
    Ok(night_candidates(
        &open,
        &analyzed,
        &|project| planned_item_project(config, project).is_ok(),
        today.as_str(),
    ))
}

/// Pushes "N items can run tonight" once a day.
///
/// It goes from three hours before `[night] from_hour` up to it, when a candidate is not flagged yet. Logs
/// `night-candidates-pushed`; returns the text sent.
///
/// # Errors
///
/// Returns the store's failure.
pub fn push_evening(
    store: &Store,
    config: &Config,
    actor: Actor,
    notify: impl FnOnce(&str),
) -> Result<Option<String>> {
    let until = config.night.from_hour;
    let from = until.saturating_sub(3);
    if from >= until || !store.night_candidates_push_due(from, until)? {
        return Ok(None);
    }
    let found = tonight(store, config)?;
    if found.ready.iter().all(|candidate| candidate.flagged) {
        return Ok(None);
    }
    let Some(line) = found.line() else {
        return Ok(None);
    };
    notify(&line);
    store.append_event(
        actor,
        None,
        None,
        EVENT_NIGHT_CANDIDATES_PUSHED,
        &serde_json::json!({ "ready": found.ready.len(), "chains": found.chains.len() }),
    )?;
    Ok(Some(line))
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

/// One pass; returns whether it reached the candidates (the machine is normal and night is on).
fn pass(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<bool> {
    if store.machine_mode()? != MachineMode::Normal {
        return Ok(false);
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
        return Ok(false);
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
        if night.max_running != 0 {
            match store.night_running() {
                Ok(running) if running >= night.max_running => break,
                Ok(_) => {}
                Err(error) => {
                    log_error(store, env, &format!("{error:#}"), failed);
                    break;
                }
            }
        }
        if let Err(error) = candidate(store, env, git, &item, out, &mut room, failed) {
            log_error(
                store,
                env,
                &format!("the night start of #{} failed: {error:#}", item.id),
                failed,
            );
        }
    }
    Ok(true)
}

/// Claims and starts candidate `item` when it is ready; an error before the claim is the caller's to log, one after it
/// blocks the item ([`fail`]).
fn candidate(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    item: &BacklogItem,
    out: &mut Vec<Pumped>,
    room: &mut Option<usize>,
    failed: &mut bool,
) -> Result<()> {
    if !ready(store, env, item)? {
        return Ok(());
    }
    if super::holds::item_held(store, env, item)?.is_some() {
        return Ok(());
    }
    let NightClaim::Claimed(claimed) =
        store.claim_night_item(item.id, env.config.night.max_running, env.actor)?
    else {
        return Ok(());
    };
    match begin(store, env, git, &claimed) {
        Ok(begun) => {
            if begun.is_some()
                && let Some(left) = room.as_mut()
            {
                *left = left.saturating_sub(1);
            }
            let data = begun.as_ref().map_or_else(
                || serde_json::json!({ "item": item.id, "task": null }),
                |begun| started_data(item.id, begun),
            );
            if let Err(error) =
                store.append_event(env.actor, None, None, EVENT_NIGHT_STARTED, &data)
            {
                log_error(store, env, &format!("{error:#}"), failed);
            }
            if let Some(begun) = begun {
                out.extend(begun.queue);
            }
        }
        Err(error) => fail(store, env, item.id, &format!("{error:#}"), failed),
    }
    Ok(())
}

/// The data of the `night-started` event of plain item `item`'s task.
fn started_data(item: i64, begun: &Begun) -> serde_json::Value {
    begun.unlinked.as_ref().map_or_else(
        || serde_json::json!({ "item": item, "task": begun.task }),
        |why| {
            serde_json::json!({
                "item": item,
                "task": begun.task,
                "unlinked": true,
                "linked": begun.linked,
                "why": block_note_from_error(why),
            })
        },
    )
}

/// Whether a candidate is worth a claim: its project is one headwork runs, it was analyzed, and it is in the backlog or
/// blocked by its analysis. The claim checks the item again.
///
/// An item of a project headwork does not run is skipped, unclaimed and silent, every pass: that is the machine's config
/// (the same backlog serves machines that run different projects), not a fault of the item. A plain item's stored plan is
/// not checked here: a plan that does not make a task request fails its start after the claim, so the item is blocked
/// `task_lost` with the parse error ([`fail`]).
fn ready(store: &Store, env: &Env<'_>, item: &BacklogItem) -> Result<bool> {
    if planned_item_project(env.config, &item.draft.project).is_err()
        || !store.item_analyzed(item.id)?
    {
        return Ok(false);
    }
    Ok(item.draft.status.kind() == ItemStatus::Backlog || store.analysis_blocked(item.id)?)
}

/// The task a night start spawned.
#[derive(Debug)]
struct Begun {
    /// The task's name.
    task: String,
    /// The queued tasks the spawn started.
    queue: Vec<Pumped>,
    /// Why the spawn's link to the item was refused after the task started.
    unlinked: Option<String>,
    /// Whether the link made again right after such a refusal took.
    linked: bool,
}

/// Starts claimed item `item`: nothing more for an epic (its runner takes over), the task of a plain item.
///
/// A task that started but whose link to the item was refused still counts as started: the item is linked to it again
/// right away ([`link_started`]); when that is refused too, the item stays in progress for the reconcile, which links it
/// to the live task named for it.
fn begin(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    item: &BacklogItem,
) -> Result<Option<Begun>> {
    if item.kind == ItemKind::Epic {
        return Ok(None);
    }
    let started = start_item(store, env, git, item.id)?
        .spawned
        .ok_or_else(|| anyhow!("the start of #{} spawned no task", item.id))?;
    let linked = started.unlinked.is_some() && link_started(store, env, item.id, &started.task);
    Ok(Some(Begun {
        task: started.task,
        queue: started.queue,
        unlinked: started.unlinked,
        linked,
    }))
}

/// Links item `id` to its started task `name`, as the reconcile's relink does; returns whether the link took.
fn link_started(store: &mut Store, env: &Env<'_>, id: i64, name: &str) -> bool {
    match store.find_task(name) {
        Ok(Some(task)) => link(store, env, id, TaskId(task.id.0)).is_ok(),
        Ok(None) | Err(_) => false,
    }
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
    /// Where night stands for the reminder of a batched ask.
    #[must_use]
    pub fn phase(&self) -> NightPhase {
        if self.active {
            NightPhase::Active
        } else if self
            .switch
            .as_ref()
            .is_some_and(|held| held.mode == NightSwitch::Off)
        {
            NightPhase::SwitchedOff
        } else {
            NightPhase::Over
        }
    }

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
/// Fails when a worker switches night (the orchestrator or the user does) or when the store fails.
pub fn set(store: &Store, config: &Config, actor: Actor, mode: NightSwitch) -> Result<NightStatus> {
    if actor == Actor::Worker {
        return Err(super::refusal::Refusal::guard(
            "night is switched by the orchestrator or the user, not by a worker",
        )
        .into());
    }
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
