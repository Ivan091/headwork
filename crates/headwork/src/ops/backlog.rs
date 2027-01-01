//! The backlog list in the store (`docs/backlog.md`): the changes the CLI and the tools make.

use std::fmt::Write as _;

use anyhow::{Result, bail};
use headwork_core::backlog::{
    self, AnalysisBrief, BacklogActor, BacklogDate, BacklogDraft, BacklogItem, BacklogOwner,
    BacklogStatus, BlockReason, DepNeeds, ItemBrief, ItemKind, ItemStatus, LimitedField,
    LinkedTask, LoopChange, LoopSpec, MoveVia, OutputKind, Relation, Target, TaskHolds, TooLong,
    analysis_brief, analysis_slug, block_note_from_error, check_length, child_refusal, clean_note,
    item_brief, item_slug, runner_brief,
};
use headwork_core::config::ProjectConfig;
use headwork_core::wip::ColumnKey;
use headwork_core::{
    Actor, Config, DecidedBy, EXPLORE_KIND, ProjectName, TaskRequest, TaskState, user_go,
};
use headwork_store::{
    BacklogEdit, BacklogFilter, BacklogMove, DeskPlan, DeskPlanRequest, ItemPlan, ItemShape,
    PlannedAdd, Store, Task, TaskId,
};
use serde::Serialize;

use super::Env;
use super::epic::{
    BriefOf, DEFAULT_CHILD_KIND, PlanFields, PlannedDefaults, analysis_file, free_slug, go_checked,
    planned_request, spawn_with_brief, user_only_note,
};
use super::limits::Overshoot;
use super::refusal::Refusal;
use super::spawn::{Outcome, Pumped, SpawnRequest, spawn_on_item, spawn_with_own_item};

/// An item to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddRequest {
    /// The area heading.
    pub project: String,
    /// The item text; date groups in it become the fields and a `For you:` prefix the owner, as in an import.
    pub text: String,
    /// The short title, at most 70 characters; taken from the first clause of the text when absent.
    pub title: Option<String>,
    /// A `###` subheading.
    pub section: Option<String>,
    /// Who acts; the user when the text starts with `For you:`, an agent otherwise, when absent.
    pub owner: Option<BacklogOwner>,
    /// The first day it may start.
    pub not_before: Option<BacklogDate>,
    /// The day it is due.
    pub due: Option<BacklogDate>,
    /// Sub-bullets.
    pub notes: Vec<String>,
    /// An epic or an item, the epic it belongs to and the items it waits for.
    pub shape: ItemShape,
}

/// Items a change touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// The items, one line each.
    pub items: Vec<String>,
    /// The task a start spawned from the item's stored plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned: Option<Started>,
    /// Why the start of an analyzed item spawned no task after it moved, when it failed: the item stays in progress, and
    /// `backlog start` spawns its task from the plan (or `spawn --backlog` links one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawn_failed: Option<String>,
    /// What the queue pump after the start of an epic started (the epic runner's children).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<Pumped>,
    /// The warning of a manual start that went past the In progress limit ([`super::limits::Overshoot`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wip_over: Option<String>,
    /// The warning of a start now of a headwork item that carries no `Number:` line (`docs/feature-test.md`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number_missing: Option<String>,
}

impl Change {
    /// The change as text: the item lines, what a start spawned, then what the queue pump started.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.items {
            out.push_str(line);
            out.push('\n');
        }
        if let Some(spawned) = &self.spawned {
            out.push_str(&spawned.text());
        }
        if let Some(why) = &self.spawn_failed {
            let _infallible = writeln!(
                out,
                "no task was spawned: {why}; the item stays in progress, and `backlog start` spawns its task from the plan \
                 (or `spawn --backlog` links one)"
            );
        }
        for pumped in &self.queue {
            out.push_str(&pumped_line(pumped));
            out.push('\n');
        }
        if let Some(text) = &self.wip_over {
            out.push_str(text);
            out.push('\n');
        }
        if let Some(text) = &self.number_missing {
            out.push_str(text);
            out.push('\n');
        }
        out
    }
}

fn pumped_line(pumped: &Pumped) -> String {
    match &pumped.outcome {
        Outcome::Started { surface } => format!("started {} ({surface})", pumped.name),
        Outcome::Waiting { reason } => format!("{} waits: {reason}", pumped.name),
        Outcome::Unconfirmed { error } => {
            format!("{} start not confirmed yet: {error}", pumped.name)
        }
        Outcome::Failed { error } => format!("{} failed: {error}", pumped.name),
        Outcome::Errored { error, .. } => format!("{} errored: {error}", pumped.name),
    }
}

/// A task spawned for a backlog item: an analyzer, or the task a start spawns from the item's stored plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Started {
    /// The item.
    pub item: i64,
    /// The task's name.
    pub task: String,
    /// Its state: queued, or already spawning.
    pub state: TaskState,
    /// The analysis file: on an analyzer's `Writes:` line, or named in a started task's brief.
    pub plan: Option<String>,
    /// The queued tasks the spawn started.
    pub queue: Vec<Pumped>,
    /// Why the user's note was not added to the item after the analyzer started; the brief quotes it all the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_failed: Option<String>,
}

impl Started {
    pub(crate) fn of(item: i64, plan: Option<String>, spawned: LinkedSpawn) -> Self {
        Self {
            item,
            task: spawned.task.name.to_string(),
            state: spawned.task.state,
            plan,
            queue: spawned.pumped,
            note_failed: None,
        }
    }

    /// The spawn as text lines.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = format!("task {} {} for #{}", self.task, self.state, self.item);
        if let Some(plan) = &self.plan {
            let _infallible = write!(out, ", analysis {plan}");
        }
        out.push('\n');
        if let Some(why) = &self.note_failed {
            let _infallible = writeln!(out, "the note was not added to #{}: {why}", self.item);
        }
        out
    }
}

/// The change of `items`.
pub(super) fn changed(items: &[BacklogItem]) -> Change {
    Change {
        items: items.iter().map(BacklogItem::line).collect(),
        spawned: None,
        spawn_failed: None,
        queue: Vec::new(),
        wip_over: None,
        number_missing: None,
    }
}

/// Adds an item. The text is read the way a backlog line is read: date groups in it become the fields (an
/// explicit date wins) and a leading `For you:` becomes the owner (an explicit owner wins).
///
/// # Errors
///
/// Fails when a field cannot be written to the file (empty, several lines, a project that starts with `#`, Done or
/// Dropped) or the store fails.
pub fn add(store: &mut Store, env: &Env<'_>, request: &AddRequest) -> Result<Change> {
    add_for(store, env, request, backlog_actor(env.actor), None)
}

/// [`add`] for an exploration: the `backlog-added` event carries `task`.
///
/// # Errors
///
/// As [`add`].
pub fn add_for(
    store: &mut Store,
    env: &Env<'_>,
    request: &AddRequest,
    mover: BacklogActor,
    task: Option<TaskId>,
) -> Result<Change> {
    let item = add_item_for(store, env, request, mover, task)?;
    Ok(changed(&[item]))
}

/// [`add_for`] without the export: the item it added.
///
/// # Errors
///
/// As [`add_for`].
pub fn add_item_for(
    store: &mut Store,
    env: &Env<'_>,
    request: &AddRequest,
    mover: BacklogActor,
    task: Option<TaskId>,
) -> Result<BacklogItem> {
    check_request_lengths(request)?;
    check_keep_plan(env, &request.shape.plan)?;
    check_installable(store, env, &request.shape.installed)?;
    let title = request
        .title
        .as_deref()
        .map(backlog::check_title)
        .transpose()?;
    let draft = draft_of(store, request)?;
    let item = store.add_backlog_item_shaped(&draft, env.actor, mover, task, &request.shape)?;
    let Some(title) = title else {
        return Ok(item);
    };
    let titled = BacklogEdit {
        title: Some(title),
        ..BacklogEdit::default()
    };
    Ok(store.edit_backlog_item(item.id, &titled, env.actor)?)
}

/// Refuses a plan that sets `keep` or a loop (whose task is a standing session) for an actor that is not the user, the console
/// or the desk (`keep-not-user`).
///
/// # Errors
///
/// A guard refusal naming the rule `keep-not-user`.
pub(super) fn check_keep_plan(env: &Env<'_>, plan: &ItemPlan) -> Result<()> {
    if plan.loop_spec.is_some() {
        super::standing::check_may_loop(env.actor)?;
        if plan.keep == Some(false) {
            return Err(Refusal::bad_input(LOOP_IS_KEPT).into());
        }
    }
    if plan.keep == Some(true) {
        super::standing::check_may_keep(env.actor)?;
    }
    Ok(())
}

const LOOP_IS_KEPT: &str = "an improvement loop's task is a standing session: `keep` stays on while the item has a loop; \
                            `loop off` ends both";

/// [`check_keep_plan`] for an edit of item `id`, which also gates the end of a loop and refuses to take `keep` from one.
fn check_keep_edit(store: &Store, env: &Env<'_>, id: i64, edit: &BacklogEdit) -> Result<()> {
    if edit.loop_change != LoopChange::Stay {
        super::standing::check_may_loop(env.actor)?;
    }
    check_keep_plan(env, &edit.plan)?;
    if edit.plan.keep == Some(false) {
        let looped = match edit.loop_change {
            LoopChange::Set(_) => true,
            LoopChange::Off => false,
            LoopChange::Stay => store.backlog_plan(id)?.loop_spec.is_some(),
        };
        if looped {
            return Err(Refusal::bad_input(LOOP_IS_KEPT).into());
        }
    }
    Ok(())
}

