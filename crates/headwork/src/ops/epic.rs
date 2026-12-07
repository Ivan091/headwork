//! The epic explorer (`docs/backlog.md`, section 12): the explore task that plans an epic's children.
//!
//! It plans them with the `plan_*` tools; since the idea flow (section 15) it is the epic's analyzer, spawned by
//! `backlog analyze`.
//!
//! An epic explorer is a task of kind `explore`, not a part, whose row records the epic it was spawned for
//! (`tasks.epic_id`, written once at spawn from [`SpawnRequest::epic`]). Its tools act as [`BacklogActor::Explorer`] with the
//! explorer's task and its epic, so the status guard keeps them to that epic's children, and the epic itself only for
//! `plan_finish`; the tools that change anything need the epic in progress.
//!
//! The epic runner ([`run`], `docs/backlog.md`, section 13) starts the children once the plan is written.

use anyhow::{Context, Result, anyhow, bail};
use headwork_adapters::git::GitHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogOwner, BacklogStatus, ItemKind, ItemStatus,
    LinkedTask, MoveVia, Target, child_refusal, holds_writes_line, integration_brief,
    integration_text, plan_file_name,
};
use headwork_core::{Model, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{
    BacklogEdit, BacklogFilter, BacklogMove, EpicBranch, ItemPlan, ItemShape, Store, Task,
};
use serde::Serialize;

use super::backlog::{
    AddRequest, Change, LinkedSpawn, add_item_for, changed, edit_for, spawn_linked,
};
use super::explore::is_explorer;
use super::spawn::{Explored, SpawnRequest};
use super::{Env, slashed};

mod runner;

pub use runner::{EVENT_BRANCH_SYNCED, EVENT_CHILD_SKIPPED, EVENT_HELD, EVENT_RUNNER_ERROR, run};
pub(crate) use runner::{
    HandStart, hand_plan, hand_start, integration_hold, set_integration_review,
    shared_integration_epic,
};
pub(crate) use runner::{PartStart, PlannedDefaults, Respawn, planned_request, respawn_request};

/// The folder under the first `[hooks] brief_writable` root that holds the epics' plan notes.
pub const PLAN_DIR: &str = "epics";

/// The folder under the first `[hooks] brief_writable` root that holds the items' analyses (`docs/backlog.md`, section 15).
pub const IDEAS_DIR: &str = "ideas";

pub use headwork_core::backlog::DEFAULT_CHILD_KIND;

/// The done note of a re-plan explorer's own child when it finishes the epic.
pub const OWN_CHILD_NOTE: &str = "finished the epic";

/// The epic `task` explores: the item recorded on it at spawn, when it is an explorer (kind `explore`, not a part). The
/// item of an analyzer may be a plain item; [`explored_epic`] also checks that it is an epic.
#[must_use]
pub fn epic_of(task: &Task) -> Option<i64> {
    task.epic.filter(|_| is_explorer(task))
}

/// The epic `task` explores and plans with the `plan_*` tools: [`epic_of`], when that item is an epic. An analyzer of a plain
/// item explores no epic.
///
/// # Errors
///
/// Fails when the store does.
pub fn explored_epic(store: &Store, task: &Task) -> Result<Option<i64>> {
    let Some(id) = epic_of(task) else {
        return Ok(None);
    };
    Ok((store.backlog_item(id)?.kind == ItemKind::Epic).then_some(id))
}

/// The folders of the headwork home an explorer or analyzer may write its notes to when no `[hooks] brief_writable` root
/// holds them: the epics' plans, the items' analyses and the explorers' reports.
#[must_use]
pub fn home_notes_dirs(home: &crate::home::Home) -> Vec<std::path::PathBuf> {
    [PLAN_DIR, IDEAS_DIR, super::outputs::REPORTS_DIR]
        .iter()
        .map(|dir| home.root().join(dir))
        .collect()
}

/// How many slugs and brief file names a spawn tries before it gives up: `<base>`, then `-2` up to this.
const SLUG_TRIES: usize = 100;

/// A notes file of an item: where it lies and whether that is under a `[hooks] brief_writable` root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotesFile {
    /// The file, with forward slashes.
    pub path: String,
    /// Whether it lies under the first `[hooks] brief_writable` root, where the analyzer commits and pushes it and
    /// `analysis_finish` exports it; false for the home-local file under `<home>/<dir>`, which is never committed.
    pub exported: bool,
}

