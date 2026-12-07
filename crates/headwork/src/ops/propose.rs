//! A lead's proposals: the `backlog_add` of a lead task adds an item that waits blocked for the user's go
//! (`docs/decisions/2026-12-07-start-holds.md`, "Lead proposals").

use anyhow::{Result, bail};
use headwork_core::backlog::{
    BacklogActor, BacklogOwner, BlockReason, PROPOSE_CAP, Target, proposals_left,
};
use headwork_store::{BacklogMove, ItemShape, Store, Task};
use serde_json::json;

use super::Env;
use super::backlog::{AddRequest, Change, add_item_for, changed};

/// The event of a proposal: `{"item": N, "task": name, "lead_item": N or null, "project": name}`.
pub const EVENT_PROPOSED: &str = "item-proposed";

/// Adds `request` as the proposal of the lead `task`: an agent item blocked `decision`, with a note naming the lead and its
/// item, and logs `item-proposed`.
///
/// # Errors
///
/// Fails when the task is not a lead, the request is not a plain item for the agent (an epic, a parent, dependencies or
/// the user as owner), the lead already proposed [`PROPOSE_CAP`] items, or the store refuses.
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
    if proposals_left(store.task_event_count(task.id, EVENT_PROPOSED)?) == 0 {
        bail!(
            "a lead proposes at most {PROPOSE_CAP} items per task, and {} has proposed that many",
            task.name
        );
    }
    let lead_item = store.task_items(task.id.0)?.single();
    let request = AddRequest {
        owner: Some(BacklogOwner::Agent),
        ..request.clone()
    };
    let item = add_item_for(store, env, &request, BacklogActor::Headwork, Some(task.id))?;
    let whose = lead_item.map_or_else(String::new, |id| format!(" (item #{id})"));
    let note = format!(
        "Proposed by lead {}{whose}: waits for the user's go; unblock or start it in the dashboard",
        task.name
    );
    let has_project = env
        .config
        .projects
        .keys()
        .any(|name| name.to_string() == item.draft.project);
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::Decision,
            note: Some(note),
        },
        BacklogActor::Orchestrator,
        env.actor,
        has_project,
    );
    let blocked = match store.move_backlog_item(item.id, &block) {
        Ok(blocked) => blocked,
        Err(error) => {
            let cancel = BacklogMove::new(
                Target::Cancelled,
                BacklogActor::Orchestrator,
                env.actor,
                has_project,
            )
            .with_reason(Some("the proposal could not be blocked"));
            store.move_backlog_item(item.id, &cancel)?;
            return Err(error.into());
        }
    };
    store.append_event(
        env.actor,
        Some(task.id),
        None,
        EVENT_PROPOSED,
        &json!({
            "item": blocked.id,
            "task": task.name.to_string(),
            "lead_item": lead_item,
            "project": blocked.draft.project,
        }),
    )?;
    Ok(changed(&[blocked]))
}
