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
use headwork_core::backlog::{
    BacklogActor, BacklogDate, BacklogItem, BacklogOwner, BacklogStatus, DepNeeds, ItemKind,
    ItemStatus, LinkedTask, LoopChange, LoopSpecError, MoveVia, Target, TaskHolds, child_refusal,
    holds_writes_line, plan_file_name,
};
use headwork_core::user_go::{self, GoFacts, GoRefusal};
use headwork_core::{Model, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{BacklogEdit, BacklogFilter, BacklogMove, ItemPlan, ItemShape, Store, Task};
use serde::Serialize;

use super::backlog::{
    AddRequest, Change, LinkedSpawn, add_item_for, changed, edit_for, spawn_linked,
};
use super::explore::is_explorer;
use super::refusal::Refusal;
use super::spawn::{Explored, SpawnRequest};
use super::{Env, slashed};

mod runner;

pub use runner::{EVENT_CHILD_SKIPPED, EVENT_HELD, EVENT_RUNNER_ERROR, run};
pub(crate) use runner::{
    PlannedDefaults, planned_request, respawn_request, user_only_note, with_old_keep,
};

/// The folder under the headwork home that holds the epics' plan notes.
pub const PLAN_DIR: &str = "epics";

/// The folder under the headwork home that holds the items' analyses (`docs/backlog.md`, section 15).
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

/// A file for `item` under `dir` below the headwork home: `<home>/<dir>/<id>-<topic words>.md`, never committed. The
/// ticket holds the notes as an output; no `[hooks] brief_writable` root is written to.
///
/// A file the folder already holds for the item (`<id>.md` or `<id>-*.md`) is reused, the first by name, so a title edited
/// since keeps the file of the earlier analysis.
#[must_use]
pub fn notes_file(env: &Env<'_>, dir: &str, item: &BacklogItem) -> String {
    let folder = format!("{}/{dir}", slashed(env.home.root()).trim_end_matches('/'));
    let name = existing_notes_name(std::path::Path::new(&folder), item.id).unwrap_or_else(|| {
        plan_file_name(item.id, &item.title, &item.draft.text, &item.draft.project)
    });
    format!("{folder}/{name}")
}

fn has_md_extension(name: &str) -> bool {
    std::path::Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn existing_notes_name(folder: &std::path::Path, id: i64) -> Option<String> {
    let exact = format!("{id}.md");
    let prefix = format!("{id}-");
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name == &exact || (name.starts_with(&prefix) && has_md_extension(name)))
        .collect();
    names.sort();
    names.into_iter().next()
}

/// The plan notes file of an epic: `<home>/epics/<id>-<slug>.md`.
#[must_use]
pub fn plan_path(env: &Env<'_>, epic: &BacklogItem) -> String {
    notes_file(env, PLAN_DIR, epic)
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
    analysis_file(env, epic)
}

/// The analysis file of an item: `<home>/ideas/<id>-<slug>.md`
#[must_use]
pub fn analysis_file(env: &Env<'_>, item: &BacklogItem) -> String {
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
    let kept = request.keep;
    let explored = epic.map(|id| {
        if via == MoveVia::Analyze {
            Explored::Analysis(id)
        } else {
            Explored::Epic(id)
        }
    });
    let spawn = SpawnRequest {
        holds: TaskHolds::default(),
        request,
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: explored,
    };
    let spawned = spawn_linked(store, env, &spawn, Some(item), via);
    std::fs::remove_file(&file).ok();
    if kept && let Ok(linked) = &spawned {
        store.append_event(
            env.actor,
            Some(linked.task.id),
            None,
            headwork_store::EVENT_KEEP_SET,
            &serde_json::json!({ "via": "start" }),
        )?;
    }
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
fn plannable(env: &Env<'_>, project: &str, kind: Option<&str>) -> Result<()> {
    match child_refusal(env.config, project.trim(), kind) {
        Some(why) => bail!("{why}"),
        None => Ok(()),
    }
}

/// Refuses a planned brief the spawn's user-only check would refuse ([`user_go::check_go`]), while the
/// planner can still forbid the command or drop it. For an epic's child the runner never starts a main-only kind, so the
/// advice is to forbid or drop the name, not to pick another kind.
pub(crate) fn go_checked(
    env: &Env<'_>,
    project: &str,
    kind: &str,
    brief: &str,
    of: BriefOf,
) -> Result<()> {
    let Some(config) = ProjectName::new(project.trim())
        .ok()
        .and_then(|name| env.config.project(&name).map(|config| (name, config)))
    else {
        return Ok(());
    };
    let (name, config) = config;
    let refusal = user_go::check_go(&GoFacts {
        project: &name,
        main_only: &config.main_only,
        user_only: &env.config.all_allowable(),
        user_only_except: &env.config.all_user_only_except(),
        kind,
        brief,
        lead_allowed: None,
    });
    match (refusal, of) {
        (Ok(()), _) => Ok(()),
        (Err(GoRefusal::NotMainOnly { pattern, .. }), BriefOf::Child) => bail!(
            "the brief names `{pattern}`, a user-only command, and the epic runner never starts a main-only kind: forbid it \
             right before it, as in \"never run `{pattern}`\", or take it out; the worker rules already keep it the user's"
        ),
        (Err(refusal), _) => Err(refusal.into()),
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
    /// The first day it may start.
    pub not_before: Option<BacklogDate>,
    /// Whether a brief is stored for it.
    pub has_brief: bool,
    /// Whether its spawn starts a standing session; only the user sets it.
    pub keep: bool,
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
            not_before: item.draft.not_before,
            has_brief: plan.brief.is_some_and(|brief| !brief.trim().is_empty()),
            keep: plan.keep.unwrap_or(false),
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
    /// Whether the task adds a store migration.
    pub migration: Option<bool>,
    /// The me-sim scene the task works on.
    pub scene: Option<String>,
    /// The improvement loop, which only the user and the console set: an explorer's or analyzer's is refused.
    pub loop_change: LoopChange,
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
        let scene = self
            .scene
            .as_deref()
            .map(|scene| headwork_core::backlog::check_scene(scene).map(str::to_owned))
            .transpose()?;
        Ok(ItemPlan {
            loop_spec: self.loop_change.spec().cloned().map(Box::new),
            brief,
            task_kind,
            model,
            review,
            merge: None,
            close: None,
            effort: None,
            migration: self.migration,
            scene,
            keep: None,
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
    /// The first day it may start.
    pub not_before: Option<BacklogDate>,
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
    if request.plan.loop_change == LoopChange::Off {
        return Err(Refusal::bad_input(LoopSpecError::OffOnAdd.to_string()).into());
    }
    let mut plan = request.plan.checked()?;
    plan.task_kind = plan
        .task_kind
        .or_else(|| Some(DEFAULT_CHILD_KIND.to_owned()));
    plannable(env, &project, plan.task_kind.as_deref())?;
    if let Some(brief) = plan.brief.as_deref() {
        go_checked(
            env,
            &project,
            plan.task_kind.as_deref().unwrap_or(DEFAULT_CHILD_KIND),
            brief,
            BriefOf::Child,
        )?;
    }
    let add = AddRequest {
        project,
        text: request.text,
        title: request.title,
        section: request.section.or(epic.draft.section),
        owner: request.owner,
        not_before: request.not_before,
        due: None,
        notes: Vec::new(),
        shape: ItemShape {
            kind: None,
            parent: Some(explorer.epic),
            after: request.after,
            installed: Vec::new(),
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
    Ok(changed(&[item]))
}

/// Changes a child of the explorer's epic that is in the backlog or blocked with no live task: its text, its first day
/// (`Some(None)` clears it) and its plan.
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
    not_before: Option<Option<BacklogDate>>,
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
    let kind = match plan.task_kind.clone() {
        Some(kind) => Some(kind),
        None => store.backlog_plan(id)?.task_kind,
    };
    plannable(env, &item.draft.project, kind.as_deref())?;
    if plan.brief.is_some() || plan.task_kind.is_some() {
        let stored = store.backlog_plan(id)?.brief;
        if let Some(brief) = plan.brief.clone().or(stored) {
            go_checked(
                env,
                &item.draft.project,
                kind.as_deref().unwrap_or(DEFAULT_CHILD_KIND),
                &brief,
                BriefOf::Child,
            )?;
        }
    }
    let edit = BacklogEdit {
        text,
        not_before,
        plan: ItemPlan {
            loop_spec: None,
            ..plan
        },
        loop_change: fields.loop_change.clone(),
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
    needs: DepNeeds,
) -> Result<Change> {
    explorer.in_progress(store)?;
    explorer.child(store, id)?;
    explorer.not_on_itself(on)?;
    if needs == DepNeeds::Installed {
        super::backlog::check_installable(store, env, on)?;
    }
    let item =
        store.add_backlog_dependencies_needing(id, on, needs, env.actor, Some(explorer.task.id))?;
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
