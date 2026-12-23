//! The item runner (`docs/backlog.md`, section 17).
//!
//! At any hour it starts the backlog items the user said go to, in the backlog's order, while the board's columns allow a pull (the In
//! progress column is below its limit and fewer than the Needs you limit wait on the user,
//! `docs/decisions/2026-12-10-column-wip-limits.md`) and `[watch] many_sessions` leaves room. It
//! always acts as headwork, whoever ran the pump.
//!
//! Each start is a claim ([`Store::claim_item`]: the item moves to in progress, approved out of its analysis review when it
//! was there), then for a plain item the start of [`start_item`] (its task from its stored plan, linked to it); an epic's
//! runner takes over in the same pump. A start that fails after the claim (a stored plan that does not parse included)
//! blocks the item `task_lost` with the error as its note, so it shows in the "Needs you" digest and the console's retry
//! tool takes it; the go stays. A task that started but was not linked counts as started. A claim no task took within ten
//! minutes is linked to the live task named for it, else blocked the same way, at the start of the next pass.

use anyhow::{Result, anyhow};
use headwork_core::Actor;
use headwork_core::backlog::{
    BacklogActor, BacklogItem, BlockReason, ItemKind, ItemStatus, Target, block_note_from_error,
    item_id_prefix, legacy_item_id_prefix,
};
use headwork_store::{BacklogMove, ItemClaim, Store, TaskId};

use super::backlog::{planned_item_project, start_item};
use super::kanban;
use super::spawn::Pumped;
use crate::ops::Env;

/// The event of an item the item runner started (`item`, `task`: the spawned task, none for an epic).
///
/// A task whose spawn could not link it adds `unlinked: true`, `linked` (whether the link made again right away took)
/// and `why`.
pub const EVENT_ITEM_STARTED: &str = "item-started";

/// The event of an item the item runner claimed and could not start, now blocked `task_lost` (`item`, `error`).
pub const EVENT_ITEM_START_FAILED: &str = "item-start-failed";

pub use headwork_store::{EVENT_ITEM_RUNNER_ERROR, EVENT_ITEM_RUNNER_OK};

/// The grace a claim gets before the next pass settles it: a spawn takes seconds, so a claim older than this was cut off
/// (a crash, a killed tick, a failed link).
pub(crate) const CLAIM_GRACE_S: u32 = 600;

/// The note of a claim no task took.
const NEVER_LINKED: &str = "claimed but never linked";

/// Starts the items with the user's go that are ready and returns the queue lines of the spawns.
///
/// Does nothing unless the machine is in `normal` mode; acts as headwork ([`Actor::Tick`]) whoever ran the pump; never
/// fails the pump. Only a pass that reached the candidates and logged no error ends a failing streak with `item-runner-ok`.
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
    if full && !failed && store.item_runner_failing().ok().flatten().is_some() {
        drop(store.append_event(
            env.actor,
            None,
            None,
            EVENT_ITEM_RUNNER_OK,
            &serde_json::json!({}),
        ));
    }
    out
}

/// Logs `item-runner-error` unless the same error was logged since the last error-free pass; marks the pass `failed` either way.
fn log_error(store: &Store, env: &Env<'_>, error: &str, failed: &mut bool) {
    *failed = true;
    let error = block_note_from_error(error);
    if store.item_runner_error_logged(&error).unwrap_or(false) {
        return;
    }
    drop(store.append_event(
        env.actor,
        None,
        None,
        EVENT_ITEM_RUNNER_ERROR,
        &serde_json::json!({ "error": error }),
    ));
}

