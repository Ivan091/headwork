//! What a resume does with the backlog (`docs/backlog.md`, section 14).
//!
//! Items whose task came back are listed, items left with no live task are blocked `task_lost`, an item that lost its
//! task is respawned once by headwork when it has something to start from (decision D3), and the queue and the epic
//! runner run once so children whose dependencies finished during the park start.
//!
//! Nothing here fails the resume: each error goes into the `## Backlog` section of the summary.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use headwork_core::TaskState;
use headwork_core::backlog::{
    BackInProgress, BacklogActor, BacklogItem, BacklogSection, BacklogStatus, BlockReason,
    ItemKind, ItemStatus, LinkedState, LinkedTask, NotRespawned, Respawned, ResumeAction,
    ResumeFacts, ResumeStanding, RetryFacts, RetryPlan, RetryRoute, Revival, StillBlocked, Target,
    block_note_from_error, child_id_prefix, item_id_prefix, legacy_item_id_prefix, resume_action,
    retry_route,
};
use headwork_core::{DecidedBy, PermissionMode, TaskRequest};
use headwork_store::{BacklogFilter, BacklogMove, Store, Task, TaskId};
use serde::Serialize;

use super::Env;
use super::backlog::{block_stranded, spawn_linked};
use super::epic::{
    self, DEFAULT_CHILD_KIND, PlannedDefaults, planned_request, with_old_keep, write_new,
};
use super::refusal::Refusal;
use super::resume::{ResumedTask, TaskOutcome};
use super::spawn::{self, Outcome, Pumped, SpawnRequest};
use super::tick::Reopening;
use headwork_core::user_go::GoRefusal;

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
    out
}

const fn linked_state(item: &BacklogItem) -> LinkedState {
    match &item.task {
        None => LinkedState::None,
        Some(task) if task.is_live() => LinkedState::Live,
        Some(_) => LinkedState::Over,
    }
}

fn facts(
    store: &Store,
    item: &BacklogItem,
    standing: ResumeStanding,
    task_dropped: bool,
) -> Result<ResumeFacts> {
    let plan = store.backlog_plan(item.id)?;
    Ok(ResumeFacts {
        kind: item.kind,
        has_parent: item.parent.is_some(),
        has_brief: plan.brief.is_some_and(|brief| !brief.trim().is_empty()),
        respawns: store.backlog_respawns(item.id)?,
        standing,
        task: linked_state(item),
        task_dropped,
    })
}

fn outcome_text(tasks: &[ResumedTask], name: &str) -> Option<String> {
    tasks
        .iter()
        .find(|task| task.name == name)
        .map(|task| match &task.outcome {
            TaskOutcome::Fresh { .. } => "new session".to_owned(),
            TaskOutcome::Unconfirmed { error } => format!("start not confirmed yet: {error}"),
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
        if let Err(error) = settle_in_progress(store, env, tasks, section, &item) {
            section
                .errors
                .push(format!("#{} in progress: {error:#}", item.id));
        }
    }
    Ok(())
}

fn settle_in_progress(
    store: &mut Store,
    env: &Env<'_>,
    tasks: &[ResumedTask],
    section: &mut BacklogSection,
    item: &BacklogItem,
) -> Result<()> {
    if item.kind == ItemKind::Epic {
        return Ok(());
    }
    let facts = facts(store, item, ResumeStanding::InProgress, false)?;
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
        | ResumeAction::Spent
        | ResumeAction::Dropped => {}
    }
    Ok(())
}

fn lost(store: &mut Store, env: &Env<'_>, since: i64, out: &mut ResumeBacklog) -> Result<()> {
    for found in store.items_lost_since(since)? {
        if let Err(error) = settle_lost(store, env, out, found.item, found.old_task) {
            out.section
                .errors
                .push(format!("#{} lost its task: {error:#}", found.item));
        }
    }
    Ok(())
}