/// A file for `item` under `dir` below the first `[hooks] brief_writable` root, else below the headwork home:
/// `<root or home>/<dir>/<id>-<slug>.md`. The one fallback every notes folder shares.
#[must_use]
pub fn notes_file(env: &Env<'_>, dir: &str, item: &BacklogItem) -> NotesFile {
    let root = env
        .config
        .hooks
        .brief_writable
        .first()
        .map(|dir| slashed(&env.home.expand(dir)));
    let exported = root.is_some();
    let root = root.unwrap_or_else(|| slashed(env.home.root()));
    NotesFile {
        path: format!(
            "{}/{dir}/{}",
            root.trim_end_matches('/'),
            plan_file_name(item.id, &item.draft.text)
        ),
        exported,
    }
}

/// The plan notes file of an epic: `<first [hooks] brief_writable root>/epics/<id>-<slug>.md`, else
/// `<home>/epics/<id>-<slug>.md`.
#[must_use]
pub fn plan_path(env: &Env<'_>, epic: &BacklogItem) -> String {
    notes_file(env, PLAN_DIR, epic).path
}

/// The plan file of an epic as its explorers write it.
///
/// Its analysis file under `ideas/` ([`analysis_file`]), or the legacy `epics/` file ([`plan_path`]) when that one exists,
/// for an epic P4's spin-up planned.
#[must_use]
pub fn epic_plan_file(env: &Env<'_>, epic: &BacklogItem) -> String {
    let legacy = plan_path(env, epic);
    if std::path::Path::new(&legacy).is_file() {
        return legacy;
    }
    analysis_file(env, epic).path
}

/// The analysis file of an item: `<first [hooks] brief_writable root>/ideas/<id>-<slug>.md` (exported), or
/// `<home>/ideas/<id>-<slug>.md` when no root is set (home-local, never committed).
#[must_use]
pub fn analysis_file(env: &Env<'_>, item: &BacklogItem) -> NotesFile {
    notes_file(env, IDEAS_DIR, item)
}

/// Spawns a task for backlog item `item` from a brief text, linked to the item by a move made for `via`: the brief goes to
/// a file of its own in `<home>/incoming`, which is removed after the spawn. `epic` is recorded on the task (an explorer's
/// epic, an analyzer's item).
///
/// # Errors
///
/// Fails when the brief cannot be written, or as [`spawn_linked`] does.
pub(crate) fn spawn_with_brief(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    request: TaskRequest,
    brief: &str,
    (item, epic, via): (i64, Option<i64>, MoveVia),
) -> Result<LinkedSpawn> {
    let incoming = env.home.root().join("incoming");
    std::fs::create_dir_all(&incoming).context("creating the incoming briefs folder")?;
    let file = write_new(
        &incoming,
        &format!("{}-{}", request.project, request.slug),
        brief,
    )?;
    let explored = epic.map(|id| {
        if via == MoveVia::Analyze {
            Explored::Analysis(id)
        } else {
            Explored::Epic(id)
        }
    });
    let holds = if epic.is_none() {
        super::holds::plan_holds(&store.backlog_plan(item)?)
    } else {
        headwork_core::backlog::TaskHolds::default()
    };
    let allowed = if via == MoveVia::Analyze {
        Vec::new()
    } else {
        store.item_allow_ask(item)?
    };
    let spawn = SpawnRequest {
        holds,
        base: None,
        request,
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        allow_ask: &allowed,
        epic: explored,
    };
    let spawned = spawn_linked(store, env, git, &spawn, Some(item), via);
    std::fs::remove_file(&file).ok();
    spawned
}