/// One pass; returns whether it reached the candidates (the machine is normal).
fn pass(
    store: &mut Store,
    env: &Env<'_>,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<bool> {
    if !super::dispatch::may_dispatch(store)? {
        return Ok(false);
    }
    reconcile(store, env, failed)?;
    let mut room = session_room(store, env)?;
    let mut wip = match kanban::wip(store) {
        Ok(wip) => wip,
        Err(error) => {
            log_error(store, env, &format!("{error:#}"), failed);
            return Ok(true);
        }
    };
    super::limits::note_room(store, &wip)?;
    for item in store.go_candidates()? {
        if room == Some(0) {
            break;
        }
        if item.kind != ItemKind::Epic && !wip.pull_allowed() {
            super::limits::note_full(store, env, &wip, "item", item.id)?;
            continue;
        }
        match candidate(store, env, &item, out, &mut room, failed) {
            Ok(false) => {}
            Ok(true) => match kanban::wip(store) {
                Ok(fresh) => wip = fresh,
                Err(error) => {
                    log_error(store, env, &format!("{error:#}"), failed);
                    break;
                }
            },
            Err(error) => log_error(
                store,
                env,
                &format!("the start of #{} failed: {error:#}", item.id),
                failed,
            ),
        }
    }
    Ok(true)
}

/// How many more sessions `[watch] many_sessions` leaves room for; `None` when it sets no limit. The runner's pass and the
/// reply of a planned add (`ops::backlog::waits_because`) both read it.
///
/// # Errors
///
/// Fails when the store does.
pub fn session_room(store: &Store, env: &Env<'_>) -> Result<Option<usize>> {
    let limit = env.config.watch.many_sessions;
    let live = store.live_session_pids()?.len();
    Ok((limit != 0).then(|| {
        usize::try_from(limit)
            .unwrap_or(usize::MAX)
            .saturating_sub(live)
    }))
}

/// Claims and starts candidate `item` when it is ready; an error before the claim is the caller's to log, one after it
/// blocks the item ([`fail`]).
fn candidate(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    out: &mut Vec<Pumped>,
    room: &mut Option<usize>,
    failed: &mut bool,
) -> Result<bool> {
    if !ready(store, env, item)? {
        return Ok(false);
    }
    if super::holds::item_held(store, env, item)?.is_some() {
        return Ok(false);
    }
    let ItemClaim::Claimed(claimed) = store.claim_item_within(
        item.id,
        env.actor,
        env.config.dispatch.max_in_progress_per_project,
    )?
    else {
        return Ok(false);
    };
    match begin(store, env, &claimed) {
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
            if let Err(error) = store.append_event(env.actor, None, None, EVENT_ITEM_STARTED, &data)
            {
                log_error(store, env, &format!("{error:#}"), failed);
            }
            if let Some(begun) = begun {
                out.extend(begun.queue);
            }
        }
        Err(error) => fail(store, env, item.id, &format!("{error:#}"), failed),
    }
    Ok(true)
}

/// The data of the `item-started` event of plain item `item`'s task.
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

/// The task an item runner start spawned.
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
fn begin(store: &mut Store, env: &Env<'_>, item: &BacklogItem) -> Result<Option<Begun>> {
    if item.kind == ItemKind::Epic {
        return Ok(None);
    }
    let started = start_item(store, env, item.id)?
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

/// Blocks claimed item `id` `task_lost` with `error` as its note and logs `item-start-failed`; a write that fails is
/// logged as `item-runner-error` with the start's error, never in its place.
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
        EVENT_ITEM_START_FAILED,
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

/// Settles each item the runner claimed over [`CLAIM_GRACE_S`] ago that no task holds: linked to the live task
/// named for it (its item slug, or that slug with a number), else blocked `task_lost` as [`NEVER_LINKED`]. A move that
/// fails is logged and the next item is settled.
fn reconcile(store: &mut Store, env: &Env<'_>, failed: &mut bool) -> Result<()> {
    let stale = store.stale_item_claims(CLAIM_GRACE_S)?;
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
    let project = &item.draft.project;
    let found = match store.live_task_runner_named(project, &item_id_prefix(id))? {
        Some(task) => Some(task),
        None => store.live_task_runner_named(project, &legacy_item_id_prefix(id))?,
    };
    match found {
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
