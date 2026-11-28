//! What a resume does with the backlog (`docs/backlog.md`, section 14).
//!
//! Items whose task came back are listed, items left with no live task are blocked `task_lost`, an item that lost its
//! task is respawned once by headwork when it has something to start from (decision D3), and the queue and the epic
//! runner run once so children whose dependencies finished during the park start.
//!
//! Nothing here fails the resume: each error goes into the `## Backlog` section of the summary.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use headwork_core::backlog::{
    BackInProgress, BacklogActor, BacklogItem, BacklogSection, BlockReason, ItemKind, ItemStatus,
    LinkedState, NotRespawned, Respawned, ResumeAction, ResumeFacts, ResumeStanding, StillBlocked,
    Target, block_note_from_error, resume_action,
};
use headwork_core::flags::review_from_number;
use headwork_core::{
    CloseMode, DecidedBy, FlagDecision, Model, PermissionMode, ProjectName, TaskRequest,
};
use headwork_store::{BacklogFilter, BacklogMove, Store, Task, TaskId};

use super::Env;
use super::backlog::{export_after, spawn_linked};
use super::epic::{self, DEFAULT_CHILD_KIND, free_slug, write_new};
use super::resume::{ResumedTask, TaskOutcome};
use super::spawn::{self, Outcome, Pumped, SpawnRequest};

/// Why a review planned on a backlog item was chosen, in its respawn's flag decision.
const PLANNED_REVIEW: &str = "planned on the backlog item";

/// What settling the backlog at a resume did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeBacklog {
    /// The `## Backlog` section.
    pub section: BacklogSection,
    /// Every queued task the respawns, the queue and the epic runner started.
    pub pumped: Vec<Pumped>,
}

/// Settles the backlog once the machine is back to normal.
///
/// It lists what came back, blocks what has no live task, respawns
/// what was lost since event `since` once, then runs the queue and the epic runner. `tasks` are the tasks the resume
/// handled, for the outcome of each item's task.
pub fn settle(
    store: &mut Store,
    env: &Env<'_>,
    since: i64,
    tasks: &[ResumedTask],
) -> ResumeBacklog {
    let mut out = ResumeBacklog {
        section: BacklogSection::default(),
        pumped: Vec::new(),
    };
    if let Err(error) = in_progress(store, env, tasks, &mut out.section) {
        out.section
            .errors
            .push(format!("listing the items in progress: {error:#}"));
    }
    if let Err(error) = lost(store, env, since, &mut out) {
        out.section
            .errors
            .push(format!("respawning the lost items: {error:#}"));
    }
    match spawn::pump_queue(store, env) {
        Ok(pumped) => out.pumped.extend(pumped),
        Err(error) => out.section.errors.push(format!("the queue: {error:#}")),
    }
    for line in epic::run(store, env) {
        if matches!(line.outcome, Outcome::Started { .. }) {
            out.section.started.push(line.name.clone());
        }
        out.pumped.push(line);
    }
    drop(export_after(store, env));
    out
}

const fn linked_state(item: &BacklogItem) -> LinkedState {
    match &item.task {
        None => LinkedState::None,
        Some(task) if task.is_live() => LinkedState::Live,
        Some(_) => LinkedState::Over,
    }
}

fn facts(store: &Store, item: &BacklogItem, standing: ResumeStanding) -> Result<ResumeFacts> {
    let plan = store.backlog_plan(item.id)?;
    Ok(ResumeFacts {
        kind: item.kind,
        has_parent: item.parent.is_some(),
        has_brief: plan.brief.is_some_and(|brief| !brief.trim().is_empty()),
        respawns: store.backlog_respawns(item.id)?,
        standing,
        task: linked_state(item),
    })
}

fn outcome_text(tasks: &[ResumedTask], name: &str) -> Option<String> {
    tasks
        .iter()
        .find(|task| task.name == name)
        .map(|task| match &task.outcome {
            TaskOutcome::Fresh { .. } => "new session".to_owned(),
            TaskOutcome::Skipped { reason } => format!("not resumed: {reason}"),
            TaskOutcome::Failed { error } => format!("could not be resumed: {error}"),
            TaskOutcome::Dropped { reason } => format!("dropped: {reason}"),
        })
}