/// The first of `base`, `base-2`, `base-3`, ... that no task of `project` has ever used, so each spawn for an item gets a
/// task name (and brief file) of its own.
pub(crate) fn free_slug(store: &Store, project: &ProjectName, base: &str) -> Result<Slug> {
    for n in 1..=SLUG_TRIES {
        let text = if n == 1 {
            base.to_owned()
        } else {
            format!("{base}-{n}")
        };
        if store.find_task(&format!("{project}/{text}"))?.is_none() {
            return Ok(Slug::new(text)?);
        }
    }
    bail!("every slug from `{base}` to `{base}-{SLUG_TRIES}` is taken in `{project}`")
}

/// Writes `text` to a file in `dir` named after `stem` that did not exist before (`<stem>.md`, else `<stem>-2.md`, ...),
/// so the removal after the spawn only ever removes a file this spawn wrote.
pub(crate) fn write_new(
    dir: &std::path::Path,
    stem: &str,
    text: &str,
) -> Result<std::path::PathBuf> {
    use std::io::Write as _;
    for n in 1..=SLUG_TRIES {
        let name = if n == 1 {
            format!("{stem}.md")
        } else {
            format!("{stem}-{n}.md")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(text.as_bytes())
                    .with_context(|| format!("writing {}", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", path.display()));
            }
        }
    }
    bail!("no free brief file name for `{stem}` in {}", dir.display())
}

/// The epic an explorer plans, with the explorer's task.
#[derive(Debug, Clone, Copy)]
pub struct Explorer<'a> {
    /// The explorer's own task.
    pub task: &'a Task,
    /// The epic it explores.
    pub epic: i64,
}

impl Explorer<'_> {
    fn moving<'r>(
        &self,
        env: &Env<'_>,
        target: Target,
        reason: Option<&'r str>,
    ) -> BacklogMove<'r> {
        BacklogMove {
            actor_task: Some(self.task.id),
            actor_epic: Some(self.epic),
            ..BacklogMove::new(target, BacklogActor::Explorer, env.actor, true).with_reason(reason)
        }
    }

    /// Refuses a change while the epic is not in progress: finished, cancelled, blocked or back in the backlog.
    fn in_progress(&self, store: &Store) -> Result<()> {
        let status = store.backlog_item(self.epic)?.draft.status;
        if status != BacklogStatus::InProgress {
            bail!(
                "epic #{} is {status}, not in progress: its plan changes only while it is in progress (`plan_list` still \
                 shows it)",
                self.epic
            );
        }
        Ok(())
    }

    /// Refuses the epic itself as a dependency of its child: the epic is done only after its children.
    fn not_on_itself(&self, on: &[i64]) -> Result<()> {
        if on.contains(&self.epic) {
            bail!(
                "a child cannot wait for its own epic #{}: the epic is done only after its children",
                self.epic
            );
        }
        Ok(())
    }

    fn child(&self, store: &Store, id: i64) -> Result<BacklogItem> {
        let item = store.backlog_item(id)?;
        if item.parent != Some(self.epic) {
            bail!(
                "#{id} is not a child of epic #{}: an explorer changes only its own epic's children",
                self.epic
            );
        }
        Ok(item)
    }
}

/// Refuses a child the runner would never start, with the runner's own reason ([`child_refusal`]).
fn plannable(env: &Env<'_>, epic_project: &str, project: &str, kind: Option<&str>) -> Result<()> {
    match child_refusal(env.config, epic_project, project.trim(), kind) {
        Some(why) => bail!("{why}"),
        None => Ok(()),
    }
}