fn settle_lost(
    store: &mut Store,
    env: &Env<'_>,
    out: &mut ResumeBacklog,
    id: i64,
    old_task: Option<TaskId>,
) -> Result<()> {
    let item = store.backlog_item(id)?;
    let dropped = match old_task {
        Some(task) => store.task_was_dropped(task)?,
        None => false,
    };
    let facts = facts(store, &item, ResumeStanding::Lost, dropped)?;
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
    let action = resume_action(&facts);
    let lost_analyzer = match old_task {
        Some(task) => store.is_analyzer(item.id, task)?,
        None => false,
    };
    if lost_analyzer && matches!(action, ResumeAction::Respawn | ResumeAction::NeedsRespawn) {
        out.section.blocked.push(blocked(NotRespawned::Reanalyze));
        return Ok(());
    }
    match action {
        ResumeAction::Respawn => {
            if item.parent.is_some() && store.block_replanned_now(item.id)? {
                out.section.blocked.push(blocked(NotRespawned::Replanned));
                return Ok(());
            }
            match respawn(store, env, &item, old_task) {
                Ok(done) => {
                    out.section.respawned.push(done.respawned);
                    out.pumped.extend(done.pumped);
                    out.section.errors.extend(done.unlinked);
                    out.section.errors.extend(done.uncounted);
                }
                Err(error) => out
                    .section
                    .blocked
                    .push(blocked(NotRespawned::Failed(format!("{error:#}")))),
            }
        }
        ResumeAction::NeedsRespawn => out.section.blocked.push(blocked(NotRespawned::Needed)),
        ResumeAction::Spent => out.section.blocked.push(blocked(NotRespawned::Spent)),
        ResumeAction::Dropped => out.section.blocked.push(blocked(NotRespawned::Dropped)),
        ResumeAction::Leave | ResumeAction::Back | ResumeAction::Block => {}
    }
    Ok(())
}

/// What the user's retry of a lost item did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Retried {
    /// The item, the task it lost and the new task.
    pub respawned: Respawned,
    /// The queued tasks the spawn started.
    pub queue: Vec<Pumped>,
    /// Why the new task runs unlinked from the item, when the link was refused after it started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlinked: Option<String>,
    /// Why the respawn was not counted, when counting it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncounted: Option<String>,
    /// Whether the item's own interrupted task was resumed in a fresh session, not replaced by a new task.
    pub resumed: bool,
}

impl Retried {
    /// The retry in words: the new task, the task it replaces and what went wrong around it.
    #[must_use]
    pub fn text(&self) -> String {
        if self.resumed {
            return format!(
                "#{} resumed: {} runs in a new session\n",
                self.respawned.item, self.respawned.task
            );
        }
        let mut text = format!(
            "#{} respawned as {}",
            self.respawned.item, self.respawned.task
        );
        if let Some(old) = &self.respawned.old_task {
            let _ = write!(text, " (was {old})");
        }
        text.push('\n');
        for problem in self.unlinked.iter().chain(&self.uncounted) {
            let _ = writeln!(text, "warning: {problem}");
        }
        text
    }
}

