//! Unread results (`docs/backlog.md`, "Unread results"): `headwork read`, `headwork unread` and `backlog list --unread`.

use anyhow::Result;
use headwork_core::Actor;
use headwork_core::backlog::{BacklogActor, BacklogItem, BacklogOwner};
use headwork_store::Store;

use super::backlog::backlog_actor;
use super::refusal::Refusal;

/// What to mark read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadTarget {
    /// One item, and an epic's children with it.
    Item(i64),
    /// Every unread result.
    All,
}

fn refuse_worker(actor: Actor) -> Result<()> {
    if backlog_actor(actor) == BacklogActor::Worker {
        return Err(Refusal::guard(
            "a worker does not mark results read or unread: the user checks them, the orchestrator may on their behalf",
        )
        .into());
    }
    Ok(())
}

/// Marks results read and returns the items whose mark changed.
///
/// # Errors
///
/// Fails when a worker asks, the item is unknown, or the store fails.
pub fn read(store: &mut Store, actor: Actor, target: ReadTarget) -> Result<Vec<i64>> {
    refuse_worker(actor)?;
    Ok(match target {
        ReadTarget::Item(id) => store.mark_results_read(id, actor)?,
        ReadTarget::All => store.mark_all_results_read(actor)?,
    })
}

/// Marks the result of `id` unread.
///
/// # Errors
///
/// Fails when a worker asks, the item is unknown, or the store fails.
pub fn unread(store: &mut Store, actor: Actor, id: i64) -> Result<BacklogItem> {
    refuse_worker(actor)?;
    Ok(store.mark_results_unread(id, actor)?)
}

/// The done items whose result waits unread, narrowed like `backlog list`.
///
/// # Errors
///
/// Returns the store's failure.
pub fn list_unread(
    store: &Store,
    project: Option<&str>,
    owner: Option<BacklogOwner>,
    epic: Option<i64>,
) -> Result<Vec<BacklogItem>> {
    let mut items = Vec::new();
    for result in store.unread_results()? {
        let item = store.backlog_item(result.item)?;
        let keep = project.is_none_or(|project| item.draft.project == project)
            && owner.is_none_or(|owner| item.draft.owner == owner)
            && epic.is_none_or(|epic| item.parent == Some(epic));
        if keep {
            items.push(item);
        }
    }
    Ok(items)
}