/// The epic in [`PlanView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanEpic {
    /// Its id.
    pub id: i64,
    /// Its text.
    pub text: String,
    /// Its project.
    pub project: String,
    /// Where it stands.
    #[serde(flatten)]
    pub status: BacklogStatus,
}

/// One child in [`PlanView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanChild {
    /// Its id.
    pub id: i64,
    /// Its text.
    pub text: String,
    /// Its project.
    pub project: String,
    /// Where it stands, with its block's reason and note.
    #[serde(flatten)]
    pub status: BacklogStatus,
    /// The items it depends on.
    pub deps: Vec<i64>,
    /// The task kind its spawn takes.
    pub task_kind: Option<String>,
    /// The model its spawn takes.
    pub model: Option<String>,
    /// Its planned review level.
    pub review: Option<u8>,
    /// Whether a brief is stored for it.
    pub has_brief: bool,
    /// The task linked to it, with its state.
    pub task: Option<LinkedTask>,
}

/// What `plan_list` shows: the epic and every child, in export order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanView {
    /// The epic.
    pub epic: PlanEpic,
    /// Its children.
    pub children: Vec<PlanChild>,
}

/// The epic and its children with their statuses, dependencies, plans and tasks.
///
/// # Errors
///
/// Fails when the store does.
pub fn list(store: &Store, explorer: &Explorer<'_>) -> Result<PlanView> {
    let epic = store.backlog_item(explorer.epic)?;
    let items = store.backlog_items(&BacklogFilter {
        epic: Some(explorer.epic),
        ..BacklogFilter::default()
    })?;
    let mut children = Vec::with_capacity(items.len());
    for item in items {
        let plan = store.backlog_plan(item.id)?;
        children.push(PlanChild {
            id: item.id,
            text: item.draft.text,
            project: item.draft.project,
            status: item.draft.status,
            deps: item.deps,
            task_kind: plan.task_kind,
            model: plan.model,
            review: plan.review,
            has_brief: plan.brief.is_some_and(|brief| !brief.trim().is_empty()),
            task: item.task,
        });
    }
    Ok(PlanView {
        epic: PlanEpic {
            id: epic.id,
            text: epic.draft.text,
            project: epic.draft.project,
            status: epic.draft.status,
        },
        children,
    })
}

/// What an explorer plans for a child's spawn, as the tools take it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanFields {
    /// The brief.
    pub brief: Option<String>,
    /// The task kind.
    pub kind: Option<String>,
    /// The model.
    pub model: Option<String>,
    /// The review level.
    pub review: Option<u64>,
    /// Whether the task adds a numbered store migration.
    pub migration: Option<bool>,
    /// The me-sim scene the task works on.
    pub scene: Option<String>,
}

impl PlanFields {
    pub(crate) fn checked(&self) -> Result<ItemPlan> {
        self.checked_as(BriefOf::Child)
    }

    /// The fields checked as the plan of `of`: the brief stands alone and holds no `Writes:` line, the kind is a slug,
    /// the model one headwork knows and the review level 0 to 3.
    pub(crate) fn checked_as(&self, of: BriefOf) -> Result<ItemPlan> {
        let brief = self
            .brief
            .as_deref()
            .map(|brief| {
                if brief.trim().is_empty() {
                    bail!("`brief` is empty: {}", of.stands_alone());
                }
                if holds_writes_line(brief) {
                    bail!(
                        "`brief` holds a `Writes:` line: {}, so leave it out",
                        of.writes()
                    );
                }
                Ok(brief.trim_end().to_owned())
            })
            .transpose()?;
        let task_kind = self
            .kind
            .as_deref()
            .map(|kind| {
                Slug::new(kind.trim())
                    .map(|kind| kind.as_str().to_owned())
                    .map_err(|error| anyhow!("`kind` `{kind}` is not a task kind: {error}"))
            })
            .transpose()?;
        let model = self
            .model
            .as_deref()
            .map(|model| {
                model
                    .trim()
                    .parse::<Model>()
                    .map(|model| model.as_str().to_owned())
                    .map_err(|error| anyhow!("`model`: {error}"))
            })
            .transpose()?;
        let review = self
            .review
            .map(|level| {
                u8::try_from(level)
                    .ok()
                    .filter(|level| *level <= 3)
                    .ok_or_else(|| anyhow!("`review` must be 0, 1, 2 or 3, not {level}"))
            })
            .transpose()?;
        Ok(ItemPlan {
            brief,
            task_kind,
            model,
            review,
            merge: None,
            close: None,
            effort: None,
            migration: self.migration,
            scene: self
                .scene
                .as_deref()
                .map(str::trim)
                .filter(|scene| !scene.is_empty())
                .map(str::to_owned),
        })
    }
}

