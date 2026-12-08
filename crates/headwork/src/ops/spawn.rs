//! `spawn`: create a task in `queued`, then start queued tasks, oldest first, while the start guard lets them.
//!
//! The brief holds the task only; the worker rules reach the session through the plugin's hooks. Only when no session
//! loads the plugin (neither `hooks.plugin_dir` nor the user's `settings.json` names it) are the rendered worker rules
//! appended to the brief instead.
//!
//! A spawn with `--allow-ask` commands appends the worker's first action, the `Allow` ask for them, to the brief. A
//! brief or allow-ask that names a user-only command under a kind that is not main-only is refused before the task
//! exists (`headwork_core::user_go`). A brief of kind `explore` without a `Writes:` path under `[hooks] brief_writable` is
//! refused as `explore-no-report`, unless the task is a part of an exploration.

use headwork_adapters::git::GitHost;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use headwork_core::backlog::{MoveVia, TaskHolds};
use headwork_core::config::{EXPLORE_KIND, TaskVars};
use headwork_core::lifecycle::Trigger;
use headwork_core::user_go::{self, GoFacts};
use headwork_core::{PermissionMode, Role, TaskName, TaskRequest, TaskShape};
use headwork_store::{NewSession, NewTask, Store, StoreError, Task, TaskId};
use serde::Serialize;

use super::backlog::item_defaults;
use super::explore;
use super::place::{self, Opening};
use super::rules::{self, Card};
use super::{Env, launch, slashed};

/// A task to create.
#[derive(Debug, Clone)]
pub struct SpawnRequest<'a> {
    /// What the task is.
    pub request: TaskRequest,
    /// The brief to copy into the home folder.
    pub brief: &'a Path,
    /// The task it waits for.
    pub depends_on: Option<TaskId>,
    /// The permission mode its sessions start in.
    pub permission_mode: PermissionMode,
    /// User-only commands the user asked a worker to run: the worker's first action is the `Allow` ask for them.
    pub allow_ask: &'a [String],
    /// The item an explorer is spawned for, recorded on the task: an epic it plans (`docs/backlog.md`, section 12) or an
    /// item it analyzes (section 15).
    pub epic: Option<Explored>,
    /// The base of a part of an integration epic, recorded before the task's worktree is made.
    pub base: Option<PartBase<'a>>,
    /// What the task plans that can collide with another task: a store migration, a me-sim scene (start holds).
    pub holds: TaskHolds,
}

/// The item an explorer is spawned for, recorded on its task (`tasks.epic_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Explored {
    /// An epic it plans: a re-plan explorer of the epic runner, or a respawn.
    Epic(i64),
    /// An item it analyzes (`backlog analyze`). Its rules are the analyzer's from the spawn on, before the analyze move
    /// links the task, so rules baked into the brief without the plugin are right too.
    Analysis(i64),
}

impl Explored {
    /// The item's id.
    #[must_use]
    pub const fn item(self) -> i64 {
        match self {
            Self::Epic(id) | Self::Analysis(id) => id,
        }
    }
}

/// The start point of a part of an integration epic (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartBase<'a> {
    /// The epic.
    pub epic: i64,
    /// The branch the part starts from: the epic branch, or the branch of the dependency it starts on early.
    pub branch: &'a str,
    /// The dependency it starts on early.
    pub dep_item: Option<i64>,
}

/// What happened to one queued task when the queue was run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum Outcome {
    /// Its pane runs.
    Started {
        /// The host surface.
        surface: String,
    },
    /// The start guard refused; it stays queued.
    Waiting {
        /// Why.
        reason: String,
    },
    /// The pane could not be opened; the task is `failed`.
    Failed {
        /// Why.
        error: String,
    },
}

/// One queued task and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pumped {
    /// `<project>-<slug>`.
    pub name: String,
    /// What happened.
    pub outcome: Outcome,
}