/// Plans item `id` to start as a standing session (`keep`): its next spawn, and each respawn, sets `keep` on the task.
/// The user's word only: the actor must be the user, the console or the desk.
///
/// # Errors
///
/// A guard refusal (`keep-not-user`), or as [`edit`].
pub fn mark_keep(store: &mut Store, env: &Env<'_>, id: i64) -> Result<KeepMark> {
    super::standing::check_may_keep(env.actor)?;
    let mark = KeepMark {
        kept: store.backlog_plan(id)?.keep == Some(true),
        task: store.backlog_item(id)?.task.map(|task| task.id),
    };
    if store.backlog_plan(id)?.close == Some(headwork_core::CloseMode::Silent) {
        return Err(Refusal::bad_input(
            "keep is refused with close `silent`: a standing session never closes silently; plan `close` confirm or auto",
        )
        .into());
    }
    let keep = BacklogEdit {
        plan: ItemPlan {
            keep: Some(true),
            ..ItemPlan::default()
        },
        ..BacklogEdit::default()
    };
    edit(store, env, id, &keep)?;
    Ok(mark)
}

/// What item held before [`mark_keep`], for [`undo_refused_keep`].
#[derive(Debug, Clone, Copy)]
pub struct KeepMark {
    kept: bool,
    task: Option<i64>,
}

/// Takes a [`mark_keep`] back when the start it was made for was refused: the item keeps the `keep` it had, unless a new
/// task of it exists already.
///
/// # Errors
///
/// As [`edit`].
pub fn undo_refused_keep(store: &mut Store, env: &Env<'_>, id: i64, mark: KeepMark) -> Result<()> {
    if mark.kept || store.backlog_item(id)?.task.map(|task| task.id) != mark.task {
        return Ok(());
    }
    let unkeep = BacklogEdit {
        plan: ItemPlan {
            keep: Some(false),
            ..ItemPlan::default()
        },
        ..BacklogEdit::default()
    };
    edit(store, env, id, &unkeep).map(|_| ())
}

/// Checks the fields of `request` against the length rule (`headwork_core::backlog::limits`): the same refusal for the
/// CLI, the worker, lead and explorer tools and the console tools.
///
/// # Errors
///
/// A bad-input refusal naming the field, its length, the cap and the way out.
pub fn check_request_lengths(request: &AddRequest) -> Result<()> {
    let fields = [
        (LimitedField::Text, Some(request.text.as_str())),
        (LimitedField::Title, request.title.as_deref()),
        (LimitedField::Section, request.section.as_deref()),
        (LimitedField::Brief, request.shape.plan.brief.as_deref()),
    ];
    for (field, text) in fields {
        if let Some(text) = text {
            check_length(field, text).map_err(too_long)?;
        }
    }
    for note in &request.notes {
        check_length(LimitedField::Note, note).map_err(too_long)?;
    }
    check_loop_lengths(request.shape.plan.loop_spec.as_deref())
}

/// Checks the fields `edit` writes against the length rule; a field the edit leaves alone is not checked, so an item
/// stored over a cap stays editable.
///
/// # Errors
///
/// A bad-input refusal naming the field, its length, the cap and the way out.
pub fn check_edit_lengths(edit: &BacklogEdit) -> Result<()> {
    let fields = [
        (LimitedField::Text, edit.text.as_deref()),
        (LimitedField::Title, edit.title.as_deref()),
        (LimitedField::Other("project"), edit.project.as_deref()),
        (LimitedField::Note, edit.append.as_deref()),
        (LimitedField::Brief, edit.plan.brief.as_deref()),
        (
            LimitedField::Other("task_kind"),
            edit.plan.task_kind.as_deref(),
        ),
        (
            LimitedField::Section,
            edit.section.as_ref().and_then(Option::as_deref),
        ),
    ];
    for (field, text) in fields {
        if let Some(text) = text {
            check_length(field, text).map_err(too_long)?;
        }
    }
    check_loop_lengths(edit.loop_change.spec())
}

fn check_loop_lengths(spec: Option<&LoopSpec>) -> Result<()> {
    let Some(spec) = spec else {
        return Ok(());
    };
    check_length(LimitedField::Other("loop"), spec.goal()).map_err(too_long)?;
    if let Some(metric) = spec.metric() {
        check_length(LimitedField::Other("loop_metric"), metric).map_err(too_long)?;
    }
    Ok(())
}

fn too_long(error: TooLong) -> anyhow::Error {
    Refusal::bad_input(error.to_string()).into()
}

/// The draft of a new item as `request` says: the text read as an import reads a line, the owner defaulting to the agent.
///
/// # Errors
///
/// Fails when the store cannot tell the day.
pub(super) fn draft_of(store: &Store, request: &AddRequest) -> Result<BacklogDraft> {
    let found = BacklogDraft::from_line(request.project.trim(), &request.text);
    let today = store.backlog_today()?;
    Ok(BacklogDraft {
        section: request
            .section
            .as_deref()
            .map(|section| section.trim().to_owned()),
        notes: request.notes.iter().map(|note| clean_note(note)).collect(),
        owner: request.owner.unwrap_or(found.owner),
        added: found.added.or(Some(today)),
        not_before: request.not_before.clone().or(found.not_before),
        due: request.due.clone().or(found.due),
        ..found
    })
}

/// Makes `id` depend on each of `deps`, in one transaction (all or nothing), and exports. An item in the backlog is blocked for
/// `depends` while a dependency is not done.
///
/// # Errors
///
/// Fails when a worker asks (only the user order the backlog), the dependency guard refuses (itself, an
/// item not in the backlog or blocked, a blocked item that does not return to the backlog, a cancelled dependency, a
/// cycle) or the store fails; nothing changes then.
pub fn depend(store: &mut Store, env: &Env<'_>, id: i64, deps: &[i64]) -> Result<Change> {
    depend_needing(store, env, id, deps, DepNeeds::Merged)
}

/// As [`depend`], each dependency waited for until `needs`: merged, or merged and installed in headwork.
///
/// # Errors
///
/// As [`depend`]; an `installed` edge is also refused on an item outside the project headwork installs from.
pub fn depend_needing(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    deps: &[i64],
    needs: DepNeeds,
) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not change dependencies: ask the user").into());
    }
    if needs == DepNeeds::Installed {
        check_installable(store, env, deps)?;
    }
    let item = store.add_backlog_dependencies_needing(id, deps, needs, env.actor, None)?;
    Ok(changed(&[item]))
}

/// Refuses an `installed` edge on any of `deps` that is an epic or not an item of the project headwork installs from.
///
/// # Errors
///
/// Fails naming the dependency, or when an item is unknown.
pub fn check_installable(store: &Store, env: &Env<'_>, deps: &[i64]) -> Result<()> {
    for dep in deps {
        let item = store.backlog_item(*dep)?;
        super::installs::check_installable(env, &item)?;
    }
    Ok(())
}

/// Removes the dependency of `id` on `dep` and exports; the item's dependency block is settled again: unblocked when nothing
/// is left to wait for, else blocked for the dependency that still waits.
///
/// # Errors
///
/// Fails when a worker asks, `id` does not depend on `dep`, or the store fails.
pub fn undepend(store: &mut Store, env: &Env<'_>, id: i64, dep: i64) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not change dependencies: ask the user").into());
    }
    let item = store.remove_backlog_dependency(id, dep, env.actor, None)?;
    Ok(changed(&[item]))
}

/// Puts item `id` right before item `before`, or last, in the backlog's order: the order of the export, the board and the
/// item runner's starts.
///
/// # Errors
///
/// Fails when a worker asks, an item is unknown, both are one item, or the store fails.
pub fn order(store: &mut Store, env: &Env<'_>, id: i64, before: Option<i64>) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not order the backlog: ask the user").into());
    }
    let item = store.order_backlog_item(id, before, env.actor)?;
    Ok(changed(&[item]))
}

/// Relates two items as `relation` says and exports: a note line on each, none added twice.
///
/// # Errors
///
/// Fails when a worker asks, an item is unknown, both are one item, or the store fails.
pub fn relate(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    other: i64,
    relation: Relation,
) -> Result<Change> {
    if backlog_actor(env.actor) == BacklogActor::Worker {
        return Err(Refusal::guard("a worker does not relate items: ask the user").into());
    }
    let items = store.relate_backlog_items(id, other, relation, env.actor)?;
    Ok(changed(&<[BacklogItem; 2]>::from(items)))
}

/// The other item and the relation of `--see-also` or `--duplicate-of`, exactly one of which is given.
///
/// # Errors
///
/// Fails when both or neither are given.
pub fn relation_of(see_also: Option<i64>, duplicate_of: Option<i64>) -> Result<(i64, Relation)> {
    match (see_also, duplicate_of) {
        (Some(other), None) => Ok((other, Relation::SeeAlso)),
        (None, Some(other)) => Ok((other, Relation::DuplicateOf)),
        _ => bail!("give one of `see_also` (`--see-also`) and `duplicate_of` (`--duplicate-of`)"),
    }
}

/// Who moves an item for the guard, from who acts.
///
/// The actor comes from the store's row of `HEADWORK_SESSION` ([`Identity`](super::identity::Identity)): the CLI with no
/// session is the user, a worker, or a session the store does not know, is a worker, and the tick and hooks are headwork.
#[must_use]
pub const fn backlog_actor(actor: Actor) -> BacklogActor {
    BacklogActor::from_actor(actor, false)
}