/// Whose plan a brief is: an epic's child, which the epic runner starts, or an analyzed plain item, which the user's start
/// after the review spawns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BriefOf {
    /// An epic's child.
    Child,
    /// An analyzed plain item.
    Item,
}

impl BriefOf {
    const fn stands_alone(self) -> &'static str {
        match self {
            Self::Child => "a child's brief stands alone as a worker brief",
            Self::Item => "the item's brief stands alone as the brief its task starts from",
        }
    }

    const fn writes(self) -> &'static str {
        match self {
            Self::Child => {
                "only the epic runner chooses what a child may write (the plan file for an explore child, nothing for the rest)"
            }
            Self::Item => {
                "only the item's start chooses what its task may write (a report beside the analysis file for an explore \
                 task, nothing for the rest)"
            }
        }
    }
}

/// A child to add.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanAdd {
    /// The child's text.
    pub text: String,
    /// Its short title, at most 70 characters; taken from the text when absent.
    pub title: Option<String>,
    /// Its brief, kind, model and review level; the brief is required, the kind defaults to `code`.
    pub plan: PlanFields,
    /// The items it depends on, inside the epic or not.
    pub after: Vec<i64>,
    /// Its project; the epic's when absent.
    pub project: Option<String>,
    /// Its section; the epic's when absent.
    pub section: Option<String>,
    /// Who acts on it; an agent when absent.
    pub owner: Option<BacklogOwner>,
}

/// Adds a child to the explorer's epic with its stored plan, and exports.
///
/// With a dependency not done it starts blocked for `depends`. The `Backlog` pick cap does not apply: the user reviews the
/// whole plan before the epic starts.
///
/// # Errors
///
/// Fails when the brief is missing or empty, a plan field is invalid, the dependency guard refuses (a cancelled
/// dependency, a cycle), or the store fails; nothing is added then.
pub fn add(
    store: &mut Store,
    env: &Env<'_>,
    explorer: &Explorer<'_>,
    request: PlanAdd,
) -> Result<Change> {
    explorer.in_progress(store)?;
    if request.plan.brief.is_none() {
        bail!("`brief` is required: a child carries everything its spawn needs");
    }
    explorer.not_on_itself(&request.after)?;
    let epic = store.backlog_item(explorer.epic)?;
    let project = request
        .project
        .clone()
        .unwrap_or_else(|| epic.draft.project.clone());
    let mut plan = request.plan.checked()?;
    plan.task_kind = plan
        .task_kind
        .or_else(|| Some(DEFAULT_CHILD_KIND.to_owned()));
    plannable(
        env,
        &epic.draft.project,
        &project,
        plan.task_kind.as_deref(),
    )?;
    let add = AddRequest {
        project,
        text: request.text,
        title: request.title,
        section: request.section.or(epic.draft.section),
        owner: request.owner,
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape: ItemShape {
            kind: None,
            parent: Some(explorer.epic),
            after: request.after,
            plan,
        },
    };
    let item = add_item_for(
        store,
        env,
        &add,
        BacklogActor::Explorer,
        Some(explorer.task.id),
    )?;
    let waiting = store
        .open_integration_child(explorer.epic)?
        .is_some_and(|integration| integration.deps.contains(&item.id));
    let mut change = changed(&[item]);
    if waiting {
        change.integration = Some(
            "the epic's integration child now waits on this child too: it merges the epic once every child is done".to_owned(),
        );
    }
    Ok(change)
}

