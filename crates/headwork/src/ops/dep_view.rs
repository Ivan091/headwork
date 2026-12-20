//! The state of an item's dependencies and its ready frontier, read from the store: the facts [`headwork_core::backlog::dep_action`]
//! turns into a label and an action.

use anyhow::Result;
use headwork_core::backlog::{
    BacklogItem, DepFacts, DepState, ItemStatus, dep_action, dep_frontier,
};
use headwork_core::kanban::dep_facts;
use headwork_store::{BacklogFilter, ItemRef, ItemView, Store};

use crate::ops::kanban::marks;

/// One dependency on the ready frontier with its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierDep {
    /// The dependency.
    pub item: BacklogItem,
    /// Its label, action and skip reason.
    pub state: DepState,
}

/// The ready frontier of `id` with each entry's state.
///
/// # Errors
///
/// Returns the store's failure.
pub fn frontier(store: &Store, id: i64) -> Result<Vec<FrontierDep>> {
    let items = store.backlog_items(&BacklogFilter::default())?;
    let open: Vec<BacklogItem> = items
        .iter()
        .filter(|item| item.draft.status.kind().is_open())
        .cloned()
        .collect();
    let marks = marks(store, &open)?;
    let today = store.backlog_today()?;
    Ok(dep_frontier(id, &items)
        .into_iter()
        .filter_map(|dep| items.iter().find(|item| item.id == dep))
        .map(|item| FrontierDep {
            state: dep_action(&DepFacts {
                awaiting_install: item.draft.status.kind() == ItemStatus::Done,
                ..dep_facts(item, &items, &marks, &today)
            }),
            item: item.clone(),
        })
        .collect())
}

fn reference(entry: &FrontierDep) -> ItemRef {
    let item = &entry.item;
    ItemRef {
        id: item.id,
        text: if item.title.is_empty() {
            item.draft.text.clone()
        } else {
            item.title.clone()
        },
        status: item.draft.status.kind().to_string(),
        task: item.task.as_ref().map(|task| task.name.clone()),
        task_state: item.task.as_ref().map(|task| task.state.to_string()),
        label: Some(entry.state.label.clone()),
        action: entry.state.action,
        skip: entry.state.skip.clone(),
    }
}

/// Fills the label and action of each dependency of `view` and its frontier, so the page offers only what the op takes.
///
/// # Errors
///
/// Returns the store's failure.
pub fn annotate(store: &Store, view: &mut ItemView) -> Result<()> {
    let items = store.backlog_items(&BacklogFilter::default())?;
    let open: Vec<BacklogItem> = items
        .iter()
        .filter(|item| item.draft.status.kind().is_open())
        .cloned()
        .collect();
    let marks = marks(store, &open)?;
    let today = store.backlog_today()?;
    let uninstalled = items
        .iter()
        .find(|item| item.id == view.id)
        .map(|item| item.uninstalled_deps.clone())
        .unwrap_or_default();
    for dep in &mut view.deps {
        if let Some(item) = items.iter().find(|item| item.id == dep.id) {
            let awaiting_install = uninstalled.contains(&dep.id);
            let state = dep_action(&DepFacts {
                awaiting_install,
                ..dep_facts(item, &items, &marks, &today)
            });
            dep.label = Some(state.label);
            dep.action = state.action;
            dep.skip = state.skip;
        }
    }
    view.frontier = frontier(store, view.id)?
        .iter()
        .filter(|entry| entry.item.draft.status.kind() != ItemStatus::Done)
        .map(reference)
        .collect();
    Ok(())
}