fn project_known(config: &Config, project: &str) -> bool {
    config
        .projects
        .keys()
        .any(|name| name.to_string() == project)
}

/// Moves an item through the status guard and exports.
///
/// The actor is [`backlog_actor`] of who acts, `actor_task` the acting worker's own task (a worker moves only the item
/// linked to it), and a start needs the item's project to be one headwork runs.
///
/// # Errors
///
/// Fails when the item is unknown, the guard refuses the move (its reason is the message), or the store fails.
pub fn move_item(
    store: &mut Store,
    env: &Env<'_>,
    actor_task: Option<TaskId>,
    id: i64,
    target: Target,
    reason: Option<&str>,
) -> Result<Change> {
    let before = store.backlog_item(id)?;
    let has_project = project_known(env.config, &before.draft.project);
    if target == Target::Cancelled {
        drop_live_task(store, env, &before, reason)?;
    }
    let request = BacklogMove {
        actor_task,
        ..BacklogMove::new(target, backlog_actor(env.actor), env.actor, has_project)
            .with_reason(reason.map(str::trim).filter(|reason| !reason.is_empty()))
    };
    let item = store.move_backlog_item(id, &request)?;
    Ok(changed(&[item]))
}

/// Drops the live task of an item about to be cancelled, through the checked drop and close, so the cancel that follows
/// finds no live task. Nothing is dropped when the cancel itself would be refused (the item is not open).
/// A close that fails after the drop leaves the item blocked as `task_lost`, and a second cancel finishes the job.
fn drop_live_task(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    reason: Option<&str>,
) -> Result<()> {
    let Some(task) = item.task.as_ref().filter(|task| task.is_live()) else {
        return Ok(());
    };
    super::sandbox::refuse_outside(
        env.home,
        "cancelling an item a live task works on (its task is closed)",
    )?;
    if !item.draft.status.is_open() {
        return Err(Refusal::wrong_state(format!(
            "it is {}: only an open item is cancelled",
            item.draft.status.kind()
        ))
        .into());
    }
    let reason = reason.map(str::trim).filter(|reason| !reason.is_empty());
    let id = TaskId(task.id);
    store.drop_task(id, env.actor)?;
    store.append_event(
        env.actor,
        Some(id),
        None,
        "drop-reason",
        &serde_json::json!({ "user_words": reason.unwrap_or("backlog item cancelled"), "item": item.id }),
    )?;
    super::close::close(store, env, id, None)?;
    Ok(())
}

/// Marks an item done today with a note, and exports; refused while a live task works on it.
///
/// # Errors
///
/// As [`move_item`].
pub fn finish(store: &mut Store, env: &Env<'_>, id: i64, note: Option<&str>) -> Result<Change> {
    move_item(store, env, None, id, Target::Done, note)
}

/// Cancels an item today with a reason, and exports; refused while a live task works on it, and without a reason where one is needed.
///
/// # Errors
///
/// As [`move_item`].
pub fn cancel(store: &mut Store, env: &Env<'_>, id: i64, reason: Option<&str>) -> Result<Change> {
    move_item(store, env, None, id, Target::Cancelled, reason)
}

/// Starts an item (`docs/backlog.md`, section 15): backlog to in progress.
///
/// It is [`start_item`], then for an analyzed epic of an agent the queue pump, so the epic runner starts its ready
/// children. A refusal of the user-only check also blocks an item left in progress with no task (`block_stranded`);
/// the item runner, which calls [`start_item`], blocks its own claims.
///
/// # Errors
///
/// As [`start_item`].
pub fn start(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    let runs_epic = item.kind == ItemKind::Epic
        && item.parent.is_none()
        && item.draft.owner != BacklogOwner::User
        && store.item_analyzed(id)?;
    let over = if item.kind == ItemKind::Epic {
        None
    } else {
        Overshoot::check(store)?
    };
    let mut change = match start_item(store, env, id) {
        Ok(change) => change,
        Err(error) => {
            if error.downcast_ref::<user_go::GoRefusal>().is_some() {
                block_stranded(store, env, id, &error)?;
            }
            return Err(explain_interrupted(store, id, error));
        }
    };
    if runs_epic {
        change.queue = super::spawn::pump(store, env)?;
    }
    change.wip_over = over
        .map(|over| over.record(store, env, "start", Some(id)))
        .transpose()?;
    Ok(change)
}

/// A refused start of an item whose task "already works on it" while that task is interrupted by a lost session: the
/// refusal says why it does not run and when the tick resumes it; any other error is returned as it was.
fn explain_interrupted(store: &Store, id: i64, error: anyhow::Error) -> anyhow::Error {
    if !format!("{error:#}").contains("already works on it") {
        return error;
    }
    let note = store
        .backlog_item(id)
        .ok()
        .and_then(|item| item.task)
        .and_then(|linked| store.task(TaskId(linked.id)).ok())
        .and_then(|task| {
            super::resume_backlog::interrupted_note(store, &task)
                .ok()
                .flatten()
        });
    match note {
        Some(note) => Refusal::wrong_state(format!("{error:#}: {note}")).into(),
        None => error,
    }
}

/// A start without the queue pump: what [`start`] and [`approve_item`] do to the item, and what the item runner does
/// after its claim.
///
/// The guard refuses an item never analyzed, except the user's own (`For you`), which only moves. An analyzed epic moves
/// to in progress (its plan exists; its runner starts the children in the next pump); an analyzed plain item spawns its
/// task from its stored plan ([`spawn_planned`]), linked to it, also when it is already in progress with no task.
///
/// # Errors
///
/// Refuses an epic's child its runner would start, and as [`move_item`]; for a plain item or a skipped child, as
/// [`spawn_planned`].
pub fn start_item(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    if let Some(parent) = item.parent {
        return start_child_by_hand(store, env, &item, parent);
    }
    if item.draft.owner == BacklogOwner::User
        || !store.item_analyzed(id)?
        || item.kind == ItemKind::Epic
    {
        return move_item(store, env, None, id, Target::InProgress, None);
    }
    spawn_item(store, env, &item)
}

/// The user's start of epic child `item`: only a child the runner skipped ([`child_refusal`]) starts this way, from its
/// stored plan; any other waits for its runner.
fn start_child_by_hand(
    store: &mut Store,
    env: &Env<'_>,
    item: &BacklogItem,
    parent: i64,
) -> Result<Change> {
    let id = item.id;
    let plan = store.backlog_plan(id)?;
    let skipped = child_refusal(env.config, &item.draft.project, plan.task_kind.as_deref());
    if skipped.is_none() || item.draft.owner == BacklogOwner::User {
        let next = if store.backlog_item(parent)?.draft.status.kind() == ItemStatus::InProgress {
            format!(
                "#{parent} is started already: this child starts when its dependencies are done and there is room"
            )
        } else {
            format!("start #{parent} (`backlog start {parent}`, `backlog_start`)")
        };
        return Err(Refusal::guard(format!(
            "#{id} belongs to epic #{parent}: its runner starts it once the epic is started; {next}"
        ))
        .into());
    }
    spawn_item(store, env, item)
}

/// [`spawn_planned`] of `item`, as the change of the item it linked.
fn spawn_item(store: &mut Store, env: &Env<'_>, item: &BacklogItem) -> Result<Change> {
    let started = spawn_planned(store, env, item)?;
    let item = store.backlog_item(item.id)?;
    let mut change = changed(&[item]);
    change.spawned = Some(started);
    Ok(change)
}

/// The user's Start: the approval of an analysis under review (its [`unblock`]), else a [`start`] (whose
/// guard refuses an idea never analyzed).
///
/// # Errors
///
/// As [`unblock`] or [`start`].
pub fn start_or_approve(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    if store.analysis_blocked(id)? {
        let over = Overshoot::check(store)?;
        let mut change = unblock(store, env, id)?;
        change.wip_over = over
            .map(|over| over.record(store, env, "approve", Some(id)))
            .transpose()?;
        Ok(change)
    } else {
        start(store, env, id)
    }
}

/// The reason the `backlog-moved` event of a [`start_now`] carries: the user's go in place of an analysis.
pub const START_NOW_REASON: &str = "start now: the user's go, no analysis";

/// Refuses a start of item `id` while `task` works on it.
pub(crate) fn refuse_started(id: i64, task: Option<&LinkedTask>) -> Result<()> {
    task.map_or(Ok(()), |task| {
        Err(Refusal::wrong_state(format!(
            "#{id} is started already: task {} already works on it",
            task.name
        ))
        .into())
    })
}