/// Changes a child of the explorer's epic that is in the backlog or blocked with no live task: its text and its plan.
///
/// # Errors
///
/// Fails when the item is not a child of the epic, has started (in progress, done, cancelled, or a live task), a field is
/// invalid, or the store fails.
pub fn edit(
    store: &mut Store,
    env: &Env<'_>,
    explorer: &Explorer<'_>,
    id: i64,
    text: Option<String>,
    fields: &PlanFields,
) -> Result<Change> {
    explorer.in_progress(store)?;
    let item = explorer.child(store, id)?;
    if !matches!(
        item.draft.status.kind(),
        ItemStatus::Backlog | ItemStatus::Blocked
    ) {
        bail!(
            "#{id} is {}: an explorer edits only a child in the backlog or blocked",
            item.draft.status.kind()
        );
    }
    if let Some(task) = item.task.as_ref().filter(|task| task.is_live()) {
        bail!(
            "#{id} has a live task, {}: an explorer edits only a child no task works on",
            task.name
        );
    }
    let plan = fields.checked()?;
    let epic = store.backlog_item(explorer.epic)?;
    let kind = match plan.task_kind.clone() {
        Some(kind) => Some(kind),
        None => store.backlog_plan(id)?.task_kind,
    };
    plannable(
        env,
        &epic.draft.project,
        &item.draft.project,
        kind.as_deref(),
    )?;
    let edit = BacklogEdit {
        text,
        plan,
        ..BacklogEdit::default()
    };
    edit_for(store, env, id, &edit, Some(explorer.task.id))
}

/// Makes a child of the explorer's epic depend on each of `on` (any item; all or nothing), and exports.
///
/// # Errors
///
/// Fails when `id` is not a child of the epic, the dependency guard refuses, or the store fails.
pub fn depend(
    store: &mut Store,
    env: &Env<'_>,
    explorer: &Explorer<'_>,
    id: i64,
    on: &[i64],
) -> Result<Change> {
    explorer.in_progress(store)?;
    explorer.child(store, id)?;
    explorer.not_on_itself(on)?;
    let item = store.add_backlog_dependencies(id, on, env.actor, Some(explorer.task.id))?;
    Ok(changed(&[item]))
}

/// Removes a child's dependency on `on`, and exports.
///
/// # Errors
///
/// Fails when `id` is not a child of the epic or does not depend on `on`, or the store fails.
pub fn undepend(
    store: &mut Store,
    env: &Env<'_>,
    explorer: &Explorer<'_>,
    id: i64,
    on: i64,
) -> Result<Change> {
    explorer.in_progress(store)?;
    explorer.child(store, id)?;
    let item = store.remove_backlog_dependency(id, on, env.actor, Some(explorer.task.id))?;
    Ok(changed(&[item]))
}

/// Cancels a child of the explorer's epic in the backlog or blocked, through the status guard; it never drops a task.
///
/// # Errors
///
/// Fails when `id` is not a child of the epic, the guard refuses (in progress, done, a live task), or the store fails.
pub fn cancel(
    store: &mut Store,
    env: &Env<'_>,
    explorer: &Explorer<'_>,
    id: i64,
    reason: Option<&str>,
) -> Result<Change> {
    explorer.in_progress(store)?;
    explorer.child(store, id)?;
    let reason = reason.map(str::trim).filter(|reason| !reason.is_empty());
    let item = store.move_backlog_item(id, &explorer.moving(env, Target::Cancelled, reason))?;
    Ok(changed(&[item]))
}