/// Creates the task, copies its brief, and runs the queue.
///
/// # Errors
///
/// Fails when the brief cannot be read or written, the user-only check or the admission guard refuses, or the store
/// fails.
pub fn spawn(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
) -> Result<(Task, Vec<Pumped>)> {
    let shape = TaskShape::Lead;
    spawn_shaped(store, env, new, shape)
}

/// [`spawn`] for a task linked to backlog item `item`: an exploration then needs no `Writes:` report path.
///
/// The request is joined with the item's planned holds and allowed commands (`item_defaults`) before the task exists.
/// Commands left out for a kind that is not main-only are logged as `item-allow-ask-skipped` on the task.
///
/// # Errors
///
/// As [`spawn`].
pub fn spawn_on_item(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
    item: i64,
    via: MoveVia,
) -> Result<(Task, Vec<Pumped>)> {
    let defaults = item_defaults(store, env.config, new, item, via)?;
    let merged = SpawnRequest {
        holds: defaults.holds,
        allow_ask: &defaults.allow_ask,
        ..new.clone()
    };
    let shape = TaskShape::Lead;
    let spawned = spawn_checked(store, env, &merged, shape, true)?;
    if defaults.left_out > 0 {
        store.append_event(
            env.actor,
            Some(spawned.0.id),
            None,
            "item-allow-ask-skipped",
            &serde_json::json!({
                "item": item,
                "kind": new.request.kind,
                "commands": defaults.left_out,
            }),
        )?;
    }
    Ok(spawned)
}

/// Creates the task in the given shape, copies its brief, and runs the queue: [`spawn`] for a top-level task, a lead's
/// `part_spawn` for a part.
///
/// # Errors
///
/// As [`spawn`]; the store also refuses a part whose lead is not a live lead of the same project.
pub fn spawn_shaped(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
    shape: TaskShape<TaskId>,
) -> Result<(Task, Vec<Pumped>)> {
    spawn_checked(store, env, new, shape, false)
}

/// `request` with the model and effort it leaves out: the flag table's (`flags::default_model`, `flags::default_effort`),
/// else, for the effort, the one the session's settings give the model.
fn with_table_flags(env: &Env<'_>, mut request: TaskRequest) -> TaskRequest {
    let model = request.model.unwrap_or_else(|| {
        let facts = super::flags::table_facts(env.config, &request.project, &request.kind, false);
        headwork_core::flags::default_model(
            &request.kind,
            request.review,
            facts.models,
            facts.allowed,
        )
    });
    request.model = Some(model);
    if request.effort.is_none() {
        request.effort = headwork_core::flags::default_effort(request.review);
    }
    if request.effort.is_none() {
        let main = env
            .config
            .project(&request.project)
            .map(|project| env.home.expand(&project.main))
            .unwrap_or_default();
        request.effort = Some(super::effort::resolve(env.home, model, &main));
    }
    request
}