/// The user's "Start now": the go on an item never analyzed, with no analysis in between.
///
/// It spawns a plain task for the item from the user's own fields (the plan stored when the ticket was added or edited:
/// kind, model, review, close mode, merge mode, effort) and the flag table for every flag left out
/// (`docs/decisions/2026-12-07-start-now.md`). The brief is the stored one, else [`item_brief`] with no analysis. The
/// task is linked by a move of [`MoveVia::StartNow`], and a planned review is recorded as decided by the user. An item
/// that was analyzed keeps its own path ([`start_or_approve`]).
///
/// # Errors
///
/// A [`Refusal`] when the item is an epic, an epic's child, the user's own item, waits for a dependency not done, is held
/// by a future `not_before`, is not in the backlog, was already analyzed, is of a kind `[dispatch] start_now_kinds` does
/// not list (a main-only kind included), or is in a project headwork does not run; else as [`spawn_linked`].
pub fn start_now(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    if let Some(parent) = item.parent {
        return Err(Refusal::guard(format!(
            "#{id} belongs to epic #{parent}: its runner starts it once #{parent} is started (`backlog start {parent}`, \
             `backlog_start`)"
        ))
        .into());
    }
    if item.kind == ItemKind::Epic {
        return Err(Refusal::guard(format!(
            "#{id} is an epic: analyze it first (`backlog analyze {id}`, `backlog_analyze`), its runner starts its parts"
        ))
        .into());
    }
    if item.draft.owner == BacklogOwner::User {
        return Err(Refusal::guard(format!(
            "#{id} is for you, not for an agent: there is no task to start"
        ))
        .into());
    }
    let mut waiting = Vec::new();
    for dep in &item.deps {
        if store.backlog_item(*dep)?.draft.status.kind() != ItemStatus::Done {
            waiting.push(format!("#{dep}"));
        }
    }
    if !waiting.is_empty() {
        return Err(Refusal::guard(format!(
            "#{id} waits for {}: Start now does not skip an open dependency",
            waiting.join(", ")
        ))
        .into());
    }
    if let Some(from) = &item.draft.not_before
        && *from > store.backlog_today()?
    {
        return Err(Refusal::guard(format!(
            "#{id} is held until {from}: Start now does not skip a `not_before` date"
        ))
        .into());
    }
    refuse_started(item.id, item.task.as_ref().filter(|task| task.is_live()))?;
    if item.draft.status.kind() != ItemStatus::Backlog {
        return Err(Refusal::wrong_state(format!(
            "#{id} is {}: Start now takes an item in the backlog; unblock or reopen it first (`backlog_unblock`, \
             `backlog_reopen`)",
            item.draft.status.kind()
        ))
        .into());
    }
    if store.analysis_logged(id)? {
        return Err(Refusal::wrong_state(format!(
            "#{id} was analyzed: Start takes it from its plan"
        ))
        .into());
    }
    let plan = store.backlog_plan(id)?;
    let kind = plan.task_kind.as_deref().unwrap_or(DEFAULT_CHILD_KIND);
    let main_only = planned_item_project(env.config, &item.draft.project)?.is_main_only(kind);
    if !env.config.dispatch.allows_start_now(kind) {
        let scope = if main_only { "main-only " } else { "" };
        return Err(Refusal::guard(format!(
            "a {scope}`{kind}` task is not started at once: analyze #{id} first, or list `{kind}` in \
             `[dispatch] start_now_kinds` (now {})",
            env.config.dispatch.start_now_kinds.join(", ")
        ))
        .into());
    }
    let over = Overshoot::check(store)?;
    planned_item_project(env.config, &item.draft.project)?;
    let number_missing = super::analysis::require_number(store, &item)
        .err()
        .map(|refusal| format!("warning: {refusal}; started anyway (`docs/feature-test.md`)"));
    let request = planned_item_request_by(store, env, &item, &plan, DecidedBy::User)?;
    let brief = plan
        .brief
        .filter(|brief| !brief.trim().is_empty())
        .unwrap_or_else(|| {
            item_brief(&ItemBrief {
                id,
                text: &item.draft.text,
                notes: &item.draft.notes,
                project: &item.draft.project,
                analysis: None,
                analysis_output: None,
            })
        });
    let brief = runner_brief(&brief, None);
    let spawned = spawn_with_brief(store, env, request, &brief, (id, None, MoveVia::StartNow))?;
    let mut change = changed(&[store.backlog_item(id)?]);
    change.spawned = Some(Started::of(id, None, spawned));
    change.number_missing = number_missing;
    change.wip_over = over
        .map(|over| over.record(store, env, "start-now", Some(id)))
        .transpose()?;
    Ok(change)
}

/// The plan the user made with the desk or a console, stored with the go in one transaction (`Store::plan_at_desk`,
/// `docs/decisions/2026-12-16-planned-items-start-at-once.md`).
///
/// `session` is the acting console or desk session: the guard goes only on a typed turn of it. The brief and the flags in
/// `fields` are checked as an analyzer's `analysis_brief` is (a standalone brief with no `Writes:` line, a known kind and
/// model, no user-only command the item's kind may not name), and the kind must be listed in `[dispatch] start_now_kinds`
/// and not be main only in the item's project. The item stays in the backlog with its go; the item runner starts it.
///
/// # Errors
///
/// A refusal when the fields are invalid, the project is not one headwork runs, the brief names a user-only command, or the
/// guard refuses the plan; else the store's error.
pub fn plan_at_desk(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    session: &str,
    fields: &PlanFields,
) -> Result<Change> {
    if fields.loop_change == LoopChange::Off {
        return Err(Refusal::bad_input(
            "a planned go does not end a loop: end it with `loop off` on an edit",
        )
        .into());
    }
    let item = store.backlog_item(id)?;
    let mut plan = fields.checked_as(BriefOf::Item)?;
    let kind = plan
        .task_kind
        .get_or_insert_with(|| DEFAULT_CHILD_KIND.to_owned())
        .clone();
    let project = planned_item_project(env.config, &item.draft.project)?;
    let Some(brief) = plan.brief.clone() else {
        return Err(Refusal::guard("a planned go needs the plan's brief".to_owned()).into());
    };
    go_checked(env, &item.draft.project, &kind, &brief, BriefOf::Item)?;
    let planned = store.plan_at_desk(
        id,
        &DeskPlan {
            by: env.actor,
            has_project: true,
            request: DeskPlanRequest {
                session,
                kind: &kind,
                kind_listed: env.config.dispatch.allows_start_now(&kind),
                kind_main_only: project.is_main_only(&kind),
            },
            plan: &plan,
        },
    )?;
    Ok(changed(&[planned]))
}

/// An item added with the plan and the go of the user's own words, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAdded {
    /// The item as it stands after the pump.
    pub item: BacklogItem,
    /// The reply: `#<id> started <task>`, `#<id> waits: <why>`, `#<id> failed: <error>`, or why the add is an idea, then
    /// the pump's other lines.
    pub reply: String,
}

/// Adds an item the user planned with the desk or a console, with its plan and its go, then pumps.
///
/// The item, its plan and its go are one store transaction (`Store::add_planned_backlog_item`), and the pump starts it at
/// once when there is room (`docs/decisions/2026-12-16-planned-items-start-at-once.md`).
///
/// The brief is checked as [`plan_at_desk`] checks it, before anything is written; with none, the item's own brief
/// (`item_brief`) stands in, as in Start now. A go the guard refuses for the item's shape or kind, or for a turn the user did
/// not type, leaves a plain idea carrying the desk's brief as its `plan.brief`; the reply names the reason. A `Desk plan`
/// `plan` output holds the brief of a planned item.
///
/// # Errors
///
/// A refusal when the fields are invalid, the project is not one headwork runs or the brief names a user-only command; else
/// the store's error. Nothing is written then.
pub fn add_planned(
    store: &mut Store,
    env: &Env<'_>,
    request: &AddRequest,
    session: &str,
) -> Result<PlannedAdded> {
    check_request_lengths(request)?;
    check_keep_plan(env, &request.shape.plan)?;
    check_installable(store, env, &request.shape.installed)?;
    let own = &request.shape.plan;
    let fields = PlanFields {
        brief: own.brief.clone(),
        kind: own.task_kind.clone(),
        model: own.model.clone(),
        review: own.review.map(u64::from),
        migration: own.migration,
        scene: own.scene.clone(),
        ..PlanFields::default()
    };
    let checked = fields.checked_as(BriefOf::Item)?;
    let plan = ItemPlan {
        merge: own.merge,
        close: own.close,
        effort: own.effort,
        keep: own.keep,
        loop_spec: own.loop_spec.clone(),
        ..checked
    };
    let kind = plan
        .task_kind
        .clone()
        .unwrap_or_else(|| DEFAULT_CHILD_KIND.to_owned());
    let project = match planned_item_project(env.config, request.project.trim()) {
        Ok(project) => project,
        Err(error) => {
            let shape = ItemShape {
                plan,
                ..request.shape.clone()
            };
            let idea = AddRequest {
                shape,
                ..request.clone()
            };
            let item = add_item_for(store, env, &idea, backlog_actor(env.actor), None)?;
            return Ok(PlannedAdded {
                reply: format!(
                    "{}: added as an idea, not started: {error:#}\n",
                    item.line()
                ),
                item,
            });
        }
    };
    let draft = draft_of(store, request)?;
    let brief = plan.brief.clone().unwrap_or_else(|| {
        item_brief(&ItemBrief {
            id: 0,
            text: &draft.text,
            notes: &draft.notes,
            project: &draft.project,
            analysis: None,
            analysis_output: None,
        })
    });
    go_checked(env, &draft.project, &kind, &brief, BriefOf::Item)?;
    let shape = ItemShape {
        plan: plan.clone(),
        ..request.shape.clone()
    };
    let planned_plan = ItemPlan {
        task_kind: Some(kind.clone()),
        ..plan
    };
    let stored = store.add_planned_backlog_item(&PlannedAdd {
        draft: &draft,
        title: request.title.as_deref(),
        mover: backlog_actor(env.actor),
        shape: &shape,
        desk: DeskPlan {
            by: env.actor,
            has_project: true,
            request: DeskPlanRequest {
                session,
                kind: &kind,
                kind_listed: env.config.dispatch.allows_start_now(&kind),
                kind_main_only: project.is_main_only(&kind),
            },
            plan: &planned_plan,
        },
    })?;
    if let Some(reason) = stored.idea_because {
        return Ok(PlannedAdded {
            reply: format!(
                "{}: added as an idea, not started: {reason}\n",
                stored.item.line()
            ),
            item: stored.item,
        });
    }
    Ok(pump_planned(store, env, stored.item, session, brief))
}

