//! Start holds in the operations (`docs/decisions/2026-12-07-start-holds.md`): what an item's plan holds, and the runners'
//! check that keeps a held item from being claimed.

use anyhow::Result;
use headwork_core::backlog::BacklogItem;
use headwork_core::backlog::{StartHold, TaskHolds, touches_overlap};
use headwork_store::{ItemPlan, Store};

use super::Env;

/// What a task planned by `plan` holds.
#[must_use]
pub fn plan_holds(plan: &ItemPlan) -> TaskHolds {
    TaskHolds::new(plan.migration.unwrap_or(false), plan.scene.as_deref())
}

/// The hold a live task puts on `item`'s start, from its plan, when there is one.
///
/// The item's epic counts as an integration epic only while it has an integration branch: a plain epic's children never reach
/// the epic exception. Logs `item-held` once per item and holder.
///
/// # Errors
///
/// Fails when the store does.
pub fn item_held(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
) -> Result<Option<StartHold>> {
    let holds = plan_holds(&store.backlog_plan(item.id)?);
    let integration_epic = match item.parent {
        Some(epic) if store.epic_has_branch(epic)? => Some(epic),
        _ => None,
    };
    let hold = store.item_hold(&item.draft.project, &holds, integration_epic)?;
    if let Some(hold) = &hold {
        store.log_item_held(env.actor, item.id, hold)?;
    }
    log_touches_would_hold(store, env, item)?;
    Ok(hold)
}

/// The shadow would-hold of planned touches: logs `item-held` with `shadow: true` for the first live task of the project
/// whose planned touches overlap `item`'s. It never holds anything.
fn log_touches_would_hold(store: &mut Store, env: &Env<'_>, item: &BacklogItem) -> Result<()> {
    let mine = store.item_touches(item.id)?;
    if mine.is_empty() {
        return Ok(());
    }
    for (holder, theirs) in store.live_touches(&item.draft.project, item.id)? {
        if let Some((left, right)) = touches_overlap(&mine, &theirs) {
            store.log_item_would_hold(env.actor, item.id, &holder, left, right)?;
            break;
        }
    }
    Ok(())
}
