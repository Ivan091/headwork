//! `spawn`: create a task in `queued`, then start queued tasks, oldest first, while the start guard lets them.
//!
//! The brief holds the task only; the worker rules reach the session through the plugin's hooks.
//!
//! A brief that names a user-only command under a kind that is not main-only is refused before the task
//! exists (`headwork_core::user_go`). A brief of kind `explore` without a `Writes:` path under `[hooks] brief_writable` is
//! refused as `explore-no-report`, unless the task is a part of an exploration.

use std::cell::OnceCell;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use headwork_core::backlog::{BacklogDraft, LoopSpec, TaskHolds};
use headwork_core::config::EXPLORE_KIND;
use headwork_core::user_go::{self, GoFacts};
use headwork_core::{CloseMode, PermissionMode, TaskName, TaskRequest, TaskShape};
use headwork_store::{BacklogMove, NewTask, Store, StoreError, Task, TaskId, TaskItem, TaskStart};
use serde::Serialize;

use super::backlog::item_holds;
use super::explore;
use super::open::{self, Opened};
use super::place;
use super::refusal::Refusal;
use super::{Env, slashed};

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
    /// The item an explorer is spawned for, recorded on the task: an epic it plans (`docs/backlog.md`, section 12) or an
    /// item it analyzes (section 15).
    pub epic: Option<Explored>,
    /// What the task plans that can collide with another task: a store migration, a me-sim scene (start holds).
    pub holds: TaskHolds,
}

/// The item an explorer is spawned for, recorded on its task (`tasks.epic_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Explored {
    /// An epic it plans: a re-plan explorer of the epic runner, or a respawn.
    Epic(i64),
    /// An item it analyzes (`backlog analyze`).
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
    /// The start answered with an error; the task stays `spawning` until the tick looks for its session.
    Unconfirmed {
        /// Why.
        error: String,
    },
    /// Its worktree could not be made; the task is `failed`.
    Failed {
        /// Why.
        error: String,
    },
    /// The task's start could not be judged or recorded; the rest of the queue went on.
    Errored {
        /// The task.
        task: TaskId,
        /// Why.
        error: String,
        /// Whether the terminal host cannot be run at all, so the task stays queued.
        host_cannot_run: bool,
    },
}

impl Outcome {
    /// Why the task is `failed`, of [`Outcome::Failed`].
    #[must_use]
    pub fn failure(&self) -> Option<String> {
        match self {
            Self::Failed { error } => Some(error.clone()),
            Self::Started { .. }
            | Self::Waiting { .. }
            | Self::Unconfirmed { .. }
            | Self::Errored { .. } => None,
        }
    }

    /// The task, the error and whether the host cannot be run, of [`Outcome::Errored`].
    #[must_use]
    pub fn errored(&self) -> Option<(TaskId, String, bool)> {
        match self {
            Self::Errored {
                task,
                error,
                host_cannot_run,
            } => Some((*task, error.clone(), *host_cannot_run)),
            Self::Started { .. }
            | Self::Waiting { .. }
            | Self::Unconfirmed { .. }
            | Self::Failed { .. } => None,
        }
    }
}

/// One queued task and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pumped {
    /// `<project>-<slug>`.
    pub name: String,
    /// What happened.
    pub outcome: Outcome,
}