/// Stores the `Desk plan` output of committed planned item `planned`, pumps and tells what became of it; a failure after the
/// commit is a line of the reply, never an error, so a retry cannot add the item twice.
fn pump_planned(
    store: &mut Store,
    env: &Env<'_>,
    planned: BacklogItem,
    session: &str,
    brief: String,
) -> PlannedAdded {
    let id = planned.id;
    let mut lines = Vec::new();
    match store.backlog_plan(id) {
        Ok(stored_plan) => {
            let plan_brief = stored_plan.brief.unwrap_or(brief);
            if let Err(error) =
                super::outputs::store_desk_plan(store, env, id, session, &plan_brief)
            {
                lines.push(format!(
                    "#{id}: the Desk plan output was not stored: {error:#}"
                ));
            }
        }
        Err(error) => lines.push(format!("#{id}: the stored plan was not read: {error:#}")),
    }
    let pumped = match super::spawn::pump(store, env) {
        Ok(pumped) => pumped,
        Err(error) => {
            lines.push(format!("the pump failed: {error:#}"));
            Vec::new()
        }
    };
    let item = store.backlog_item(id).unwrap_or(planned);
    let own_task = item.task.as_ref().map(|task| task.name.clone());
    let status = planned_status(store, env, &item, &pumped).unwrap_or_else(|error| {
        format!("#{id} was added with its go; its state was not read: {error:#}")
    });
    let mut reply = format!("{status}\n");
    for pumped in pumped
        .iter()
        .filter(|pumped| Some(&pumped.name) != own_task.as_ref())
    {
        reply.push_str(&pumped_line(pumped));
        reply.push('\n');
    }
    for line in lines {
        reply.push_str(&line);
        reply.push('\n');
    }
    PlannedAdded { item, reply }
}

/// What became of planned item `item` after the pump: `#<id> started <task>`, `#<id> start of <task> not confirmed yet:
/// <error>`, `#<id> failed: <error>` or `#<id> waits: <why>`.
fn planned_status(
    store: &Store,
    env: &Env<'_>,
    item: &BacklogItem,
    pumped: &[Pumped],
) -> Result<String> {
    let id = item.id;
    if let Some(task) = &item.task {
        let own = pumped.iter().find(|pumped| pumped.name == task.name);
        return Ok(match own.map(|pumped| &pumped.outcome) {
            Some(Outcome::Unconfirmed { error }) => {
                format!("#{id} start of {} not confirmed yet: {error}", task.name)
            }
            Some(Outcome::Failed { error }) => format!("#{id} failed: {error}"),
            Some(Outcome::Errored { error, .. }) => format!("#{id} errored: {error}"),
            Some(Outcome::Waiting { reason }) => format!("#{id} waits: {reason}"),
            Some(Outcome::Started { .. }) | None => format!("#{id} started {}", task.name),
        });
    }
    if let BacklogStatus::Blocked(block) = &item.draft.status
        && block.reason == BlockReason::TaskLost
    {
        let note = block.note.as_deref().unwrap_or("the task was lost");
        return Ok(format!("#{id} failed: {note}"));
    }
    Ok(format!("#{id} waits: {}", waits_because(store, env, item)?))
}

/// What the dependencies of `item` still hold it for, one entry each: `#<id>` for an open one, `#<id> to be installed` for
/// a done one it waits to have installed.
///
/// # Errors
///
/// Fails when the store does.
pub(super) fn dependency_waits(store: &Store, item: &BacklogItem) -> Result<Vec<String>> {
    let mut waits = Vec::new();
    for dep in &item.deps {
        if store.backlog_item(*dep)?.draft.status.kind().is_open() {
            waits.push(format!("#{dep}"));
        }
    }
    for dep in store.uninstalled_backlog_dependencies(item.id)? {
        waits.push(format!("#{dep} to be installed"));
    }
    Ok(waits)
}

/// Why planned item `item` is not started: the first that holds of the dispatch pause, an open dependency, a start hold and a
/// full In progress column.
///
/// # Errors
///
/// Fails when the store does.
pub fn waits_because(store: &Store, env: &Env<'_>, item: &BacklogItem) -> Result<String> {
    if !store.dispatch()?.is_running() {
        return Ok("dispatch paused".to_owned());
    }
    if let Some(wait) = dependency_waits(store, item)?.first() {
        return Ok(format!("waits for {wait}"));
    }
    if let Some(day) = item.draft.not_before.as_ref()
        && !store.go_candidates()?.iter().any(|go| go.id == item.id)
    {
        return Ok(format!("not before {day}"));
    }
    let holds = super::holds::plan_holds(&store.backlog_plan(item.id)?);
    if let Some(hold) = store.item_hold(&item.draft.project, &holds)? {
        return Ok(format!("held by {}", hold.holder));
    }
    let held = store.in_progress_held()?;
    let limit = store
        .column_limits()?
        .into_iter()
        .find_map(|(column, max)| (column == ColumnKey::InProgress).then_some(max.get()));
    if let Some(limit) = limit
        && held >= limit
    {
        return Ok(format!("In progress {held}/{limit}"));
    }
    if !super::dispatch::may_dispatch(store)? {
        return Ok(format!("machine mode {}", store.machine_mode()?));
    }
    if super::items::session_room(store, env)? == Some(0) {
        return Ok(format!(
            "no free session: `[watch] many_sessions` is {}",
            env.config.watch.many_sessions
        ));
    }
    if !super::kanban::wip(store)?.pull_allowed() {
        return Ok("the In progress or Needs you limit is reached".to_owned());
    }
    Ok("the item runner takes it at its next pass".to_owned())
}

/// Spawns the task of analyzed top-level item `item` from its stored plan, with the epic runner's request builder.
///
/// It takes the planned kind (`code` when unset), model and review level (`planned_request`), the stored brief (else one
/// made from the item), linked to the item by a spawn. The analysis file is named as read-only context and is never on a
/// `Writes:` line: a planned `Writes:` line is dropped (`runner_brief`), and an `explore` task, which needs a report
/// path, writes `<analysis file stem>-report.md` beside it.
///
/// # Errors
///
/// Fails when the project is not one headwork runs, a planned field does not parse, or the spawn fails.
pub fn spawn_planned(store: &mut Store, env: &Env<'_>, item: &BacklogItem) -> Result<Started> {
    let plan = store.backlog_plan(item.id)?;
    let request = planned_item_request(store, env, item, &plan)?;
    let outputs = store.item_outputs(item.id)?;
    let newest_plan = outputs.newest(OutputKind::Plan);
    let output = newest_plan.map(|output| output.id);
    let decisions = newest_plan
        .map(|output| plan_decisions(&output.meta))
        .unwrap_or_default();
    let brief = plan
        .brief
        .filter(|brief| !brief.trim().is_empty())
        .unwrap_or_else(|| {
            item_brief(&ItemBrief {
                id: item.id,
                text: &item.draft.text,
                notes: &item.draft.notes,
                project: &item.draft.project,
                analysis: None,
                analysis_output: output,
            })
        });
    let brief = match output {
        Some(output) if !brief.contains("`plan` output") => format!(
            "{}\n\nThe item's analysis, read only: the `plan` output #{output} on its ticket (`item_show` on #{})\n",
            brief.trim_end(),
            item.id
        ),
        _ => brief,
    };
    let brief = with_decisions(&runner_brief(&brief, None), &decisions);
    let spawned = spawn_with_brief(store, env, request, &brief, (item.id, None, MoveVia::Spawn))?;
    Ok(Started::of(item.id, None, spawned))
}

