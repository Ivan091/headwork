//! Start holds in the operations (`docs/decisions/2026-12-07-start-holds.md`): what an item's plan holds, and the runners'
//! check that keeps a held item from being claimed.

use anyhow::Result;
use headwork_core::backlog::BacklogItem;
use headwork_core::backlog::{StartHold, TaskHolds};
use headwork_store::{ItemPlan, Store};

use super::Env;

/// What a task planned by `plan` holds.
#[must_use]
pub fn plan_holds(plan: &ItemPlan) -> TaskHolds {
    TaskHolds::new(plan.migration.unwrap_or(false), plan.scene.as_deref())
}

/// The hold a live task puts on `item`'s start, from its plan, when there is one; the item's epic counts as an integration
/// epic while it has an integration branch. Logs `item-held` once per item and holder.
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
    Ok(hold)
}