/// Finishes the explorer's epic: in progress to done, its link ended; refused while a child is open, naming them.
///
/// The child linked to the explorer's own task (a re-plan explorer's item) does not count: its task's end finishes it.
///
/// # Errors
///
/// Fails when a child is open, the explorer is the analyzer of its epic while the epic is under analysis (the user reviews
/// the plan), the guard refuses, or the store fails.
pub fn finish(
    store: &mut Store,
    env: &Env<'_>,
    explorer: &Explorer<'_>,
    note: Option<&str>,
) -> Result<Change> {
    explorer.in_progress(store)?;
    if let Some(analyzer) = super::analysis::Analyzer::of(store, explorer.task)?
        && analyzer.analyzing(store)?
    {
        bail!(
            "an analyzer never finishes the plan: the user reviews it; call `analysis_finish` with verdict `epic` instead"
        );
    }
    if let Some(branch) = store.epic_branch(explorer.epic)? {
        if let Some(integration) = store.open_integration_child(explorer.epic)? {
            store.finish_explorer_children(
                explorer.epic,
                explorer.task.id,
                OWN_CHILD_NOTE,
                env.actor,
            )?;
            let mut change = changed(std::slice::from_ref(&integration));
            change.integration = Some(format!(
                "epic #{} already merges into its default branch through child #{} ({}): your own child is finished",
                explorer.epic,
                integration.id,
                integration.draft.status.kind()
            ));
            return Ok(change);
        }
        return add_integration_child(store, env, explorer, &branch);
    }
    let open = store.backlog_open_children_except(explorer.epic, explorer.task.id)?;
    if !open.is_empty() {
        let mut named = Vec::with_capacity(open.len());
        for id in &open {
            let item = store.backlog_item(*id)?;
            named.push(format!("#{id} ({})", item.draft.status.kind()));
        }
        bail!(
            "epic #{} has {} open children: {}; finish or cancel them first, or leave the epic in progress",
            explorer.epic,
            open.len(),
            named.join(", ")
        );
    }
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    let item = store.finish_epic_with_own_child(
        explorer.epic,
        &explorer.moving(env, Target::Done, note),
        OWN_CHILD_NOTE,
    )?;
    Ok(changed(&[item]))
}

/// What an epic's integration child is made of: its draft, its plan and the default branch it merges into.
#[derive(Debug)]
pub(crate) struct IntegrationSpec {
    pub(crate) draft: BacklogDraft,
    pub(crate) plan: ItemPlan,
    pub(crate) default: String,
}

/// An agent-owned backlog draft in the epic's project and section, added today, with `text`.
fn epic_child_draft(store: &Store, epic: &BacklogItem, text: String) -> Result<BacklogDraft> {
    Ok(BacklogDraft {
        project: epic.draft.project.clone(),
        section: epic.draft.section.clone(),
        text,
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: Some(store.backlog_today()?),
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    })
}

/// The integration child of `epic` (kind `code`, reviewed at `[epics] integration_review`) merging `branch` into the
/// project's default branch: the one description `plan_finish`, [`integrate_now`] and the epic's first part start share.
///
/// # Errors
///
/// Fails when the project is not one headwork runs, the default branch cannot be read, or the store fails.
pub(crate) fn integration_spec(
    store: &Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    branch: &str,
) -> Result<IntegrationSpec> {
    let project = ProjectName::new(epic.draft.project.as_str())
        .ok()
        .and_then(|name| env.config.project(&name))
        .ok_or_else(|| anyhow!("`{}` is not a project headwork runs", epic.draft.project))?;
    let default = env.project_worktrees(project).default_branch()?;
    let draft = epic_child_draft(store, epic, integration_text(epic.id, &default))?;
    let plan = ItemPlan {
        brief: Some(integration_brief(
            epic.id,
            &epic.draft.text,
            branch,
            &default,
        )),
        task_kind: Some(DEFAULT_CHILD_KIND.to_owned()),
        model: None,
        review: Some(env.config.epics.integration_review),
        merge: None,
        close: None,
        effort: None,
        migration: None,
        scene: None,
    };
    Ok(IntegrationSpec {
        draft,
        plan,
        default,
    })
}