/// The user's retry of a plain item whose task was lost or ended partial, or of an item in progress with no live task
/// (`docs/backlog.md`, section 15).
///
/// It is the same respawn a resume makes, with its brief, its "Before the restart" handoff, its undo of a half-spawned task and its
/// respawn count. Who may be retried is the core guard [`retry_route`]: the resume's respawn cap and its rule for a
/// dropped task do not apply, since the retry is the user's own act, and it is counted.
///
/// # Errors
///
/// Refused as [`retry_route`] refuses (the item is neither blocked as `task_lost` or `partial` nor stranded, belongs to an
/// epic while blocked or is one, was never analyzed, or lost its analyzer), and while a stranded item has a task
/// starting for it; fails as the respawn does.
pub fn retry(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Retried> {
    let item = store.backlog_item(id)?;
    let block = item.draft.status.block().map(|block| block.reason);
    let lost = matches!(block, Some(BlockReason::TaskLost | BlockReason::Partial));
    let stranded = item.draft.status == BacklogStatus::InProgress
        && !item.task.as_ref().is_some_and(LinkedTask::is_live);
    if stranded && item.kind != ItemKind::Epic {
        refuse_while_starting(store, &item)?;
    }
    let named = if lost || stranded {
        store.blocked_task(id)?
    } else {
        None
    };
    let named_analyzer = match named {
        Some(task) => store.is_analyzer(id, task)?,
        None => false,
    };
    let analyzed = store.item_analyzed(id)?;
    let old_task = named.filter(|_| !(stranded && analyzed && named_analyzer));
    let lost_analyzer = named_analyzer && old_task.is_some();
    let plan = if analyzed {
        RetryPlan::Analyzed
    } else if match old_task {
        Some(task) => task_brief(&store.task(task)?).is_some(),
        None => false,
    } {
        RetryPlan::TaskBrief
    } else {
        RetryPlan::Missing
    };
    let interrupted = match &item.task {
        Some(linked) if item.draft.status == BacklogStatus::InProgress => {
            Some(store.task(TaskId(linked.id))?)
        }
        _ => None,
    };
    let revival = match &interrupted {
        Some(task) => revival(store, task)?,
        None => Revival::None,
    };
    let facts = RetryFacts {
        block,
        has_parent: item.parent.is_some(),
        kind: item.kind,
        plan,
        lost_analyzer,
        stranded,
        revival,
    };
    match retry_route(&facts) {
        Err(refusal) => Err(Refusal::wrong_state(format!("#{id} {refusal}")).into()),
        Ok(RetryRoute::Resume) => interrupted.as_ref().map_or_else(
            || Err(Refusal::wrong_state(format!("#{id} has no interrupted task")).into()),
            |task| resume_now(store, env, &item, task),
        ),
        Ok(RetryRoute::Respawn) => {
            let done = match respawn(store, env, &item, old_task) {
                Ok(done) => done,
                Err(error) => {
                    if error.downcast_ref::<GoRefusal>().is_some() {
                        block_stranded(store, env, id, &error)?;
                    }
                    return Err(error);
                }
            };
            Ok(Retried {
                respawned: done.respawned,
                queue: done.pumped,
                unlinked: done.unlinked,
                uncounted: done.uncounted,
                resumed: false,
            })
        }
    }
}

/// Refuses the retry of a stranded item a task may be starting for: a live task holds its runner name, or a runner claimed
/// it less than [`CLAIM_GRACE_S`](super::items::CLAIM_GRACE_S) ago.
fn refuse_while_starting(store: &Store, item: &BacklogItem) -> Result<()> {
    let id = item.id;
    let prefixes = item.parent.map_or_else(
        || {
            vec![
                item_id_prefix(id),
                legacy_item_id_prefix(id),
                respawn_slug(id),
            ]
        },
        |epic| vec![child_id_prefix(epic, id)],
    );
    for prefix in prefixes {
        if let Some(task) = store.live_task_runner_named(&item.draft.project, &prefix)? {
            let name = store.task(task)?.name;
            return Err(
                Refusal::wrong_state(format!("#{id} task {name} already works on it")).into(),
            );
        }
    }
    if store.claimed_within(id, super::items::CLAIM_GRACE_S)? {
        return Err(Refusal::wrong_state(format!(
            "#{id} was just claimed by a runner and its task is starting: retry it later"
        ))
        .into());
    }
    Ok(())
}

/// Whether a task can be resumed at once: it is interrupted by a lost session (`tick::lost_not_ended`) and neither a pause
/// nor a lack of room holds a resume back.
///
/// # Errors
///
/// Fails when the store fails.
pub fn revival(store: &Store, task: &Task) -> Result<Revival> {
    if task.state != TaskState::Interrupted || !super::tick::lost_not_ended(store, task.id)? {
        return Ok(Revival::None);
    }
    if !super::dispatch::may_dispatch(store)? {
        return Ok(Revival::Paused);
    }
    if store.room_refusal(task.id)?.is_some() {
        return Ok(Revival::NoRoom);
    }
    Ok(Revival::Ready)
}

/// Why an interrupted task of an item is not worked on yet and when the tick resumes it, for the refusal of a start or
/// a retry; `None` when the task is not interrupted by a lost session.
///
/// # Errors
///
/// Fails when the store fails.
pub fn interrupted_note(store: &Store, task: &Task) -> Result<Option<String>> {
    let reason = match revival(store, task)? {
        Revival::None => return Ok(None),
        Revival::Paused => {
            "dispatch is paused, so the tick resumes it once dispatch runs again".to_owned()
        }
        Revival::NoRoom => {
            "its project has no room for a session now, so the tick resumes it once there is"
                .to_owned()
        }
        Revival::Ready => match super::tick::reopening(store, task)? {
            Reopening::Due => "the tick resumes it on its next pass".to_owned(),
            Reopening::Settling => "the tick resumes it in about 1 min".to_owned(),
            Reopening::Never => {
                "it was lost again soon after it was reopened, so headwork asks you what to do"
                    .to_owned()
            }
        },
    };
    Ok(Some(format!(
        "task {} is interrupted: its session was lost; {reason}, or resume it now with `backlog retry`",
        task.name
    )))
}

/// Resumes the interrupted task of an item in a fresh session at once, and records the `auto-resume` event.
fn resume_now(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    task: &Task,
) -> Result<Retried> {
    reopen(store, env, task, &format!("#{}", item.id))?;
    let name = task.name.to_string();
    Ok(Retried {
        respawned: Respawned {
            item: item.id,
            text: item.draft.text.clone(),
            old_task: Some(name.clone()),
            task: name,
        },
        queue: Vec::new(),
        unlinked: None,
        uncounted: None,
        resumed: true,
    })
}

/// Reopens the interrupted `task` at once on the user's word, whatever the tick's own rule says, and records the
/// `auto-resume` event; `who` names it in a refusal.
///
/// # Errors
///
/// Refused when the task cannot be reopened now, which leaves it `interrupted`; fails when its folder is gone or its items
/// ended meanwhile, and when the store fails.
pub(super) fn reopen(store: &mut Store, env: &Env<'_>, task: &Task, who: &str) -> Result<()> {
    let machine = store.machine_mode()?;
    let resumed = super::resume::resume_interrupted(store, env, task, machine)?;
    if let TaskOutcome::Skipped { reason } = &resumed.outcome {
        return Err(Refusal::wrong_state(format!("{who} was not resumed: {reason}")).into());
    }
    let detail = serde_json::to_value(&resumed.outcome)?;
    store.append_event(
        env.actor,
        Some(task.id),
        None,
        super::tick::EVENT_AUTO_RESUME,
        &detail,
    )?;
    match &resumed.outcome {
        TaskOutcome::Failed { error } | TaskOutcome::Dropped { reason: error } => {
            Err(anyhow::anyhow!("{who} could not be resumed: {error}"))
        }
        TaskOutcome::Fresh { .. }
        | TaskOutcome::Unconfirmed { .. }
        | TaskOutcome::Skipped { .. } => Ok(()),
    }
}

struct Done {
    respawned: Respawned,
    pumped: Vec<Pumped>,
    unlinked: Option<String>,
    uncounted: Option<String>,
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
        let child = epic::respawn_request(store, env, item, old.as_ref())?;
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
    let via = headwork_core::backlog::MoveVia::Spawn;
    let name = format!("{}/{}", plan.request.project, plan.request.slug);
    let incoming = env.home.root().join("incoming");
    std::fs::create_dir_all(&incoming)
        .with_context(|| format!("creating {}", incoming.display()))?;
    let stem = format!("{}-{}", plan.request.project, plan.request.slug);
    let file = write_new(&incoming, &stem, &plan.brief)?;
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: plan.request,
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: plan.epic.map(spawn::Explored::Epic),
    };
    let spawned = spawn_linked(store, env, &request, Some(item.id), via);
    remove(&file);
    let linked = match spawned {
        Ok(linked) => linked,
        Err(error) => {
            let notes = undo_failed(store, env, item.id, old_task, &name);
            return Err(if notes.is_empty() {
                error
            } else {
                error.context(format!("also: {}", notes.join("; ")))
            });
        }
    };
    let uncounted = store
        .count_respawn(item.id, old_task, linked.task.id, env.actor)
        .err()
        .map(|error| {
            format!(
                "#{} was respawned as {} but the respawn was not counted: {error}",
                item.id, linked.task.name
            )
        });
    Ok(Done {
        respawned: Respawned {
            item: item.id,
            text: item.draft.text.clone(),
            old_task: old.map(|task| task.name.to_string()),
            task: linked.task.name.to_string(),
        },
        pumped: linked.pumped,
        unlinked: linked.unlinked,
        uncounted,
    })
}