fn spawn_checked(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
    shape: TaskShape<TaskId>,
    linked: bool,
) -> Result<(Task, Vec<Pumped>)> {
    super::sandbox::refuse_outside(env.home, "spawning a task")?;
    let brief = std::fs::read_to_string(new.brief)
        .with_context(|| format!("reading the brief {}", new.brief.display()))?;
    let name = TaskName::new(new.request.project.clone(), new.request.slug.clone());
    let brief = if new.request.kind == EXPLORE_KIND
        && !matches!(shape, TaskShape::Part { .. })
        && !(linked || new.epic.is_some())
    {
        explore::with_home_report(
            env,
            &format!("{}-{}", new.request.project, new.request.slug),
            brief,
        )
    } else {
        brief
    };
    let brief_path = env.home.brief_path(&name);
    let lead_allowed = match shape {
        TaskShape::Part { parent } => Some(
            store
                .user_only_allowed(parent)
                .context("reading the user-only commands the lead was allowed")?,
        ),
        TaskShape::Lead | TaskShape::Plain => None,
    };
    if new.request.kind == EXPLORE_KIND && !matches!(shape, TaskShape::Part { .. }) {
        explore::check_report(env, &brief, linked || new.epic.is_some())?;
    }
    let asks = match env.config.project(&new.request.project) {
        Some(project) => user_go::check_go(&GoFacts {
            project: &new.request.project,
            main_only: &project.main_only,
            user_only: &env.config.all_user_only(),
            kind: &new.request.kind,
            brief: &brief,
            allow_ask: new.allow_ask,
            lead_allowed: lead_allowed.as_deref(),
        })?,
        None => Vec::new(),
    };
    let brief = match user_go::first_action(&name, &asks) {
        section if section.is_empty() => brief,
        section => format!("{}\n\n{section}", brief.trim_end()),
    };
    keeps_brief(&brief_path, &brief)?;
    let task = store.create_task(
        env.config,
        &NewTask {
            request: with_table_flags(env, new.request.clone()),
            brief_path: slashed(&brief_path),
            depends_on: new.depends_on,
            permission_mode: new.permission_mode,
            shape,
            holds: new.holds.clone(),
        },
        env.actor,
    )?;
    record_origin(store, env, task.id, new)?;
    let task = store.task(task.id)?;
    if !asks.is_empty() {
        let commands: Vec<&str> = asks.iter().map(user_go::AllowAsk::command).collect();
        store.append_event(
            env.actor,
            Some(task.id),
            None,
            headwork_store::EVENT_ALLOW_ASK,
            &serde_json::json!({ "commands": commands }),
        )?;
    }
    if let Some(parent) = brief_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let brief = if launch::plugin_loaded(env.home, env.config) {
        brief
    } else {
        let dir = env.task_dir(&task)?;
        let parent = shape
            .parent()
            .map(|lead| store.task(lead).map(|lead| lead.name.to_string()))
            .transpose()?;
        let epic = super::epic::explored_epic(store, &task)?.is_some();
        let rules = rules::current(store, env.home, env.config, env.host)?.render(
            Role::Worker,
            env.config,
            env.exe,
            Some(&Card {
                task: &task,
                dir: &dir,
                parent: parent.as_deref(),
                epic,
                analyzer: matches!(new.epic, Some(Explored::Analysis(_))),
            }),
        );
        format!("{}\n\n{rules}", brief.trim_end())
    };
    std::fs::write(&brief_path, brief)
        .with_context(|| format!("writing {}", brief_path.display()))?;
    let pumped = pump_queue(store, env)?;
    Ok((store.task(task.id)?, pumped))
}

/// Records what a task is for: the epic an explorer plans and the base a part of an integration epic starts from.
fn record_origin(
    store: &mut Store,
    env: &Env<'_>,
    task: TaskId,
    new: &SpawnRequest<'_>,
) -> Result<()> {
    if let Some(explored) = new.epic {
        store.set_task_epic(task, explored.item(), env.actor)?;
    }
    if let Some(base) = new.base {
        store.record_task_base(task, base.epic, base.branch, base.dep_item)?;
    }
    Ok(())
}

/// Refuses to replace a brief file that holds another task's text: the file at `path` may be absent, or start with the
/// new brief (an earlier spawn of the same text, with the worker rules appended).
fn keeps_brief(path: &Path, brief: &str) -> Result<()> {
    let Ok(existing) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    ensure!(
        existing.trim_end().starts_with(brief.trim_end()),
        "the brief file {} already exists with other content and spawn would overwrite it; spawn under a new slug, or \
         pass that file's own path as the brief to keep its text",
        path.display()
    );
    Ok(())
}