/// The decided proposals the analysis recorded, from its `plan` output's `meta`: one line each.
fn plan_decisions(meta: &serde_json::Value) -> Vec<String> {
    meta.get("decisions")
        .and_then(serde_json::Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| line.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `brief` with a `## Decisions` section listing what the user decided at the analysis's proposals rounds; `brief` as it is
/// when there are none or it has the section already.
fn with_decisions(brief: &str, decisions: &[String]) -> String {
    if decisions.is_empty() || brief.lines().any(|line| line.trim() == "## Decisions") {
        return brief.to_owned();
    }
    format!(
        "{}\n\n## Decisions\n\nThe user decided these at the analysis; they stand:\n\n{}\n",
        brief.trim_end(),
        decisions.join("\n")
    )
}

/// The task request of analyzed plain item `item`'s start from its stored `plan` ([`spawn_planned`]); it only reads.
///
/// # Errors
///
/// Fails when the project is not one headwork runs or a planned field does not parse.
pub(crate) fn planned_item_request(
    store: &Store,
    env: &Env<'_>,
    item: &BacklogItem,
    plan: &ItemPlan,
) -> Result<TaskRequest> {
    planned_item_request_by(store, env, item, plan, DecidedBy::Judged)
}

/// [`planned_item_request`] whose planned review is recorded as decided by `decided_by`.
///
/// # Errors
///
/// As [`planned_item_request`].
fn planned_item_request_by(
    store: &Store,
    env: &Env<'_>,
    item: &BacklogItem,
    plan: &ItemPlan,
    decided_by: DecidedBy,
) -> Result<TaskRequest> {
    let old = item
        .task
        .as_ref()
        .map(|task| store.task(TaskId(task.id)))
        .transpose()?;
    let plan = &super::epic::with_old_keep(plan, old.as_ref());
    let kind = planned_kind(plan.task_kind.clone());
    let in_main = planned_item_project(env.config, &item.draft.project)?.is_main_only(&kind);
    let defaults = PlannedDefaults {
        kind: DEFAULT_CHILD_KIND,
        model: None,
        in_main,
        merge: None,
        item: item.id,
        decided_by,
    };
    planned_request(
        store,
        env,
        &item.draft.project,
        plan,
        &defaults,
        &item_slug(item.id, &item.title, &item.draft.text, &item.draft.project),
    )
}

/// The task kind an item plans: `kind` when set, else [`DEFAULT_CHILD_KIND`].
fn planned_kind(kind: Option<String>) -> String {
    kind.unwrap_or_else(|| DEFAULT_CHILD_KIND.to_owned())
}

/// The project an analyzed plain item's start spawns its task in ([`spawn_planned`]): one headwork runs.
///
/// Every task kind starts there, a main-only one in the main checkout, whatever `[epics] kinds` says: the user's start
/// after the review is the go, not the epic runner's policy.
///
/// # Errors
///
/// Refuses a project headwork does not run.
pub(crate) fn planned_item_project<'c>(
    config: &'c Config,
    project: &str,
) -> Result<&'c ProjectConfig> {
    ProjectName::new(project.to_owned())
        .ok()
        .and_then(|name| config.project(&name))
        .ok_or_else(|| {
            Refusal::not_found(format!("`{project}` is not a project headwork runs")).into()
        })
}

/// What `backlog start-deps` did for one dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartDepResult {
    /// The dependency.
    pub item: i64,
    /// What was run for it: `Analyze`, `Start`, `Approve`, `Retry`, `Start epic #N` or `Resume`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Whether it was started.
    pub started: bool,
    /// What happened, in words, for a dependency that was started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Why it was not started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl StartDepResult {
    /// The result as a text line.
    #[must_use]
    pub fn text(&self) -> String {
        let verb = self.action.as_deref().unwrap_or("nothing");
        match (&self.refused, &self.note) {
            (Some(why), _) => format!(
                "#{} {verb}: refused: {why}
",
                self.item
            ),
            (None, Some(note)) => format!(
                "#{} {verb}: {note}
",
                self.item
            ),
            (None, None) => format!(
                "#{} {verb}
",
                self.item
            ),
        }
    }
}

/// The text of several start-deps results, one dependency after another.
#[must_use]
pub fn start_deps_text(results: &[StartDepResult]) -> String {
    results.iter().map(StartDepResult::text).collect()
}

/// Starts the dependencies of `item` that stand on its ready frontier.
///
/// Each runs on its own ([`super::dep_view::frontier`]): what its state allows ([`headwork_core::backlog::DepAction`]) runs
/// through the op that action names, and one refusal does not stop the others.
///
/// Without `ids` it runs the whole frontier minus the paused and the held. With `ids` it runs just those, in that order; a
/// paused one is resumed, a held one is refused. Two children of one epic start the epic once.
///
/// # Errors
///
/// A [`Refusal`] before anything runs when the item is unknown or an id is not on its frontier; each dependency's own failure
/// is its result's refusal.
pub fn start_deps(
    store: &mut Store,
    env: &Env<'_>,
    item: i64,
    ids: Option<&[i64]>,
) -> Result<Vec<StartDepResult>> {
    store.backlog_item(item)?;
    let frontier = super::dep_view::frontier(store, item)?;
    let chosen: Vec<&super::dep_view::FrontierDep> = match ids {
        None => frontier
            .iter()
            .filter(|dep| dep.state.action.is_some() && dep.state.skip.is_none())
            .collect(),
        Some(ids) => ids
            .iter()
            .map(|id| {
                frontier
                    .iter()
                    .find(|dep| dep.item.id == *id)
                    .ok_or_else(|| {
                        Refusal::bad_input(format!(
                            "#{id} is not on the frontier of #{item}: only a dependency that waits for nothing open itself is started"
                        ))
                    })
            })
            .collect::<Result<_, _>>()?,
    };
    let mut epics_started: Vec<i64> = Vec::new();
    let mut results = Vec::with_capacity(chosen.len());
    for dep in chosen {
        let id = dep.item.id;
        let action = dep.state.action;
        let verb = action.map(backlog::DepAction::verb);
        let held = dep.state.skip.as_deref().filter(|skip| *skip != "paused");
        let outcome = match (action, held) {
            (None, _) => Err(anyhow::anyhow!(
                "nothing starts it: it is {}",
                dep.state.label
            )),
            (Some(_), Some(held)) => Err(anyhow::anyhow!("it is {held}")),
            (Some(action), None) => run_dep_action(store, env, id, action, &mut epics_started),
        };
        results.push(match outcome {
            Ok(note) => StartDepResult {
                item: id,
                action: verb,
                started: true,
                note,
                refused: None,
            },
            Err(error) => StartDepResult {
                item: id,
                action: verb,
                started: false,
                note: None,
                refused: Some(format!("{error:#}")),
            },
        });
    }
    Ok(results)
}

fn run_dep_action(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    action: backlog::DepAction,
    epics_started: &mut Vec<i64>,
) -> Result<Option<String>> {
    use backlog::DepAction;
    match action {
        DepAction::Analyze => {
            let result = analyze(store, env, &[id], (None, false))?
                .pop()
                .ok_or_else(|| anyhow::anyhow!("no analyzer result"))?;
            match (result.spawned, result.refused) {
                (Some(started), _) => Ok(Some(format!("analyzer {} started", started.task))),
                (None, why) => Err(anyhow::anyhow!(
                    why.unwrap_or_else(|| "not analyzed".to_owned())
                )),
            }
        }
        DepAction::Start | DepAction::Approve => {
            let change = start_or_approve(store, env, id)?;
            Ok(change
                .spawned
                .map(|started| format!("task {} started", started.task)))
        }
        DepAction::Retry => {
            let retried = super::resume_backlog::retry(store, env, id)?;
            Ok(Some(retried.text().trim().to_owned()))
        }
        DepAction::StartEpic(epic) => {
            if epics_started.contains(&epic) {
                return Ok(Some(format!("epic #{epic} was started above")));
            }
            start(store, env, epic)?;
            epics_started.push(epic);
            Ok(Some(format!("epic #{epic} started")))
        }
        DepAction::Resume => {
            unblock(store, env, id)?;
            Ok(Some("resumed".to_owned()))
        }
    }
}

/// What `backlog analyze` did for one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalyzeResult {
    /// The item.
    pub item: i64,
    /// The analyzer spawned for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned: Option<Started>,
    /// Why no analyzer was spawned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl AnalyzeResult {
    /// The result as text lines.
    #[must_use]
    pub fn text(&self) -> String {
        match (&self.spawned, &self.refused) {
            (Some(spawned), _) => spawned.text(),
            (None, Some(why)) => format!("#{} not analyzed: {why}\n", self.item),
            (None, None) => format!("#{} not analyzed\n", self.item),
        }
    }
}

/// The text of several analyze results, one item after another.
#[must_use]
pub fn analyze_text(results: &[AnalyzeResult]) -> String {
    results.iter().map(AnalyzeResult::text).collect()
}

/// Analyzes each of `ids` on its own (`docs/backlog.md`, section 15); one refusal does not stop the others.
///
/// Each gets an `explore` analyzer linked to the item that writes its analysis to `<home>/ideas/<id>-<slug>.md`, a file
/// that is never committed, with or without `[hooks] brief_writable`.
///
/// An item of an epic, the user's own item and an item of a project headwork does not run are refused before anything
/// moves; then the status guard (from the backlog, or blocked for a
/// decision, a lost or a partial task: a re-analysis). `note`, the user's words, is quoted in the brief and added to the
/// item as a note line once the analyzer is spawned, so a refused item keeps its notes. When the plan file exists, its fixed
/// sections ([`backlog::previous_digest`]) go into the brief as the previous analysis.
///
/// # Errors
///
/// Fails only when the store fails before an item is looked at; each item's own failure is its result's refusal.
pub fn analyze(
    store: &mut Store,
    env: &Env<'_>,
    ids: &[i64],
    (note, park): (Option<&str>, bool),
) -> Result<Vec<AnalyzeResult>> {
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    let mut results = Vec::with_capacity(ids.len());
    for &id in ids {
        results.push(match analyze_one(store, env, id, (note, park)) {
            Ok(started) => AnalyzeResult {
                item: id,
                spawned: Some(started),
                refused: None,
            },
            Err(error) => AnalyzeResult {
                item: id,
                spawned: None,
                refused: Some(format!("{error:#}")),
            },
        });
    }
    Ok(results)
}