/// Drops the task a failed respawn left behind, if any, and counts the attempt; what went wrong on the way is returned.
fn undo_failed(
    store: &mut Store,
    env: &Env<'_>,
    item: i64,
    old_task: Option<TaskId>,
    name: &str,
) -> Vec<String> {
    let mut notes = Vec::new();
    match store.find_task(name) {
        Ok(Some(task)) if old_task != Some(task.id) => {
            if let Err(error) = store.drop_task(task.id, env.actor) {
                notes.push(format!("dropping {name}: {error}"));
            }
            if let Err(error) = store.count_respawn(item, old_task, task.id, env.actor) {
                notes.push(format!("counting the respawn: {error}"));
            }
        }
        Ok(_) => {}
        Err(error) => notes.push(format!("looking for {name}: {error}")),
    }
    notes
}

fn remove(file: &Path) {
    std::fs::remove_file(file).ok();
}

fn item_plan(store: &Store, env: &Env<'_>, item: &BacklogItem, old: Option<&Task>) -> Result<Plan> {
    let stored = store.backlog_plan(item.id)?;
    let brief = stored
        .brief
        .clone()
        .filter(|brief| !brief.trim().is_empty())
        .or_else(|| old.and_then(task_brief))
        .ok_or_else(|| Refusal::wrong_state(format!("#{} has no stored brief", item.id)))?;
    let kept_merge = match old {
        Some(task) if store.merge_chosen_by_user(task.id)? => Some(task.merge),
        _ => None,
    };
    let defaults = PlannedDefaults {
        kind: old.map_or(DEFAULT_CHILD_KIND, |task| task.kind.as_str()),
        model: old.map(|task| task.model),
        in_main: old.is_some_and(|task| task.in_main),
        merge: kept_merge,
        item: item.id,
        decided_by: DecidedBy::Judged,
    };
    let base = old.map_or_else(
        || respawn_slug(item.id),
        |task| task.name.slug().as_str().to_owned(),
    );
    let plan = with_old_keep(&stored, old);
    let request = planned_request(store, env, &item.draft.project, &plan, &defaults, &base)?;
    Ok(Plan {
        request,
        brief,
        epic: None,
    })
}

/// The slug of a respawn of item `id` that has no lost task to take one from.
fn respawn_slug(id: i64) -> String {
    format!("backlog-{id}")
}

/// The brief a task was spawned from, read from its file, when the file is still there and not empty.
fn task_brief(task: &Task) -> Option<String> {
    std::fs::read_to_string(&task.brief_path)
        .ok()
        .filter(|brief| !brief.trim().is_empty())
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

/// The part of [`settle`] a dispatch pause allows: it lists what came back and blocks what has no live task, but
/// respawns nothing and runs neither the queue nor the epic runner.
pub fn settle_paused(store: &mut Store, env: &Env<'_>, tasks: &[ResumedTask]) -> ResumeBacklog {
    let mut out = ResumeBacklog {
        section: BacklogSection::default(),
        pumped: Vec::new(),
    };
    if let Err(error) = in_progress(store, env, tasks, &mut out.section) {
        out.section
            .errors
            .push(format!("listing the items in progress: {error:#}"));
    }
    out
}
