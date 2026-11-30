//! The items a merged pull request names as `backlog #N` (`docs/backlog.md`, section 10): the work merged but the item
//! stayed open because the task was linked to another item.

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_core::backlog::{BacklogActor, ItemKind, MoveVia, Target, named_items};
use headwork_store::{BacklogMove, Store, StoreError, Task};

use super::Env;

/// The event that says the text of a pull request was read for names, so a later tick does not read it again.
pub const EVENT_READ: &str = "pr-names-read";

/// What reading one merged pull request did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closed {
    /// The ids of the items finished.
    pub items: Vec<i64>,
}

/// Finishes the open items a merged pull request names.
///
/// Every open item of the task's project that the pull request at `url` names as `backlog #N` in its title, body or
/// commit messages and that no live task works on is finished, with the done note `named by merged pull request
/// <url>`. An unknown id, an epic, an item of another project, a finished or cancelled one and one a live task is linked
/// to stay as they are. The pull request is read once: a second call finds the [`EVENT_READ`] event and does nothing.
///
/// # Errors
///
/// Fails when the host cannot give the pull request's text or the store fails; nothing is recorded then, so the next call
/// reads it again.
pub fn close_named(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
    url: &str,
) -> Result<Closed> {
    if store.url_event_logged(EVENT_READ, url)? {
        return Ok(Closed { items: Vec::new() });
    }
    let named = named_items(&git.pr_text_by_url(url)?);
    let note = format!("named by merged pull request {url}");
    let project = task.project().to_string();
    let mut items = Vec::new();
    for id in named {
        let item = match store.backlog_item(id) {
            Ok(item) => item,
            Err(StoreError::UnknownBacklogItem(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        let skipped = item.kind == ItemKind::Epic
            || item.draft.project != project
            || !item.draft.status.is_open()
            || item
                .task
                .as_ref()
                .is_some_and(headwork_core::backlog::LinkedTask::is_live);
        if skipped {
            continue;
        }
        let request = BacklogMove::new(Target::Done, BacklogActor::Headwork, env.actor, true)
            .with_reason(Some(&note))
            .with_via(MoveVia::NamedByPr);
        if store.move_backlog_item(id, &request).is_ok() {
            items.push(id);
        }
    }
    store.append_event(
        env.actor,
        Some(task.id),
        None,
        EVENT_READ,
        &serde_json::json!({ "url": url, "closed": items }),
    )?;
    Ok(Closed { items })
}