/// [`spawn_shaped`] for a top-level task that works on backlog item `item`: the task is created and the item moved by `start`,
/// linked to it, in one transaction. An exploration then needs no `Writes:` report path.
///
/// The request is joined with the item's planned holds (`item_holds`) before the task exists. The task also takes the item's
/// loop, unless it is the item's own analyzer or epic explorer, and is then a standing session.
///
/// # Errors
///
/// As [`spawn_shaped`], and when the move is refused; a loop is also refused with close `silent`.
pub(super) fn spawn_on_item(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
    item: i64,
    start: BacklogMove<'_>,
) -> Result<(Task, Vec<Pumped>)> {
    let mut merged = SpawnRequest {
        holds: item_holds(store, new, item)?,
        ..new.clone()
    };
    let loop_spec = if new.epic.is_some_and(|explored| explored.item() == item) {
        None
    } else {
        store.backlog_plan(item)?.loop_spec.map(|spec| *spec)
    };
    if loop_spec.is_some() {
        if merged.request.close == CloseMode::Silent {
            return Err(Refusal::bad_input(
                "a loop is refused with close `silent`: its task is a standing session; plan `close` confirm or auto-when-clean",
            )
            .into());
        }
        merged.request.keep = true;
    }
    let on = TaskItem::Start { id: item, start };
    spawn_checked(store, env, &merged, TaskShape::Lead, &on, loop_spec)
}

/// [`spawn_shaped`] for a top-level task that gets the backlog item `draft` of its own, added and linked in the transaction
/// that creates the task.
///
/// # Errors
///
/// As [`spawn_shaped`].
pub(super) fn spawn_with_own_item(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
    draft: &BacklogDraft,
) -> Result<(Task, Vec<Pumped>)> {
    let on = TaskItem::Own(draft);
    spawn_checked(store, env, new, TaskShape::Lead, &on, None)
}

/// Creates the task in the given shape with no backlog item, copies its brief, and runs the queue: a lead's `part_spawn`.
///
/// # Errors
///
/// Fails when the brief cannot be read or written, the user-only check or the admission guard refuses, or the store fails
/// before the task exists; the store also refuses a part whose lead is not a live lead of the same project.
pub fn spawn_shaped(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
    shape: TaskShape<TaskId>,
) -> Result<(Task, Vec<Pumped>)> {
    spawn_checked(store, env, new, shape, &TaskItem::None, None)
}