/// Runs the queue ([`pump_queue`]), then the item runner, the epic runner and the analysis runner.
///
/// The item runner ([`super::items::run`]) starts the items the user said go to, at any hour, then the epic runner
/// ([`super::epic::run`]) starts the ready children of the epics in progress, and last the analysis runner
/// ([`super::analysis_runner::run`]) starts an analyzer for an idea never worked on, so approved work takes the free sessions
/// first; their starts come back as further lines. The runners never fail the pump.
///
/// # Errors
///
/// Fails only when the store fails.
pub fn pump(store: &mut Store, env: &Env<'_>, git: &dyn GitHost) -> Result<Vec<Pumped>> {
    super::sandbox::refuse_outside(env.home, "starting queued tasks")?;
    let mut out = pump_queue(store, env)?;
    out.extend(super::items::run(store, env, git));
    out.extend(super::epic::run(store, env, git));
    out.extend(super::analysis_runner::run(store, env, git));
    Ok(out)
}

/// Starts every queued task the start guard lets through, in queue order, and opens its pane.
///
/// A task whose pane cannot be opened becomes `failed`; the rest of the queue still runs. A spawn runs only this, so the
/// runner's own spawns never run the runner again.
///
/// # Errors
///
/// Fails only when the store fails.
pub fn pump_queue(store: &mut Store, env: &Env<'_>) -> Result<Vec<Pumped>> {
    super::sandbox::refuse_outside(env.home, "starting queued tasks")?;
    let mut out = Vec::new();
    for id in store.queued()? {
        let task = store.task(id)?;
        let name = task.name.to_string();
        let outcome = match store.start_task(id, env.actor) {
            Ok(_) => match open_pane(store, env, &task) {
                Ok(surface) => Outcome::Started { surface },
                Err(error) => {
                    store.append_event(
                        env.actor,
                        Some(id),
                        None,
                        "launch-error",
                        &launch::launch_error_data(&error),
                    )?;
                    store.transition(id, &Trigger::LaunchFailed, env.actor)?;
                    Outcome::Failed {
                        error: format!("{error:#}"),
                    }
                }
            },
            Err(StoreError::Refused { refusal, .. }) => Outcome::Waiting {
                reason: refusal.to_string(),
            },
            Err(error) => return Err(error.into()),
        };
        out.push(Pumped { name, outcome });
    }
    Ok(out)
}

/// Makes the worktree when the task needs one, trusts the project's main checkout, records the session, and starts
/// `headwork launch` in a pane of the project's workspace. Returns the surface.
fn open_pane(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<String> {
    let project = env.project(task)?;
    let main = env.main_path(task)?;
    let dir = env.task_dir(task)?;
    let slug = task.slug().as_str();
    let base_ref = store
        .task_base(task.id)?
        .map(|base| format!("origin/{}", base.base_branch));
    if !task.in_main {
        if !dir.exists() {
            let (main_text, dir_text) = (slashed(&main), slashed(&dir));
            let vars = TaskVars {
                slug,
                branch: slug,
                main: &main_text,
                worktree: &dir_text,
                base: base_ref.as_deref(),
            };
            env.worktrees(task)?.create(&project.worktree_new, &vars)?;
            ensure!(
                dir.is_dir(),
                "the worktree command did not create {}",
                dir.display()
            );
        }
        store.record_worktree(task.id, &slashed(&dir), slug, env.actor)?;
    }
    super::trust::before_start(store, env, task)?;
    let (workspace, fresh) = place::workspace_for(store, env, task, &main)?;
    let session_id = uuid::Uuid::new_v4().to_string();
    store.record_session(
        &NewSession {
            id: session_id.clone(),
            task_id: Some(task.id),
            role: Role::Worker,
            rc_name: task.name.to_string(),
            host: env.config.machine.host.as_str().to_owned(),
            host_workspace: Some(workspace.to_string()),
            host_surface: None,
        },
        env.actor,
    )?;
    let argv = vec![
        env.exe.display().to_string(),
        "launch".to_owned(),
        "--task".to_owned(),
        task.id.to_string(),
        "--home".to_owned(),
        env.home.root().display().to_string(),
    ];
    place::open(
        store,
        env,
        &Opening {
            task,
            session: &session_id,
            workspace: &workspace,
            fresh,
            dir: &dir,
            argv: &argv,
        },
    )
}