fn in_progress(
    store: &mut Store,
    env: &Env<'_>,
    tasks: &[ResumedTask],
    section: &mut BacklogSection,
) -> Result<()> {
    let items = store.backlog_items(&BacklogFilter {
        statuses: vec![ItemStatus::InProgress],
        ..BacklogFilter::default()
    })?;
    for item in items {
        if item.kind == ItemKind::Epic {
            continue;
        }
        let facts = facts(store, &item, ResumeStanding::InProgress)?;
        match resume_action(&facts) {
            ResumeAction::Back => {
                if let Some(task) = &item.task {
                    section.back.push(BackInProgress {
                        item: item.id,
                        text: item.draft.text.clone(),
                        task: task.name.clone(),
                        outcome: outcome_text(tasks, &task.name),
                    });
                }
            }
            ResumeAction::Block => {
                let why = item.task.as_ref().map_or_else(
                    || "no live task at resume (no task)".to_owned(),
                    |task| {
                        format!(
                            "no live task at resume (task {} is {})",
                            task.name, task.state
                        )
                    },
                );
                let request = BacklogMove::new(
                    Target::Blocked {
                        reason: BlockReason::TaskLost,
                        note: Some(block_note_from_error(&why)),
                    },
                    BacklogActor::Headwork,
                    env.actor,
                    true,
                );
                if let Err(error) = store.move_backlog_item(item.id, &request) {
                    section
                        .errors
                        .push(format!("blocking #{} as task_lost: {error}", item.id));
                }
            }
            ResumeAction::Leave
            | ResumeAction::Respawn
            | ResumeAction::NeedsRespawn
            | ResumeAction::Spent => {}
        }
    }
    Ok(())
}

fn lost(store: &mut Store, env: &Env<'_>, since: i64, out: &mut ResumeBacklog) -> Result<()> {
    for found in store.items_lost_since(since)? {
        let item = store.backlog_item(found.item)?;
        let facts = facts(store, &item, ResumeStanding::Lost)?;
        let note = item
            .draft
            .status
            .block()
            .and_then(|block| block.note.clone());
        let blocked = |why| StillBlocked {
            item: item.id,
            text: item.draft.text.clone(),
            note: note.clone(),
            why,
        };
        match resume_action(&facts) {
            ResumeAction::Respawn => match respawn(store, env, &item, found.old_task) {
                Ok(done) => {
                    out.section.respawned.push(done.respawned);
                    out.pumped.extend(done.pumped);
                    out.section.errors.extend(done.unlinked);
                }
                Err(error) => out
                    .section
                    .blocked
                    .push(blocked(NotRespawned::Failed(format!("{error:#}")))),
            },
            ResumeAction::NeedsRespawn => out.section.blocked.push(blocked(NotRespawned::Needed)),
            ResumeAction::Spent => out.section.blocked.push(blocked(NotRespawned::Spent)),
            ResumeAction::Leave | ResumeAction::Back | ResumeAction::Block => {}
        }
    }
    Ok(())
}

struct Done {
    respawned: Respawned,
    pumped: Vec<Pumped>,
    unlinked: Option<String>,
}

/// What a respawn starts from.
struct Plan {
    request: TaskRequest,
    brief: String,
    epic: Option<i64>,
}