/// [`analyze`] of one item.
///
/// # Errors
///
/// Why no analyzer was started.
pub(crate) fn analyze_one(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    (note, park): (Option<&str>, bool),
) -> Result<Started> {
    let item = store.backlog_item(id)?;
    if let Some(parent) = item.parent {
        return Err(Refusal::guard(format!(
            "#{id} belongs to epic #{parent}'s plan: analyze the epic instead"
        ))
        .into());
    }
    if item.draft.owner == BacklogOwner::User {
        return Err(Refusal::guard(format!(
            "#{id} is for you (owner user): a `For you` item is not analyzed"
        ))
        .into());
    }
    let project = ProjectName::new(item.draft.project.clone())
        .ok()
        .filter(|project| env.config.project(project).is_some())
        .ok_or_else(|| {
            Refusal::not_found(format!(
                "#{id} is in `{}`, which is not a project headwork runs: no analyzer can start",
                item.draft.project
            ))
        })?;
    let plan = analysis_file(env, &item);
    let check = BacklogMove::new(
        Target::InProgress,
        backlog_actor(env.actor),
        env.actor,
        true,
    )
    .with_via(MoveVia::Analyze);
    store.check_backlog_move(id, &check)?;
    let previous = super::analysis::previous_analysis(store, id, &plan)?;
    let brief = analysis_brief(&AnalysisBrief {
        id,
        text: &item.draft.text,
        notes: &item.draft.notes,
        project: project.as_str(),
        epic: item.kind == ItemKind::Epic,
        note,
        plan_path: &plan,
        previous: previous.as_deref(),
    });
    let in_main = env
        .config
        .project(&project)
        .is_some_and(|config| config.is_main_only(EXPLORE_KIND));
    let slug = free_slug(
        store,
        &project,
        &analysis_slug(id, &item.title, &item.draft.text, &item.draft.project),
    )?;
    let table = headwork_core::flags::defaults(
        EXPLORE_KIND,
        Some(None),
        &super::flags::table_facts(env.config, &project, EXPLORE_KIND),
    );
    let request = TaskRequest {
        project,
        slug,
        kind: EXPLORE_KIND.to_owned(),
        model: Some(table.model),
        effort: table.effort,
        in_main,
        keep: false,
        close: table.close,
        review: table.review,
        decision: None,
        merge: table.merge,
    };
    let spawned = spawn_with_brief(
        store,
        env,
        request,
        &brief,
        (id, Some(id), MoveVia::Analyze),
    )?;
    if park {
        store.request_park(env.actor, spawned.task.id, id)?;
    }
    let mut started = Started::of(id, Some(plan), spawned);
    if let Some(line) = note {
        let append = BacklogEdit {
            append: Some(clean_note(line)),
            ..BacklogEdit::default()
        };
        if let Err(error) = edit(store, env, id, &append) {
            started.note_failed = Some(format!("{error:#}"));
        }
    }
    Ok(started)
}

/// Parks an item blocked for a decision or an event back in the backlog.
///
/// An analysis under review or a worker's block is parked now, refused while a live task works on it. An analyzer that
/// still works is the exception: its item is parked when its analysis finishes ([`Store::request_park`]), and the change
/// says so.
///
/// # Errors
///
/// As [`move_item`].
pub fn later(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    if item.draft.status == BacklogStatus::InProgress
        && let Some(task) = item.task.as_ref().map(|task| TaskId(task.id))
        && store.is_analyzer(id, task)?
    {
        store.request_park(env.actor, task, id)?;
        let mut change = changed(&[item]);
        change
            .items
            .push(format!("#{id} parked when its analysis finishes"));
        return Ok(change);
    }
    move_item(store, env, None, id, Target::Backlog, None)
}

/// Blocks an item for `reason` (the user give `decision` or `event`) with a note.
///
/// # Errors
///
/// As [`move_item`].
pub fn block(
    store: &mut Store,
    env: &Env<'_>,
    actor_task: Option<TaskId>,
    id: i64,
    reason: BlockReason,
    note: Option<&str>,
) -> Result<Change> {
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    move_item(
        store,
        env,
        actor_task,
        id,
        Target::Blocked {
            reason,
            note: note.map(str::to_owned),
        },
        None,
    )
}

/// Takes a blocked item back to the status it had before its block.
///
/// It is [`approve_item`], then for an epic blocked by its analysis the queue pump (the epic runner starts its ready
/// children).
///
/// # Errors
///
/// As [`move_item`].
pub fn unblock(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let analysis = store.analysis_blocked(id)?;
    let mut change = approve_item(store, env, id)?;
    if analysis && store.backlog_item(id)?.kind == ItemKind::Epic {
        change.queue = super::spawn::pump(store, env)?;
    }
    Ok(change)
}

/// An unblock without the queue pump.
///
/// An item blocked by its analysis (`docs/backlog.md`, section 15) is the user's start after the review: it goes back to
/// in progress, and a plain item then spawns its task from its stored plan ([`spawn_planned`]). A spawn that fails after the
/// unblock is said in [`Change::spawn_failed`]; the item stays in progress.
///
/// The user's unblock of an item that its loop's stop blocked lets the loop go on ([`super::loop_cycle::unblocked_by_user`]).
///
/// # Errors
///
/// As [`move_item`].
pub fn approve_item(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let analysis = store.analysis_blocked(id)?;
    if super::loop_cycle::unblocked_by_user(store, env, id)? {
        return Ok(changed(&[store.backlog_item(id)?]));
    }
    let mut change = move_item(store, env, None, id, Target::Unblock, None)?;
    if analysis {
        start_analyzed(store, env, id, &mut change)?;
    }
    Ok(change)
}

/// The start of item `id` right after it left its analysis block, into `change`: the user's start from Review
/// ([`approve_item`]) and the analyzer's Go at the grill (`analysis_finish`) alike. A plain item spawns its task from its
/// stored plan ([`spawn_planned`]); a spawn that fails is said in [`Change::spawn_failed`], never returned, since the item
/// has already moved, and leaves it blocked ([`block_stranded`]). An epic only moved: its callers run the queue pump,
/// whose epic runner starts its children.
///
/// # Errors
///
/// Fails when the item cannot be read.
pub(crate) fn start_analyzed(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    change: &mut Change,
) -> Result<()> {
    let item = store.backlog_item(id)?;
    if item.kind == ItemKind::Epic {
        return Ok(());
    }
    match spawn_item(store, env, &item) {
        Ok(started) => {
            change.items = started.items;
            change.spawned = started.spawned;
        }
        Err(error) => {
            change.spawn_failed = Some(format!("{error:#}"));
            block_stranded(store, env, id, &error)?;
            change.items = changed(&[store.backlog_item(id)?]).items;
        }
    }
    Ok(())
}

/// Takes a done or cancelled item back to the backlog and exports.
///
/// # Errors
///
/// As [`move_item`].
pub fn reopen(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    move_item(store, env, None, id, Target::Backlog, None)
}

/// Changes an item and exports.
///
/// A new text is read as in [`add`]: date groups in it become the fields (an explicit date wins) and a leading `For you:`
/// becomes the owner (an explicit owner wins); the other fields are trimmed.
///
/// # Errors
///
/// Refuses the go from anyone but the user, the go on an item never analyzed (an analysis clears the go, and only an
/// analyzed item starts). Fails when the item is unknown, a field cannot be written to
/// the file, or the store fails.
pub fn edit(store: &mut Store, env: &Env<'_>, id: i64, edit: &BacklogEdit) -> Result<Change> {
    edit_for(store, env, id, edit, None)
}

/// [`edit`] logged with `task`, the explorer that changed its epic's child.
///
/// # Errors
///
/// As [`edit`].
pub fn edit_for(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    edit: &BacklogEdit,
    task: Option<TaskId>,
) -> Result<Change> {
    check_edit_lengths(edit)?;
    check_keep_edit(store, env, id, edit)?;
    let mut edit = edit.clone();
    if let Some(text) = &edit.text {
        let found = backlog::normalize(text.trim());
        edit.text = Some(found.text);
        edit.owner = edit.owner.or(found.owner);
        edit.added = found.added;
        edit.not_before = edit.not_before.or_else(|| found.not_before.map(Some));
        edit.due = edit.due.or_else(|| found.due.map(Some));
    }
    edit.project = edit.project.map(|project| project.trim().to_owned());
    edit.section = edit
        .section
        .map(|section| section.map(|section| section.trim().to_owned()));
    edit.append = edit.append.map(|note| clean_note(&note));
    if edit.go.is_some() && env.actor != Actor::User {
        return Err(Refusal::guard(format!(
            "#{id}: only the user says go or takes it back, with `headwork backlog edit {id} --go on|off` \
             in their own terminal"
        ))
        .into());
    }
    if edit.go == Some(true) && !store.item_analyzed(id)? {
        return Err(Refusal::guard(format!(
            "#{id} was never analyzed, so the item runner could never start it: run `headwork backlog analyze {id}` and \
             say go once its analysis is done"
        ))
        .into());
    }
    let item = store.edit_backlog_item_for(id, &edit, env.actor, task)?;
    Ok(changed(&[item]))
}

/// The start holds of a task spawned for `item`: the request's own, joined with what the item plans. An explorer's task
/// (the request names an epic) takes none of the item's planned holds.
///
/// # Errors
///
/// Fails when the store does.
pub(crate) fn item_holds(
    store: &Store,
    request: &SpawnRequest<'_>,
    item: i64,
) -> Result<TaskHolds> {
    let mut holds = request.holds.clone();
    if request.epic.is_none() {
        let planned = super::holds::plan_holds(&store.backlog_plan(item)?);
        holds.migration |= planned.migration;
        if holds.scene.is_none() {
            holds.scene = planned.scene;
        }
    }
    Ok(holds)
}