/// `request` with the model and effort it leaves out: the flag table's (`flags::default_model`, `flags::default_effort`),
/// else, for the effort, the one the session's settings give the model.
fn with_table_flags(env: &Env<'_>, mut request: TaskRequest) -> TaskRequest {
    let model = request.model.unwrap_or_else(|| {
        let facts = super::flags::table_facts(env.config, &request.project, &request.kind);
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

/// Creates the task, its brief file and its item's link as one step, then runs the queue.
///
/// Another process may start the task as soon as it is stored, so its brief is written inside the transaction, once nothing can
/// refuse the task any more; a brief written for a task that was not stored after all is removed. From then on the task's own
/// lifecycle settles what fails, so a queue that cannot be read is told as the task's outcome, never as an error.
fn spawn_checked(
    store: &mut Store,
    env: &Env<'_>,
    new: &SpawnRequest<'_>,
    shape: TaskShape<TaskId>,
    item: &TaskItem<'_>,
    loop_spec: Option<LoopSpec>,
) -> Result<(Task, Vec<Pumped>)> {
    super::sandbox::refuse_outside(env.home, "spawning a task")?;
    let linked = matches!(item, TaskItem::Start { .. });
    super::sandbox::refuse_path(env.home, "the brief", new.brief)?;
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
    if let Some(project) = env.config.project(&new.request.project) {
        user_go::check_go(&GoFacts {
            project: &new.request.project,
            main_only: &project.main_only,
            user_only: &env.config.all_allowable(),
            user_only_except: &env.config.all_user_only_except(),
            kind: &new.request.kind,
            brief: &brief,
            lead_allowed: lead_allowed.as_deref(),
        })?;
    }
    let task = NewTask {
        request: with_table_flags(env, new.request.clone()),
        brief_path: slashed(&brief_path),
        depends_on: new.depends_on,
        permission_mode: new.permission_mode,
        shape,
        holds: new.holds.clone(),
        loop_spec,
    };
    let start = TaskStart {
        task: &task,
        item: item.clone(),
        explores: new.epic.map(Explored::item),
    };
    let mut written = false;
    let created = store.create_task_on(env.config, &start, env.actor, || {
        keeps_brief(&brief_path, &brief)?;
        written = !brief_path.exists();
        write_brief(&brief_path, &brief)
    });
    let task = created.inspect_err(|_| {
        if written {
            std::fs::remove_file(&brief_path).ok();
        }
    })?;
    let pumped = pump_queue(store, env).unwrap_or_else(|error| {
        vec![Pumped {
            name: task.name.to_string(),
            outcome: Outcome::Errored {
                task: task.id,
                error: format!("{error:#}"),
                host_cannot_run: false,
            },
        }]
    });
    Ok((store.task(task.id).unwrap_or(task), pumped))
}

fn write_brief(path: &Path, brief: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(path, brief).with_context(|| format!("writing {}", path.display()))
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
pub fn pump(store: &mut Store, env: &Env<'_>) -> Result<Vec<Pumped>> {
    super::sandbox::refuse_outside(env.home, "starting queued tasks")?;
    let mut out = pump_queue(store, env)?;
    out.extend(super::items::run(store, env));
    out.extend(super::epic::run(store, env));
    out.extend(super::analysis_runner::run(store, env));
    Ok(out)
}

/// Starts every queued task the start guard lets through, in queue order, and opens its pane.
///
/// A task whose pane cannot be opened comes back [`Outcome::Unconfirmed`], and one whose start cannot be judged or recorded comes back
/// [`Outcome::Errored`]; the rest of the queue still runs. While the terminal host cannot be run at all, a task that would
/// start stays queued and comes back [`Outcome::Errored`]; the host is asked only when there is such a task. A spawn runs only
/// this, so the runner's own spawns never run the runner again.
///
/// # Errors
///
/// Fails only when the queue cannot be read.
pub fn pump_queue(store: &mut Store, env: &Env<'_>) -> Result<Vec<Pumped>> {
    super::sandbox::refuse_outside(env.home, "starting queued tasks")?;
    let mut out = Vec::new();
    let host = OnceCell::new();
    for id in store.queued()? {
        let pumped = pump_one(store, env, id, &host).unwrap_or_else(|error| Pumped {
            name: store
                .task(id)
                .map_or_else(|_| format!("task {id}"), |task| task.name.to_string()),
            outcome: Outcome::Errored {
                task: id,
                error: format!("{error:#}"),
                host_cannot_run: super::host_cannot_run(&error),
            },
        });
        out.push(pumped);
    }
    Ok(out)
}

/// `host` keeps why the host cannot be run, once it was asked.
fn pump_one(
    store: &mut Store,
    env: &Env<'_>,
    id: TaskId,
    host: &OnceCell<Option<String>>,
) -> Result<Pumped> {
    let task = store.task(id)?;
    let name = task.name.to_string();
    if let Some(reason) = place::refused(store, env, &task) {
        return Ok(Pumped {
            name,
            outcome: Outcome::Waiting { reason },
        });
    }
    if store.start_would_pass(id)?
        && let Some(error) = host.get_or_init(|| unrunnable(env))
    {
        return Ok(Pumped {
            name,
            outcome: Outcome::Errored {
                task: id,
                error: error.clone(),
                host_cannot_run: true,
            },
        });
    }
    let outcome = match store.start_task(id, env.actor) {
        Ok(_) => match open::open(store, env, &task, env.home.claude_dir())? {
            Opened::Pane { surface } => Outcome::Started { surface },
            Opened::Unconfirmed { error } => Outcome::Unconfirmed { error },
            Opened::Failed { error } => Outcome::Failed { error },
        },
        Err(StoreError::Refused { refusal, .. }) => Outcome::Waiting {
            reason: refusal.to_string(),
        },
        Err(error) => return Err(error.into()),
    };
    Ok(Pumped { name, outcome })
}

/// Why the terminal host cannot be run at all, if it cannot.
fn unrunnable(env: &Env<'_>) -> Option<String> {
    env.host
        .ping()
        .err()
        .filter(headwork_adapters::host::HostError::cannot_run)
        .map(|error| error.to_string())
}