fn respawn(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    old_task: Option<TaskId>,
) -> Result<Done> {
    let old = old_task.map(|id| store.task(id)).transpose()?;
    let mut plan = if item.parent.is_some() {
        let child = epic::respawn_request(store, env, item)?;
        Plan {
            request: child.request,
            brief: child.brief,
            epic: child.epic,
        }
    } else {
        item_plan(store, env, item, old.as_ref())?
    };
    plan.brief
        .push_str(&before_the_restart(store, env, old.as_ref()));
    let name = format!("{}/{}", plan.request.project, plan.request.slug);
    let incoming = env.home.root().join("incoming");
    std::fs::create_dir_all(&incoming)
        .with_context(|| format!("creating {}", incoming.display()))?;
    let stem = format!("{}-{}", plan.request.project, plan.request.slug);
    let file = write_new(&incoming, &stem, &plan.brief)?;
    let request = SpawnRequest {
        request: plan.request,
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        allow_ask: &[],
        epic: plan.epic,
    };
    let spawned = spawn_linked(store, env, &request, Some(item.id));
    remove(&file);
    let linked = match spawned {
        Ok(linked) => linked,
        Err(error) => {
            if let Some(task) = store
                .find_task(&name)?
                .filter(|task| old_task != Some(task.id))
            {
                drop(store.drop_task(task.id, env.actor));
                store.count_respawn(item.id, old_task, task.id, env.actor)?;
            }
            return Err(error);
        }
    };
    store.count_respawn(item.id, old_task, linked.task.id, env.actor)?;
    Ok(Done {
        respawned: Respawned {
            item: item.id,
            text: item.draft.text.clone(),
            old_task: old.map(|task| task.name.to_string()),
            task: linked.task.name.to_string(),
        },
        pumped: linked.pumped,
        unlinked: linked.unlinked,
    })
}

fn remove(file: &Path) {
    std::fs::remove_file(file).ok();
}

fn item_plan(store: &Store, env: &Env<'_>, item: &BacklogItem, old: Option<&Task>) -> Result<Plan> {
    let stored = store.backlog_plan(item.id)?;
    let brief = stored
        .brief
        .filter(|brief| !brief.trim().is_empty())
        .ok_or_else(|| anyhow!("#{} has no stored brief", item.id))?;
    let project = ProjectName::new(item.draft.project.clone())
        .ok()
        .filter(|project| env.config.project(project).is_some())
        .ok_or_else(|| anyhow!("`{}` is not a project headwork runs", item.draft.project))?;
    let kind = stored
        .task_kind
        .clone()
        .or_else(|| old.map(|task| task.kind.clone()))
        .unwrap_or_else(|| DEFAULT_CHILD_KIND.to_owned());
    let model = match stored.model.as_deref() {
        Some(text) => Some(
            text.parse::<Model>()
                .map_err(|error| anyhow!("the planned model: {error}"))?,
        ),
        None => old.map(|task| task.model),
    };
    let review = stored
        .review
        .map(review_from_number)
        .transpose()
        .map_err(|level| anyhow!("the planned review level {level} is not 0 to 3"))?
        .flatten();
    let decision = stored.review.map(|_| FlagDecision {
        decided_by: DecidedBy::Judged,
        reason: PLANNED_REVIEW.to_owned(),
    });
    let base = old.map_or_else(
        || format!("backlog-{}", item.id),
        |task| task.name.slug().as_str().to_owned(),
    );
    let slug = free_slug(store, &project, &base)?;
    Ok(Plan {
        request: TaskRequest {
            project,
            slug,
            close: CloseMode::default_for(&kind),
            kind,
            model,
            effort: None,
            in_main: old.is_some_and(|task| task.in_main),
            keep: false,
            review,
            decision,
        },
        brief,
        epic: None,
    })
}

/// The section appended to a respawned task's brief: what the lost task left, its handoff file and its newest recap.
fn before_the_restart(store: &Store, env: &Env<'_>, old: Option<&Task>) -> String {
    let mut out = String::from("\n\n## Before the restart\n\n");
    let Some(old) = old else {
        out.push_str("The task that worked on this item is not known; start from the item and the repository.\n");
        return out;
    };
    let _ = writeln!(
        out,
        "This task replaces `{}`, which was lost in a restart. What it left behind:",
        old.name
    );
    if let Ok(handoff) = std::fs::read_to_string(env.home.handoff_path(&old.name))
        && !handoff.trim().is_empty()
    {
        out.push_str("\n### Its handoff file\n\n");
        out.push_str(handoff.trim_end());
        out.push('\n');
    }
    if let Ok(Some(recap)) = store.latest_recap(old.id)
        && !recap.body.trim().is_empty()
    {
        let _ = write!(
            out,
            "
### Its last recap ({})

",
            recap.created_at
        );
        out.push_str(recap.body.trim_end());
        out.push('\n');
    }
    out
}