/// Refuses `--after` for an item whose order comes from item dependencies.
fn refuse_task_order(request: &SpawnRequest<'_>, id: i64, row: &BacklogItem) -> Result<()> {
    if request.depends_on.is_some() && !row.deps.is_empty() {
        let ids: Vec<String> = row.deps.iter().map(|dep| format!("#{dep}")).collect();
        return Err(Refusal::guard(format!(
            "backlog item {id} depends on {}: its order comes from those items, so `--after` (a task dependency) \
             is refused; remove the item dependencies or drop `--after`",
            ids.join(", ")
        ))
        .into());
    }
    Ok(())
}

/// What spawning a task for a backlog item did.
#[derive(Debug)]
pub struct LinkedSpawn {
    /// The task.
    pub task: Task,
    /// The queued tasks the spawn started.
    pub pumped: Vec<Pumped>,
}

/// A task whose start failed at once, since its folder could not be made: the task is `failed` and its item is blocked.
#[derive(Debug)]
pub struct FailedAtLaunch {
    /// The failed task.
    pub task: TaskId,
    /// The queued tasks the spawn started, and this one's own failure.
    pub pumped: Vec<Pumped>,
    name: String,
    item: i64,
    via: MoveVia,
    why: String,
}

impl std::fmt::Display for FailedAtLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            name, item, why, ..
        } = self;
        let again = if self.via == MoveVia::Analyze {
            "analyze"
        } else {
            "retry"
        };
        write!(
            f,
            "task {name} failed at launch: {why}; #{item} is blocked until it is started again (`backlog {again} {item}`)"
        )
    }
}

impl std::error::Error for FailedAtLaunch {}

/// Spawns a top-level task with its backlog item: `item`, moved to in progress, or an item of its own.
///
/// The task is created and the item linked to it in one transaction, before anything is launched, whoever asks: the user, a
/// runner, a retry or a pull request comment. So one item never gets two tasks: whoever comes second creates nothing and its
/// refusal names the task that works on the item. The guard takes the item from the backlog, from in progress with no live task,
/// or blocked as `task_lost` or `partial` (an analyzer's also from a block for a decision); the move is made for `via`.
///
/// # Errors
///
/// As `spawn_on_item`, which leaves the item as it was; and [`FailedAtLaunch`], whose item the end of the task blocked as
/// `task_lost`. Anything later is the task's own to settle.
pub fn spawn_linked(
    store: &mut Store,
    env: &Env<'_>,
    request: &SpawnRequest<'_>,
    item: Option<i64>,
    via: MoveVia,
) -> Result<LinkedSpawn> {
    let Some(id) = item else {
        let draft = own_item(store, request)?;
        let (task, pumped) = spawn_with_own_item(store, env, request, &draft)?;
        return Ok(LinkedSpawn { task, pumped });
    };
    let row = store.backlog_item(id)?;
    refuse_task_order(request, id, &row)?;
    let start = start_move(store, env, &row, &request.request.kind, via)?;
    store.check_backlog_move(id, &start)?;
    spawn_started(store, env, request, id, start)
}

/// [`spawn_linked`] for item `id`, moved by `start`.
///
/// # Errors
///
/// As [`spawn_linked`].
pub(crate) fn spawn_started(
    store: &mut Store,
    env: &Env<'_>,
    request: &SpawnRequest<'_>,
    id: i64,
    start: BacklogMove<'_>,
) -> Result<LinkedSpawn> {
    let via = start.via;
    let (task, pumped) = spawn_on_item(store, env, request, id, start)?;
    if task.state == TaskState::Failed {
        let name = task.name.to_string();
        let why = pumped
            .iter()
            .filter(|one| one.name == name)
            .find_map(|one| one.outcome.failure())
            .unwrap_or_else(|| "its folder could not be made".to_owned());
        return Err(FailedAtLaunch {
            task: task.id,
            pumped,
            name,
            item: id,
            via,
            why,
        }
        .into());
    }
    Ok(LinkedSpawn { task, pumped })
}

/// The move that starts `row` as a task of `kind`, with the caps that hold for it.
fn start_move(
    store: &Store,
    env: &Env<'_>,
    row: &BacklogItem,
    kind: &str,
    via: MoveVia,
) -> Result<BacklogMove<'static>> {
    let mover = backlog_actor(env.actor);
    let start = BacklogMove::new(Target::InProgress, mover, env.actor, true)
        .with_via(via)
        .with_reason((via == MoveVia::StartNow).then_some(START_NOW_REASON));
    Ok(match stage_cap(store, env, row, kind)? {
        Some(cap) => start.with_epic_cap(cap),
        None => start,
    })
}

/// Whether a live task works on item `id`, so that a start of it refused just now lost to another one.
///
/// # Errors
///
/// Fails when the item cannot be read.
pub(crate) fn has_live_task(store: &Store, id: i64) -> Result<bool> {
    Ok(store
        .backlog_item(id)?
        .task
        .as_ref()
        .is_some_and(LinkedTask::is_live))
}

/// Blocks a plain item left in progress with no live task by a refused spawn as `task_lost`, the refusal as its note.
/// Any other item is left alone and `None` is returned.
///
/// # Errors
///
/// Fails when the item cannot be read or the block is refused.
pub(crate) fn block_stranded(
    store: &mut Store,
    env: &Env<'_>,
    id: i64,
    error: &anyhow::Error,
) -> Result<Option<BacklogItem>> {
    let item = store.backlog_item(id)?;
    let stranded = item.kind == ItemKind::Item
        && item.draft.status == BacklogStatus::InProgress
        && !item.task.as_ref().is_some_and(LinkedTask::is_live);
    if !stranded {
        return Ok(None);
    }
    let note =
        user_only_note(id, Some(error)).unwrap_or_else(|| format!("spawn failed: {error:#}"));
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some(block_note_from_error(&note)),
        },
        BacklogActor::Headwork,
        env.actor,
        true,
    );
    Ok(Some(store.move_backlog_item(id, &block)?))
}

/// The stage cap a start by hand of `item` as a task of `kind` is checked against: the item's own project's `max_parallel_for`,
/// or `None` for an item outside an epic or an `explore` task. The store applies it in the move itself
/// ([`BacklogMove::with_epic_cap`]), so a tick's claim cannot slip a stage in between, and names the live stages.
fn stage_cap(store: &Store, env: &Env<'_>, item: &BacklogItem, kind: &str) -> Result<Option<u32>> {
    let Some(epic_id) = item.parent else {
        return Ok(None);
    };
    if kind == EXPLORE_KIND {
        return Ok(None);
    }
    let epic = store.backlog_item(epic_id)?;
    if epic.kind != ItemKind::Epic {
        return Ok(None);
    }
    let project = ProjectName::new(item.draft.project.as_str())
        .ok()
        .and_then(|name| env.config.project(&name));
    Ok(Some(env.config.epics.max_parallel_for(project)))
}

/// The item a spawn without `--backlog` gets (decision D1): the brief's goal line as text, owner agent.
fn own_item(store: &Store, request: &SpawnRequest<'_>) -> Result<BacklogDraft> {
    let brief = std::fs::read_to_string(request.brief).unwrap_or_default();
    let today = store.backlog_today()?;
    let draft_for = |text: String| BacklogDraft {
        project: request.request.project.to_string(),
        section: None,
        text,
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: Some(today.clone()),
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    Ok(backlog::goal_line(&brief)
        .map(|goal| draft_for(backlog::normalize(&goal).text))
        .filter(|draft| draft.validate().is_ok())
        .unwrap_or_else(|| {
            let task = &request.request;
            draft_for(format!("Task {}-{}", task.project, task.slug))
        }))
}

/// The statuses a `--status` word names: one status, `open` (backlog, in progress and blocked) or `all`.
///
/// # Errors
///
/// Fails when the word is none of those.
pub fn statuses(word: &str) -> Result<Vec<ItemStatus>> {
    Ok(match word {
        "open" => ItemStatus::OPEN.to_vec(),
        "all" => Vec::new(),
        other => vec![other.parse()?],
    })
}

/// The statuses an old `--state` word names, accepted for one release: `open` is backlog, in progress and blocked,
/// `dropped` is cancelled, and `done` and `all` stay.
///
/// # Errors
///
/// Fails when the word is none of `open`, `done`, `dropped` and `all`.
pub fn old_state(word: &str) -> Result<Vec<ItemStatus>> {
    match word {
        "open" | "done" | "all" => statuses(word),
        "dropped" => Ok(vec![ItemStatus::Cancelled]),
        other => Err(Refusal::bad_input(format!(
            "unknown state `{other}`: open, done, dropped or all (use --status)"
        ))
        .into()),
    }
}

/// The items that match, in export order. `status` is a status, `open` (the default when absent: backlog, in progress
/// and blocked) or `all`.
///
/// # Errors
///
/// Fails when a word is unknown or the store fails.
pub fn list(
    store: &Store,
    project: Option<&str>,
    owner: Option<BacklogOwner>,
    status: Option<&str>,
    epic: Option<i64>,
    go: bool,
) -> Result<Vec<BacklogItem>> {
    let statuses = match status {
        Some(word) => statuses(word)?,
        None => ItemStatus::OPEN.to_vec(),
    };
    Ok(store.backlog_items(&BacklogFilter {
        project: project.map(str::to_owned),
        owner,
        statuses,
        epic,
        go,
    })?)
}