/// Adds the integration child of `epic` right after its branch is first recorded: it depends on every open child, so it
/// waits for all of them (`docs/decisions/2026-11-30-integration-child-from-the-start.md`). Nothing happens when the epic
/// has one recorded already, cancelled or not.
///
/// # Errors
///
/// Fails when the spec cannot be made or the store refuses.
pub(crate) fn add_early_integration_child(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    branch: &EpicBranch,
) -> Result<Option<BacklogItem>> {
    if branch.integration_item.is_some() {
        return Ok(None);
    }
    let spec = integration_spec(store, env, epic, &branch.branch)?;
    let child = store.add_integration_child(
        epic.id,
        None,
        (&spec.draft, spec.plan),
        OWN_CHILD_NOTE,
        env.actor,
    )?;
    Ok(Some(child))
}

/// `plan_finish` on an integration epic with no integration child (an epic from before the child existed from the start):
/// adds it (kind `code`, depending on every open child but the explorer's own, reviewed at `[epics] integration_review`)
/// instead of finishing the epic, and finishes the explorer's own child. The epic is done when that child is, through the
/// runner.
fn add_integration_child(
    store: &mut Store,
    env: &Env<'_>,
    explorer: &Explorer<'_>,
    branch: &EpicBranch,
) -> Result<Change> {
    let epic = store.backlog_item(explorer.epic)?;
    let spec = integration_spec(store, env, &epic, &branch.branch)?;
    let child = store.add_integration_child(
        explorer.epic,
        Some(explorer.task.id),
        (&spec.draft, spec.plan),
        OWN_CHILD_NOTE,
        env.actor,
    )?;
    let mut change = changed(std::slice::from_ref(&child));
    change.integration = Some(format!(
        "epic #{} merges into {} through child #{}: it starts once every other child is done",
        epic.id, spec.default, child.id
    ));
    Ok(change)
}

/// Ships epic `epic_id` now, in parts.
///
/// Its integration child starts on the children done so far, and its open children move to a new follow-up epic
/// (`docs/backlog.md`, section 16). The follow-up is in progress and its children keep their dependencies.
///
/// # Errors
///
/// Fails when the item is not an integration epic with a branch, or as [`Store::integrate_epic_now`] refuses.
pub fn integrate_now(store: &mut Store, env: &Env<'_>, epic_id: i64) -> Result<Change> {
    let epic = store.backlog_item(epic_id)?;
    let branch = store.epic_branch(epic_id)?.ok_or_else(|| {
        anyhow!("epic #{epic_id} has no integration branch: nothing is merged into it yet")
    })?;
    let spec = integration_spec(store, env, &epic, &branch.branch)?;
    let default = spec.default.clone();
    let follow_up = epic_child_draft(
        store,
        &epic,
        format!("{} (rest, split from epic #{})", epic.draft.text, epic.id),
    )?;
    let done =
        store.integrate_epic_now(epic_id, (&spec.draft, spec.plan), &follow_up, env.actor)?;
    let mut items = vec![done.integration.clone()];
    items.extend(done.follow_up.clone());
    let mut change = changed(&items);
    let child = done.integration.id;
    let kept = if done.reused {
        " (its own, not started)"
    } else {
        ""
    };
    change.integration = Some(match &done.follow_up {
        Some(follow) => format!(
            "epic #{epic_id} merges into {default} through child #{child}{kept} on the stages done so far; \
             {} open child(ren) moved to the follow-up epic #{}",
            done.moved.len(),
            follow.id
        ),
        None => format!(
            "epic #{epic_id} merges into {default} through child #{child}{kept}: no child was open"
        ),
    });
    Ok(change)
}
