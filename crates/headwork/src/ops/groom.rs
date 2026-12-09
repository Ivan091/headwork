//! The groom ticket (`docs/backlog.md`, section 21).
//!
//! An explorer reads the open backlog and the notes and stores its proposals as outputs on a ticket of its own. It edits no
//! item; the user applies each proposal in the dashboard.

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_core::EXPLORE_KIND;
use headwork_core::backlog::{BacklogItem, BacklogOwner, MoveVia};
use headwork_store::{ItemPlan, ItemShape, Store};

use super::Env;
use super::backlog::{
    AddRequest, Change, LinkedSpawn, Started, add_item_for, backlog_actor, cancel,
    planned_item_request,
};
use super::epic::spawn_with_brief;

/// The text of every groom ticket.
pub const GROOM_TEXT: &str = "Groom the open backlog";

/// The kind word of a proposal's `meta` object: `{"groom": {"action": ..., ...}}`.
pub const PROPOSAL_META_KEY: &str = "groom";

/// The brief of the groom explorer for ticket `item` in `project`.
#[must_use]
pub fn groom_brief(item: i64, project: &str) -> String {
    format!(
        "Groom the open backlog of headwork. Read only: you edit no item, no file and no note.\n\
         \n\
         Your ticket is #{item} (project `{project}`). Read `headwork backlog list --status open --json`, the plan notes \
         under the notes folder named in your rules, and `item_show` of any item you propose to change. Look for:\n\
         - items that are delivered, superseded or stale: propose a cancel;\n\
         - items that must wait for another: propose a dependency;\n\
         - items that belong together: propose an epic (an edit of each child's `parent`);\n\
         - the order the open items should run in: propose moves.\n\
         \n\
         Store each proposal as its own output on ticket #{item} with `item_output_add`: kind `note`, a one-line title \
         starting `Proposal:`, the reason in the body, and a `meta` JSON object of one of these shapes (the dashboard \
         shows a button that applies it through its own actions):\n\
         - `{{\"groom\": {{\"action\": \"cancel\", \"ids\": [1, 2], \"reason\": \"...\"}}}}`\n\
         - `{{\"groom\": {{\"action\": \"depend\", \"item\": 3, \"on\": [1]}}}}`\n\
         - `{{\"groom\": {{\"action\": \"edit\", \"item\": 3, \"fields\": {{\"parent\": 9}}}}}}`\n\
         - `{{\"groom\": {{\"action\": \"order\", \"item\": 3, \"before\": 5}}}}` (omit `before` to put it last)\n\
         \n\
         Propose only what you checked in the item's own words or the code. Never touch an item that is in progress. \
         Finish with one `report` output that lists the proposals and what you left alone, then report done.\n"
    )
}

/// Adds the groom ticket for `project` and starts its explorer.
///
/// # Errors
///
/// Fails when the project is not one headwork runs, or as the spawn does.
pub fn start(store: &mut Store, env: &Env<'_>, git: &dyn GitHost, project: &str) -> Result<Change> {
    let plan = ItemPlan {
        task_kind: Some(EXPLORE_KIND.to_owned()),
        review: Some(0),
        ..ItemPlan::default()
    };
    let request = AddRequest {
        project: project.to_owned(),
        text: GROOM_TEXT.to_owned(),
        title: None,
        section: None,
        owner: Some(BacklogOwner::Agent),
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape: ItemShape::default(),
    };
    let item = add_item_for(store, env, &request, backlog_actor(env.actor), None)?;
    let spawned = match spawn_groom(store, env, git, &item, &plan, project) {
        Ok(spawned) => spawned,
        Err(error) => {
            drop(cancel(
                store,
                env,
                item.id,
                Some("the groom explorer did not start"),
            ));
            return Err(error);
        }
    };
    let item = store.backlog_item(item.id)?;
    Ok(Change {
        items: vec![item.line()],
        spawned: Some(Started::of(item.id, None, spawned)),
        spawn_failed: None,
        queue: Vec::new(),
        integration: None,
        wip_over: None,
    })
}

fn spawn_groom(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    item: &BacklogItem,
    plan: &ItemPlan,
    project: &str,
) -> Result<LinkedSpawn> {
    let task = planned_item_request(store, env, item, plan)?;
    let brief = groom_brief(item.id, project);
    spawn_with_brief(
        store,
        env,
        git,
        task,
        &brief,
        (item.id, None, MoveVia::Spawn),
    )
}
