//! Proposals: the `backlog_add` of a lead or part task adds an ordinary agent idea that the analysis runner picks up
//! (`docs/decisions/2026-12-20-proposals-go-to-analysis.md`).

use anyhow::{Result, bail};
use headwork_core::backlog::BacklogOwner;
use headwork_store::{ItemPlan, ItemShape, Proposal, Store, Task};

use super::Env;
use super::backlog::{
    AddRequest, Change, changed, check_installable, check_request_lengths, draft_of,
};

/// Adds `request` as the proposal of `task`, a lead or a part: an agent item in the backlog, with a note naming the task
/// and its item (a part without one names its lead's), and logs `item-proposed`.
///
/// # Errors
///
/// Fails when the task is neither a lead nor a part or is a part of an exploration, the request is not a plain item for
/// the agent (an epic, a parent, another plan field or the user as owner; `after` and `installed` are allowed), an
/// `installed` dependency is not installable, or the store refuses.
pub fn propose(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    request: &AddRequest,
) -> Result<Change> {
    if !task.shape.is_lead() && !super::explore::is_proposing_part(task) {
        bail!(
            "only a lead or a part proposes backlog items; task {} is neither",
            task.name
        );
    }
    check_request_lengths(request)?;
    let plain = ItemShape {
        after: request.shape.after.clone(),
        installed: request.shape.installed.clone(),
        plan: ItemPlan {
            brief: request.shape.plan.brief.clone(),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    if request.shape != plain {
        bail!(
            "a proposal is a plain item that may wait for others (`after`, `installed`): an epic, a parent and the other \
             plan fields are the user's, so leave them out"
        );
    }
    if request.owner == Some(BacklogOwner::User) {
        bail!("a proposal is for an agent to do: the owner `user` is the user's to set");
    }
    let mut lead_item = store.task_items(task.id.0)?.single();
    if lead_item.is_none()
        && let Some(lead) = task.shape.parent()
    {
        lead_item = store.task_items(lead.0)?.single();
    }
    let request = AddRequest {
        owner: Some(BacklogOwner::Agent),
        ..request.clone()
    };
    check_installable(store, env, &request.shape.installed)?;
    let draft = draft_of(store, &request)?;
    let added = store.propose_backlog_item(&Proposal {
        draft: &draft,
        title: request.title.as_deref(),
        shape: &request.shape,
        task,
        lead_item,
        by: env.actor,
    })?;
    Ok(changed(&[added]))
}
