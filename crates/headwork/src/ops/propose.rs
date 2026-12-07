//! A lead's proposals: the `backlog_add` of a lead task adds an item that waits blocked for the user's go
//! (`docs/decisions/2026-12-07-start-holds.md`, "Lead proposals").

use anyhow::{Result, bail};
use headwork_core::backlog::BacklogOwner;
use headwork_store::{EVENT_ITEM_PROPOSED, ItemShape, Proposal, Store, Task};

use super::Env;
use super::backlog::{AddRequest, Change, changed, draft_of};

/// The event of a proposal: `{"item": N, "task": name, "lead_item": N or null, "project": name}`.
pub const EVENT_PROPOSED: &str = EVENT_ITEM_PROPOSED;

/// Adds `request` as the proposal of the lead `task`: an agent item blocked `decision`, with a note naming the lead and its
/// item, and logs `item-proposed`.
///
/// # Errors
///
/// Fails when the task is not a lead, the request is not a plain item for the agent (an epic, a parent, dependencies or
/// the user as owner), the lead already proposed the cap of items, or the store refuses.
pub fn propose(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    request: &AddRequest,
) -> Result<Change> {
    if !task.shape.is_lead() {
        bail!(
            "only a lead proposes backlog items; task {} is not one",
            task.name
        );
    }
    if request.shape != ItemShape::default() {
        bail!(
            "a proposal is a plain item: an epic, a parent and dependencies are the orchestrator's"
        );
    }
    if request.owner == Some(BacklogOwner::User) {
        bail!("a proposal is for an agent to do: the owner `user` is the orchestrator's to set");
    }
    let lead_item = store.task_items(task.id.0)?.single();
    let request = AddRequest {
        owner: Some(BacklogOwner::Agent),
        ..request.clone()
    };
    let draft = draft_of(store, &request)?;
    let has_project = env
        .config
        .projects
        .keys()
        .any(|name| name.to_string() == draft.project);
    let blocked = store.propose_backlog_item(&Proposal {
        draft: &draft,
        title: request.title.as_deref(),
        shape: &request.shape,
        lead: task,
        lead_item,
        by: env.actor,
        has_project,
    })?;
    Ok(changed(&[blocked]))
}
