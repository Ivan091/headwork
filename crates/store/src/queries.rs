//! Reads and writes of tasks, sessions, asks, projects and events.

use std::num::NonZeroU32;

use headwork_core::backlog::{LoopSpec, TaskHolds};
use headwork_core::lifecycle::{Dependency, FableGate, StartFacts, droppable};
use headwork_core::review::Level;
use headwork_core::{
    Actor, AdmissionRefusal, AskKind, AskState, CloseMode, Config, DecidedBy, Effort, MachineMode,
    MergeMode, PermissionMode, ProjectConfig, ProjectName, Refusal, Role, SessionState, Slug, Step,
    TaskName, TaskRequest, TaskShape, TaskState, Trigger, admit, apply,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::records::{
    AskId, AskRow, Board, BoardTask, EventRecord, PrRow, ProjectRow, Task, TaskId,
};
use crate::waiting::DIALOG_ASK_KINDS;
use crate::{NOW, Store, StoreError};

/// The event of a task's state change, with `from` and `to`.
pub(crate) const EVENT_TRANSITION: &str = "transition";
/// The event of a new task; its actor is who created it.
pub(crate) const EVENT_TASK_CREATED: &str = "task-created";

/// The event of a further try of a task's start, logged before it: `after_s`, how long the try before it was silent, and its
/// `error`.
pub const EVENT_LAUNCH_RETRY: &str = "launch-retry";

/// The event a change of a task's close mode or planned review logs.
pub const EVENT_FLAGS_SET: &str = "flags-set";

/// The event the user's release of a standing session logs when it clears the task's `keep`, with `via`: how the user
/// released it (`cli`, `console`, `desk`, `tab`, or `ask` for the ask of a stopped loop).
pub const EVENT_KEEP_CLEARED: &str = "keep-cleared";

/// The event the user's start or typed word logs when it sets a task's `keep`, with `via` (`start`, `cli`, `console`,
/// `desk` or `tab`): how the user made it a standing session.
pub const EVENT_KEEP_SET: &str = "keep-set";

/// The event a refused flag change (`merge auto` that `check_merge` turned down) logs.
pub const EVENT_FLAGS_REFUSED: &str = "flags-refused";

/// The answer to a Fable approval ask that lets the task start.
pub const FABLE_ALLOW: &str = "Allow Fable";

const FABLE_DECLINE: &str = "Use Opus instead";

const TASK_COLUMNS: &str = "id, project, slug, kind, state, state_before_park, model, keep, in_main, depends_on, \
                            fable_ask, brief_path, last_report, queued_at, updated_at, permission_mode, effort, parent_id, lead, \
                            close_mode, review_plan, epic_id, merge_mode, \
                            loop_goal, loop_max_cycles, loop_metric";

/// A task to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTask {
    /// What was asked for.
    pub request: TaskRequest,
    /// The brief file.
    pub brief_path: String,
    /// The task it waits for.
    pub depends_on: Option<TaskId>,
    /// The permission mode its sessions start in.
    pub permission_mode: PermissionMode,
    /// A lead, a part of a lead, or neither.
    pub shape: TaskShape<TaskId>,
    /// What it plans that can collide with another task, written in the same insert.
    pub holds: TaskHolds,
    /// The improvement loop it works; a task with one is always a standing session (`keep`).
    pub loop_spec: Option<LoopSpec>,
}

/// A session to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    /// The Claude session id.
    pub id: String,
    /// The task, none for a session without a task.
    pub task_id: Option<TaskId>,
    /// The role.
    pub role: Role,
    /// The Remote Control name.
    pub rc_name: String,
    /// The terminal host.
    pub host: String,
    /// The host workspace.
    pub host_workspace: Option<String>,
    /// The host pane.
    pub host_surface: Option<String>,
}

/// An ask to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAsk {
    /// The task, if any.
    pub task_id: Option<TaskId>,
    /// The asking session, if any.
    pub session_id: Option<String>,
    /// What it waits on.
    pub kind: AskKind,
    /// The question.
    pub question: String,
    /// The options, in order.
    pub options: Vec<String>,
    /// The `AskUserQuestion` header of the first question, if the ask came from one.
    pub header: Option<String>,
}

/// Which events to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventFilter {
    /// Only this task's events.
    pub task: Option<TaskId>,
    /// At most this many, the newest, returned oldest first.
    pub limit: u32,
}

struct RawTask {
    id: i64,
    project: String,
    slug: String,
    kind: String,
    state: String,
    state_before_park: Option<String>,
    model: String,
    keep: bool,
    in_main: bool,
    depends_on: Option<i64>,
    fable_ask: Option<i64>,
    brief_path: String,
    last_report: Option<String>,
    queued_at: String,
    updated_at: String,
    permission_mode: String,
    effort: Option<String>,
    parent_id: Option<i64>,
    lead: bool,
    close_mode: String,
    review_plan: Option<u8>,
    epic_id: Option<i64>,
    merge_mode: String,
    loop_goal: Option<String>,
    loop_max_cycles: Option<i64>,
    loop_metric: Option<String>,
}

impl RawTask {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            project: row.get(1)?,
            slug: row.get(2)?,
            kind: row.get(3)?,
            state: row.get(4)?,
            state_before_park: row.get(5)?,
            model: row.get(6)?,
            keep: row.get(7)?,
            in_main: row.get(8)?,
            depends_on: row.get(9)?,
            fable_ask: row.get(10)?,
            brief_path: row.get(11)?,
            last_report: row.get(12)?,
            queued_at: row.get(13)?,
            updated_at: row.get(14)?,
            permission_mode: row.get(15)?,
            effort: row.get(16)?,
            parent_id: row.get(17)?,
            lead: row.get(18)?,
            close_mode: row.get(19)?,
            review_plan: row.get(20)?,
            epic_id: row.get(21)?,
            merge_mode: row.get(22)?,
            loop_goal: row.get(23)?,
            loop_max_cycles: row.get(24)?,
            loop_metric: row.get(25)?,
        })
    }

    fn into_task(self) -> Result<Task, StoreError> {
        Ok(Task {
            id: TaskId(self.id),
            name: TaskName::new(ProjectName::new(self.project)?, Slug::new(self.slug)?),
            kind: self.kind,
            state: self.state.parse()?,
            state_before_park: self
                .state_before_park
                .map(|state| state.parse())
                .transpose()?,
            model: self.model.parse()?,
            permission_mode: self.permission_mode.parse()?,
            effort: self.effort.map(|effort| effort.parse()).transpose()?,
            keep: self.keep,
            loop_spec: crate::loop_spec::from_columns(
                self.loop_goal,
                self.loop_max_cycles,
                self.loop_metric,
            )?,
            close: self.close_mode.parse()?,
            merge: self.merge_mode.parse()?,
            review_plan: self
                .review_plan
                .map(Level::try_from)
                .transpose()
                .map_err(|error| StoreError::OutOfRange(i64::from(error.0)))?,
            in_main: self.in_main,
            depends_on: self.depends_on.map(TaskId),
            shape: TaskShape::from_columns(self.parent_id.map(TaskId), self.lead)?,
            fable_ask: self.fable_ask.map(AskId),
            brief_path: self.brief_path,
            last_report: self.last_report,
            queued_at: self.queued_at,
            updated_at: self.updated_at,
            epic: self.epic_id,
        })
    }
}

pub(crate) fn insert_event(
    conn: &Connection,
    actor: Actor,
    task: Option<TaskId>,
    session: Option<&str>,
    kind: &str,
    data: &serde_json::Value,
) -> Result<(), StoreError> {
    conn.execute(
        &format!("INSERT INTO events (at, actor, task_id, session_id, type, data) VALUES ({NOW}, ?1, ?2, ?3, ?4, ?5)"),
        params![actor.as_str(), task.map(|id| id.0), session, kind, data.to_string()],
    )?;
    Ok(())
}

/// Clears a task's `keep` inside a transaction, as [`Store::clear_task_keep`] says; returns whether it was set.
pub(crate) fn clear_keep_in(
    tx: &Transaction<'_>,
    task: TaskId,
    via: &str,
    actor: Actor,
) -> Result<bool, StoreError> {
    let keep: Option<bool> = tx
        .query_row(
            "SELECT keep FROM tasks WHERE id = ?1",
            params![task.0],
            |row| row.get(0),
        )
        .optional()?;
    let Some(keep) = keep else {
        return Err(StoreError::UnknownTask(task.0));
    };
    if !keep {
        return Ok(false);
    }
    tx.execute("UPDATE tasks SET keep = 0 WHERE id = ?1", params![task.0])?;
    tx.execute(
        "UPDATE sessions SET rules_seen = 0 WHERE task_id = ?1 AND state = 'live'",
        params![task.0],
    )?;
    insert_event(
        tx,
        actor,
        Some(task),
        None,
        EVENT_KEEP_CLEARED,
        &serde_json::json!({ "via": via }),
    )?;
    Ok(true)
}

fn parts_of(conn: &Connection, lead: TaskId) -> Result<Vec<TaskId>, StoreError> {
    Ok(conn
        .prepare("SELECT id FROM tasks WHERE parent_id = ?1 ORDER BY id")?
        .query_map(params![lead.0], |row| row.get(0).map(TaskId))?
        .collect::<Result<_, _>>()?)
}

/// Applies a trigger inside a transaction and logs the transition; a refusal comes back with the task, unlogged,
/// for the caller to log once the transaction is rolled back.
pub(crate) fn apply_in(
    tx: &Transaction<'_>,
    id: TaskId,
    trigger: &Trigger,
    actor: Actor,
) -> Result<Result<Step, (Task, Refusal)>, StoreError> {
    let task = load_task(tx, id)?;
    match apply(&task.snapshot(), trigger) {
        Ok(step) => {
            tx.execute(
                &format!("UPDATE tasks SET state = ?1, state_before_park = ?2, updated_at = {NOW} WHERE id = ?3"),
                params![step.to.as_str(), step.state_before_park.map(TaskState::as_str), id.0],
            )?;
            let data =
                serde_json::json!({ "trigger": trigger.name(), "from": step.from, "to": step.to });
            insert_event(tx, actor, Some(id), None, EVENT_TRANSITION, &data)?;
            crate::backlog::task_ended(tx, &task, step.to, actor)?;
            Ok(Ok(step))
        }
        Err(refusal) => Ok(Err((task, refusal))),
    }
}

/// Logs a refused transition and returns the error to give back.
fn log_refusal(
    conn: &Connection,
    task: &Task,
    trigger: &Trigger,
    actor: Actor,
    refusal: Refusal,
) -> Result<StoreError, StoreError> {
    let data = serde_json::json!({
        "trigger": trigger.name(), "state": task.state, "reason": refusal.to_string(),
    });
    if !(matches!(
        refusal,
        Refusal::DependencyGone | Refusal::Held(_) | Refusal::DispatchPaused
    ) && last_refusal_is(conn, task.id, &data)?)
    {
        insert_event(conn, actor, Some(task.id), None, "refused", &data)?;
    }
    Ok(StoreError::Refused {
        task: task.name.to_string(),
        refusal,
    })
}

/// Whether the task's newest `refused` event says exactly `data`: a refusal that repeats is not logged again.
fn last_refusal_is(
    conn: &Connection,
    id: TaskId,
    data: &serde_json::Value,
) -> Result<bool, StoreError> {
    let last: Option<String> = conn
        .query_row(
            "SELECT data FROM events WHERE task_id = ?1 AND type = 'refused' ORDER BY id DESC LIMIT 1",
            params![id.0],
            |row| row.get(0),
        )
        .optional()?;
    Ok(last
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|last| &last == data))
}

pub(crate) fn load_task(conn: &Connection, id: TaskId) -> Result<Task, StoreError> {
    conn.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"),
        params![id.0],
        RawTask::read,
    )
    .optional()?
    .ok_or(StoreError::UnknownTask(id.0))?
    .into_task()
}

pub(crate) fn machine_mode(conn: &Connection) -> Result<MachineMode, StoreError> {
    let mode: String = conn.query_row("SELECT mode FROM machine WHERE id = 1", [], |row| {
        row.get(0)
    })?;
    Ok(mode.parse()?)
}

/// A stable FNV-1a hash of a project's config, to see when it changed.
fn config_hash(project: &ProjectConfig) -> Result<String, StoreError> {
    let text = serde_json::to_string(project)?;
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    Ok(format!("{hash:016x}"))
}

pub(crate) fn upsert_project(
    tx: &Transaction<'_>,
    name: &ProjectName,
    project: &ProjectConfig,
) -> Result<bool, StoreError> {
    let hash = config_hash(project)?;
    let enabled = project.enabled;
    let changed = tx.execute(
        "INSERT INTO projects (name, main_path, config_hash, enabled) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(name) DO UPDATE SET main_path = excluded.main_path, config_hash = excluded.config_hash,
             enabled = excluded.enabled
         WHERE projects.main_path <> excluded.main_path OR projects.config_hash <> excluded.config_hash
             OR projects.enabled <> excluded.enabled",
        params![name.as_str(), project.main, hash, enabled],
    )?;
    Ok(changed > 0)
}

struct LiveTask {
    id: i64,
    project: String,
    kind: String,
    state: TaskState,
    in_main: bool,
    session_over: bool,
    waiting: bool,
}

impl LiveTask {
    /// Its session is starting, running or closing, waiting on the user or not: it holds its pane and checkout.
    const fn holds_session(&self) -> bool {
        self.state.holds_session(self.session_over)
    }

    /// It holds a session and works: its session does not wait on the user with nothing else running.
    const fn works(&self) -> bool {
        self.holds_session() && !self.waiting
    }

    /// It holds a session only to wait on the user, running nothing else.
    const fn waits(&self) -> bool {
        self.holds_session() && self.waiting
    }
}

/// The SQL of "the newest session of task `task` is over": ended, gone, or none at all.
fn session_over_sql(task: &str) -> String {
    format!(
        "COALESCE((SELECT s.state IN ('ended', 'gone') FROM sessions s WHERE s.task_id = {task}.id
                   ORDER BY s.started_at DESC, s.rowid DESC LIMIT 1), 1)"
    )
}

/// The SQL of "the newest session of task `task` only waits": a dialog ask is pending or open behind its waiting mark, or
/// the task is working, in review or merged and its session carries the idle mark.
fn session_waiting_sql(task: &str) -> String {
    format!(
        "(COALESCE((SELECT s.waiting_since IS NOT NULL AND EXISTS (SELECT 1 FROM asks a
                        WHERE a.session_id = s.id AND a.state IN ('pending', 'open')
                          AND a.kind IN {DIALOG_ASK_KINDS})
                    FROM sessions s WHERE s.task_id = {task}.id
                    ORDER BY s.started_at DESC, s.rowid DESC LIMIT 1), 0)
          OR ({task}.state IN ('working', 'in_review', 'merged')
              AND COALESCE((SELECT s.idle_since IS NOT NULL FROM sessions s WHERE s.task_id = {task}.id
                            ORDER BY s.started_at DESC, s.rowid DESC LIMIT 1), 0)))"
    )
}

/// The states of `TaskState::has_session`, as SQL; a test keeps the list equal to the Rust predicate.
const SESSION_STATES_SQL: &str =
    "'spawning', 'working', 'needs_user', 'in_review', 'merged', 'closing', 'parking'";

/// The SQL of [`LiveTask::waits`] for the task row aliased `task`: it holds a session (`TaskState::has_session`, but a closing
/// task whose session is over) and its newest session only waits. `store/tests/wip_active.rs` checks it against the Rust predicate.
pub(crate) fn task_waits_sql(task: &str) -> String {
    let over = session_over_sql(task);
    let waiting = session_waiting_sql(task);
    format!(
        "({task}.state IN ({SESSION_STATES_SQL})
          AND NOT ({task}.state = 'closing' AND {over}) AND {waiting})"
    )
}

fn is_review_part(task: &Task) -> bool {
    task.kind == headwork_core::config::REVIEW_KIND && matches!(task.shape, TaskShape::Part { .. })
}

fn live_tasks(conn: &Connection) -> Result<Vec<LiveTask>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT t.project, t.kind, t.state, t.in_main, {over}, {waiting}, t.id
         FROM tasks t WHERE t.state <> 'closed'",
        over = session_over_sql("t"),
        waiting = session_waiting_sql("t"),
    ))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get(1)?,
                row.get::<_, String>(2)?,
                row.get(3)?,
                (row.get(4)?, row.get(5)?),
                row.get::<_, i64>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(
            |(project, kind, state, in_main, (session_over, waiting), id)| {
                Ok(LiveTask {
                    id,
                    project,
                    kind,
                    state: state.parse()?,
                    in_main,
                    session_over,
                    waiting,
                })
            },
        )
        .collect()
}

/// A task ending (`closing` or `closed`) whose recorded pull requests are all merged, there being at least one: it
/// delivered even when it closed without passing through `merged`, as a forced close from `in_review` does. `?1` is the
/// task's id.
const DELIVERED: &str = "state IN ('closing', 'closed')
    AND EXISTS (SELECT 1 FROM prs WHERE task_id = ?1)
    AND NOT EXISTS (SELECT 1 FROM prs WHERE task_id = ?1 AND state <> 'merged')";

/// Checks that a new part may go under `lead`: a live lead of the same project.
fn check_lead(conn: &Connection, lead: TaskId, project: &ProjectName) -> Result<(), StoreError> {
    let task = load_task(conn, lead)?;
    let refuse = |reason| StoreError::NotALead {
        lead: task.name.to_string(),
        reason,
    };
    if !task.shape.is_lead() {
        return Err(refuse("it is not a lead"));
    }
    if task.project() != project {
        return Err(refuse(
            "a part runs in its lead's project; another project's work is a new task",
        ));
    }
    if !droppable(task.state) {
        return Err(refuse("the lead is closing or over"));
    }
    Ok(())
}

/// Creates a task in `queued` inside `tx`, as [`Store::create_task`] describes.
pub(crate) fn create_in(
    tx: &Transaction<'_>,
    config: &Config,
    new: &NewTask,
    actor: Actor,
    despite_pause: bool,
) -> Result<TaskId, StoreError> {
    let request = &TaskRequest {
        keep: new.request.keep || new.loop_spec.is_some(),
        ..new.request.clone()
    };
    let name_taken: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM tasks WHERE project = ?1 AND slug = ?2 AND state <> 'closed')",
        params![request.project.as_str(), request.slug.as_str()],
        |row| row.get(0),
    )?;
    let parent = new.shape.parent();
    let dispatch = crate::dispatch::gate_for_new(tx, parent, despite_pause)?;
    let standing = if request.keep {
        Store::standing_holders(tx)?
    } else {
        Vec::new()
    };
    let machine = machine_mode(tx)?;
    let admitted = admit(config, request, name_taken, machine, dispatch, &standing)?;
    if let TaskShape::Part { parent } = new.shape {
        check_lead(tx, parent, &request.project)?;
    }
    if let Some(project) = config.project(&request.project) {
        upsert_project(tx, &request.project, project)?;
    }
    tx.execute(
        &format!(
            "INSERT INTO tasks (project, slug, kind, state, model, keep, in_main, depends_on, brief_path, queued_at,
                 updated_at, permission_mode, effort, parent_id, lead, close_mode, review_plan, merge_mode,
                 migration, scene, loop_goal, loop_max_cycles, loop_metric)
             VALUES (?1, ?2, ?3, 'queued', ?4, ?5, ?6, ?7, ?8, {NOW}, {NOW}, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)"
        ),
        params![
            request.project.as_str(),
            request.slug.as_str(),
            request.kind,
            admitted.model.as_str(),
            request.keep,
            request.in_main,
            new.depends_on.map(|id| id.0),
            new.brief_path,
            new.permission_mode.as_str(),
            request.effort.map(Effort::as_str),
            new.shape.parent().map(|id| id.0),
            new.shape.is_lead(),
            request.close.as_str(),
            request.review.map(Level::number),
            request.merge.as_str(),
            new.holds.migration,
            new.holds.scene,
            new.loop_spec.as_ref().map(LoopSpec::goal),
            new.loop_spec.as_ref().and_then(LoopSpec::max_cycles).map(NonZeroU32::get),
            new.loop_spec.as_ref().and_then(LoopSpec::metric),
        ],
    )?;
    let id = TaskId(tx.last_insert_rowid());
    let name = TaskName::new(request.project.clone(), request.slug.clone());
    if admitted.needs_fable_approval {
        let ask = NewAsk {
            task_id: Some(id),
            session_id: None,
            kind: AskKind::Tool,
            question: format!("Allow Fable for {name}?"),
            options: vec![FABLE_ALLOW.to_owned(), FABLE_DECLINE.to_owned()],
            header: None,
        };
        let ask_id = insert_ask(tx, &ask, AskState::Pending)?;
        tx.execute(
            "UPDATE tasks SET fable_ask = ?1 WHERE id = ?2",
            params![ask_id.0, id.0],
        )?;
    }
    let data = serde_json::json!({
        "name": name.to_string(), "kind": request.kind, "model": admitted.model, "effort": admitted.effort, "in_main": request.in_main,
        "keep": request.keep, "shape": new.shape, "close": request.close, "merge": request.merge,
        "review": request.review.map_or(0, Level::number),
        "decided_by": request.decision.as_ref().map(|decision| decision.decided_by),
        "reason": request.decision.as_ref().map(|decision| decision.reason.as_str()),
    });
    insert_event(tx, actor, Some(id), None, EVENT_TASK_CREATED, &data)?;
    if dispatch == headwork_core::DispatchGate::Overridden {
        crate::dispatch::override_in(tx, id, actor)?;
    }
    Ok(id)
}

fn count(n: usize) -> Result<u32, StoreError> {
    u32::try_from(n).map_err(|_| StoreError::OutOfRange(i64::MAX))
}

impl Store {
    /// The tasks that hold a session only to wait on the user: a dialog ask pending or open, or an idle mark in `working`,
    /// `in_review` or `merged`. The In progress limit does not count them (`docs/decisions/2026-12-13-wip-counts-active-work.md`).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn waiting_task_ids(&self) -> Result<std::collections::BTreeSet<i64>, StoreError> {
        Ok(live_tasks(&self.conn)?
            .into_iter()
            .filter(LiveTask::waits)
            .map(|task| task.id)
            .collect())
    }

    /// Records the configured projects: new and changed ones are written, ones gone from the config are disabled.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn sync_projects(&mut self, config: &Config) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let mut changed = Vec::new();
        for (name, project) in &config.projects {
            if upsert_project(&tx, name, project)? {
                changed.push(name.as_str().to_owned());
            }
        }
        let known: Vec<String> = tx
            .prepare("SELECT name FROM projects WHERE enabled = 1")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for name in known {
            if !config
                .projects
                .keys()
                .any(|configured| configured.as_str() == name)
            {
                tx.execute(
                    "UPDATE projects SET enabled = 0 WHERE name = ?1",
                    params![name],
                )?;
                changed.push(name);
            }
        }
        if !changed.is_empty() {
            insert_event(
                &tx,
                Actor::User,
                None,
                None,
                "projects-synced",
                &serde_json::json!({ "changed": changed }),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Creates a task in `queued` after the admission guard. A Fable task that needs the user's approval gets a tool
    /// ask, which must be answered with [`FABLE_ALLOW`] before the task may start.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotAdmitted`] when the guard refuses, or the SQLite error.
    pub fn create_task(
        &mut self,
        config: &Config,
        new: &NewTask,
        actor: Actor,
    ) -> Result<Task, StoreError> {
        let despite_pause = self.despite_pause;
        let tx = self.conn.transaction()?;
        let id = create_in(&tx, config, new, actor, despite_pause)?;
        tx.commit()?;
        load_task(&self.conn, id)
    }

    /// Clears a task's `keep` and takes a block of its own loop off the item, since a released loop has nothing left to decide;
    /// logs [`EVENT_KEEP_CLEARED`] with `via`, and marks the rules of its live session unseen,
    /// so the session's next prompt gets the plain worker rules (with `Closing yourself`). Returns whether it was set; a
    /// task already without `keep` is left alone and logs nothing. Who may call it is the caller's check: only the user
    /// releases a standing session.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownTask`] or the SQLite error.
    pub fn clear_task_keep(
        &mut self,
        task: TaskId,
        via: &str,
        actor: Actor,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let was_set = clear_keep_in(&tx, task, via, actor)?;
        if was_set {
            crate::loop_cycles::lift_block_of_released(&tx, task, actor)?;
        }
        tx.commit()?;
        Ok(was_set)
    }

    /// Sets a task's `keep`, logging [`EVENT_KEEP_SET`] with `via`, and marks the rules of its live session unseen, so the
    /// session's next prompt gets the `Standing session` rules. Returns whether it was off; a task already with `keep`
    /// is left alone and logs nothing. Who may call it is the caller's check: only the user makes a standing session.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownTask`] or the SQLite error.
    pub fn set_task_keep(
        &mut self,
        task: TaskId,
        via: &str,
        actor: Actor,
        max: u32,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let keep: Option<bool> = tx
            .query_row(
                "SELECT keep FROM tasks WHERE id = ?1",
                params![task.0],
                |row| row.get(0),
            )
            .optional()?;
        let Some(keep) = keep else {
            return Err(StoreError::UnknownTask(task.0));
        };
        if keep {
            return Ok(false);
        }
        let holders = Self::standing_holders(&tx)?;
        if max > 0 && u32::try_from(holders.len()).unwrap_or(u32::MAX) >= max {
            return Err(AdmissionRefusal::StandingCap { max, holders }.into());
        }
        tx.execute("UPDATE tasks SET keep = 1 WHERE id = ?1", params![task.0])?;
        tx.execute(
            "UPDATE sessions SET rules_seen = 0 WHERE task_id = ?1 AND state = 'live'",
            params![task.0],
        )?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_KEEP_SET,
            &serde_json::json!({ "via": via }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Sets a task's merge mode, logging `flags-set` with who decided.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownTask`] or the SQLite error.
    pub fn set_task_merge(
        &mut self,
        task: TaskId,
        merge: MergeMode,
        decided_by: DecidedBy,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE tasks SET merge_mode = ?1 WHERE id = ?2",
            params![merge.as_str(), task.0],
        )?;
        if changed == 0 {
            return Err(StoreError::UnknownTask(task.0));
        }
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_FLAGS_SET,
            &serde_json::json!({ "merge": merge, "decided_by": decided_by }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Sets a task's close mode, logging `flags-set` with who decided.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownTask`] or the SQLite error.
    pub fn set_task_close(
        &mut self,
        task: TaskId,
        close: CloseMode,
        decided_by: DecidedBy,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE tasks SET close_mode = ?1 WHERE id = ?2",
            params![close.as_str(), task.0],
        )?;
        if changed == 0 {
            return Err(StoreError::UnknownTask(task.0));
        }
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_FLAGS_SET,
            &serde_json::json!({ "close": close, "decided_by": decided_by }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Clears a task's planned review without logging it.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn clear_review_plan(&mut self, task: TaskId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE tasks SET review_plan = NULL WHERE id = ?1",
            params![task.0],
        )?;
        Ok(())
    }

    /// Sets or clears a task's planned review, logging `flags-set` with who decided.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownTask`] or the SQLite error.
    pub fn set_review_plan(
        &mut self,
        task: TaskId,
        plan: Option<Level>,
        decided_by: DecidedBy,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE tasks SET review_plan = ?1 WHERE id = ?2",
            params![plan.map(Level::number), task.0],
        )?;
        if changed == 0 {
            return Err(StoreError::UnknownTask(task.0));
        }
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_FLAGS_SET,
            &serde_json::json!({ "review": plan.map_or(0, Level::number), "decided_by": decided_by }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The task with this id.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownTask`] or a read error.
    pub fn task(&self, id: TaskId) -> Result<Task, StoreError> {
        load_task(&self.conn, id)
    }

    /// Finds a task by `<project>-<slug>` or `<project>/<slug>`: the live one, else the newest closed one. A bare slug
    /// (the shown name, `names::shown_name`) names the one live task with it, else the newest closed one when exactly
    /// one project has it. Else the name a session of the task shows (`sessions.rc_name`): the one live task that showed
    /// it, else the newest closed one; a dropped or failed task is not found by it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::AmbiguousSlug`] for a bare slug of tasks of several projects, or a shown name of several live
    /// tasks, or a read error.
    pub fn find_task(&self, name: &str) -> Result<Option<Task>, StoreError> {
        let projects = self.projects()?;
        if let Some(name) = TaskName::resolve(name, projects.iter().map(|project| &project.name))
            && let Some(task) = self
                .conn
                .query_row(
                    &format!(
                        "SELECT {TASK_COLUMNS} FROM tasks WHERE project = ?1 AND slug = ?2
                         ORDER BY state <> 'closed' DESC, id DESC LIMIT 1"
                    ),
                    params![name.project().as_str(), name.slug().as_str()],
                    RawTask::read,
                )
                .optional()?
        {
            return task.into_task().map(Some);
        }
        if let Ok(slug) = Slug::new(name)
            && let Some(task) = self.find_task_by_slug(slug.as_str())?
        {
            return Ok(Some(task));
        }
        self.find_task_by_shown_name(name)
    }

    fn find_task_by_shown_name(&self, shown: &str) -> Result<Option<Task>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks
             WHERE id IN (SELECT task_id FROM sessions WHERE rc_name = ?1) ORDER BY id DESC"
        ))?;
        let mut tasks = Vec::new();
        for raw in statement.query_map(params![shown], RawTask::read)? {
            tasks.push(raw?.into_task()?);
        }
        let (live, over): (Vec<Task>, Vec<Task>) = tasks.into_iter().partition(|task| {
            !matches!(
                task.state,
                TaskState::Closed | TaskState::Dropped | TaskState::Failed
            )
        });
        if live.len() > 1 {
            let mut names: Vec<String> = live.iter().map(|task| task.name.to_string()).collect();
            names.sort();
            names.dedup();
            return Err(StoreError::AmbiguousSlug {
                slug: shown.to_owned(),
                candidates: names.join(", "),
            });
        }
        Ok(live.into_iter().next().or_else(|| {
            over.into_iter()
                .find(|task| task.state == TaskState::Closed)
        }))
    }

    fn find_task_by_slug(&self, slug: &str) -> Result<Option<Task>, StoreError> {
        for live in [true, false] {
            let filter = if live {
                "state NOT IN ('closed', 'dropped', 'failed')"
            } else {
                "state = 'closed'"
            };
            let mut statement = self.conn.prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM tasks WHERE slug = ?1 AND {filter} ORDER BY id DESC"
            ))?;
            let mut tasks = Vec::new();
            for raw in statement.query_map(params![slug], RawTask::read)? {
                tasks.push(raw?.into_task()?);
            }
            let distinct = tasks
                .iter()
                .map(|task| task.project().as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if distinct.len() > 1 {
                let mut names: Vec<String> =
                    tasks.iter().map(|task| task.name.to_string()).collect();
                names.sort();
                names.dedup();
                return Err(StoreError::AmbiguousSlug {
                    slug: slug.to_owned(),
                    candidates: names.join(", "),
                });
            }
            if let Some(task) = tasks.into_iter().next() {
                return Ok(Some(task));
            }
        }
        Ok(None)
    }

    /// How many tasks of `project` are neither closed, dropped nor failed.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_task_count(&self, project: &str) -> Result<u32, StoreError> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE project = ?1 AND state NOT IN ('closed', 'dropped', 'failed')",
            params![project],
            |row| row.get(0),
        )?)
    }

    /// The projects of the live tasks whose slug is `slug`, one entry per task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_projects_with_slug(&self, slug: &str) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT project FROM tasks WHERE slug = ?1 AND state NOT IN ('closed', 'dropped', 'failed') ORDER BY id",
        )?;
        Ok(statement
            .query_map(params![slug], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Moves a queued task to `spawning` when the start guard passes, with the facts read from the store: the project cap,
    /// main-only kinds, the dependency and the Fable approval.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Refused`] when the guard refuses, or a read or write error.
    pub fn start_task(&mut self, id: TaskId, actor: Actor) -> Result<Step, StoreError> {
        let facts = self.start_facts(id)?;
        let trigger = Trigger::Start(facts);
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let queued = load_task(&tx, id)?;
        if queued.state == TaskState::Queued
            && let Some(hold) = crate::holds::hold_of_task(&tx, id)?
        {
            drop(tx);
            return Err(log_refusal(
                &self.conn,
                &queued,
                &trigger,
                actor,
                Refusal::Held(hold),
            )?);
        }
        match apply_in(&tx, id, &trigger, actor)? {
            Ok(step) => {
                if is_review_part(&queued)
                    && let Some(review) = crate::reviews::open_review_of_part_in(&tx, id)?
                {
                    crate::reviews::note_review_queued_in(&tx, review.id, actor)?;
                }
                tx.commit()?;
                Ok(step)
            }
            Err((task, refusal)) => {
                drop(tx);
                Err(log_refusal(&self.conn, &task, &trigger, actor, refusal)?)
            }
        }
    }

    /// Whether a start of the queued task would pass now; nothing is recorded.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn start_would_pass(&self, id: TaskId) -> Result<bool, StoreError> {
        let held = crate::holds::hold_of_task(&self.conn, id)?.is_some();
        Ok(!held && headwork_core::lifecycle::check_start(&self.start_facts(id)?).is_ok())
    }

    /// The refusal the start guard would give the task for lack of room, if any: no room in the project, the
    /// project or part cap, or a busy main-only kind. Dependencies and other gates are not looked at.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn room_refusal(&self, id: TaskId) -> Result<Option<Refusal>, StoreError> {
        Ok(
            headwork_core::lifecycle::check_start(&self.start_facts(id)?)
                .err()
                .filter(Refusal::is_room),
        )
    }

    fn start_facts(&self, id: TaskId) -> Result<StartFacts, StoreError> {
        let task = load_task(&self.conn, id)?;
        let live = live_tasks(&self.conn)?;
        let slots = live.iter().filter(|other| other.holds_session());
        let project = task.project().as_str();
        Ok(StartFacts {
            main_only_kind_busy: task.in_main
                && slots
                    .filter(|other| {
                        other.project == project && other.in_main && other.kind == task.kind
                    })
                    .count()
                    > 0,
            dependency: self.start_dependency(&task)?,
            fable: self.fable_gate(&task)?,
            machine: machine_mode(&self.conn)?,
            dispatch: crate::dispatch::gate_in(&self.conn, id)?,
        })
    }

    fn start_dependency(&self, task: &Task) -> Result<Dependency, StoreError> {
        let dependency = self.dependency(task.depends_on)?;
        if !matches!(dependency, Dependency::None | Dependency::Merged) {
            return Ok(dependency);
        }
        let held: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM backlog_items i JOIN backlog_deps d ON d.item_id = i.id
                            JOIN backlog_items t ON t.id = d.depends_on_id
                            WHERE i.task_id = ?1 AND d.needs = 'installed' AND d.installed_at IS NULL AND t.status = 'done')",
            params![task.id.0],
            |row| row.get(0),
        )?;
        Ok(if held {
            Dependency::MergedNotInstalled
        } else {
            dependency
        })
    }

    /// The commit of the headwork the newest `update-installed` event names: its `commit` when the event has one, else the
    /// commit inside its `to` version line (`<version> (<commit>, schema <n>)`). `None` before any update was installed, or
    /// when the build had no commit (`dev`).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn installed_commit(&self) -> Result<Option<String>, StoreError> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM events WHERE type = 'update-installed' ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(data) = data else {
            return Ok(None);
        };
        let value: serde_json::Value = serde_json::from_str(&data).unwrap_or_default();
        let named = value
            .get("commit")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let from_line = || {
            let line = value.get("to")?.as_str()?;
            let (_, rest) = line.split_once('(')?;
            let (commit, _) = rest.split_once(',')?;
            Some(commit.trim().to_owned())
        };
        Ok(named
            .or_else(from_line)
            .filter(|commit| !commit.is_empty() && commit.bytes().all(|b| b.is_ascii_hexdigit())))
    }

    fn dependency(&self, depends_on: Option<TaskId>) -> Result<Dependency, StoreError> {
        let Some(id) = depends_on else {
            return Ok(Dependency::None);
        };
        let merged: bool = self.conn.query_row(
            &format!(
                "SELECT state = 'merged' OR EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = 'transition'
                     AND json_extract(data, '$.to') = 'merged') OR ({DELIVERED})
                 FROM tasks WHERE id = ?1"
            ),
            params![id.0],
            |row| row.get(0),
        )?;
        if merged {
            return Ok(Dependency::Merged);
        }
        Ok(if self.is_gone(id)? {
            Dependency::Gone
        } else {
            Dependency::Waiting
        })
    }

    fn is_gone(&self, id: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT state IN ('dropped', 'failed')
                 OR (state IN ('closing', 'closed')
                     AND NOT EXISTS (SELECT 1 FROM prs WHERE task_id = ?1 AND state = 'open'))
             FROM tasks WHERE id = ?1",
            params![id.0],
            |row| row.get(0),
        )?)
    }

    /// The task `task` depends on when that task is gone: dropped, failed, or ended with no open pull request left
    /// and not merged. Such a dependency will never be merged, so the task waits for ever until it is dropped or
    /// re-pointed.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn gone_dependency(&self, task: &Task) -> Result<Option<Task>, StoreError> {
        let Some(id) = task.depends_on else {
            return Ok(None);
        };
        if self.dependency(Some(id))? == Dependency::Gone {
            Ok(Some(load_task(&self.conn, id)?))
        } else {
            Ok(None)
        }
    }

    /// The task `task` waits on while that task has not merged yet and is not gone.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn waiting_dependency(&self, task: &Task) -> Result<Option<Task>, StoreError> {
        let Some(id) = task.depends_on else {
            return Ok(None);
        };
        if self.dependency(Some(id))? == Dependency::Waiting {
            Ok(Some(load_task(&self.conn, id)?))
        } else {
            Ok(None)
        }
    }

    /// The ending dependencies (`closing` or `closed`) of queued tasks that the store does not count merged yet: their
    /// recorded pull requests may be stale, so the queue asks the git host again before it starts anything.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn unsettled_dependencies(&self) -> Result<Vec<TaskId>, StoreError> {
        let ids: Vec<i64> = self
            .conn
            .prepare(
                "SELECT DISTINCT d.id FROM tasks q JOIN tasks d ON d.id = q.depends_on
                 WHERE q.state = 'queued' AND d.state IN ('closing', 'closed') AND NOT EXISTS (
                     SELECT 1 FROM events WHERE task_id = d.id AND type = 'transition'
                         AND json_extract(data, '$.to') = 'merged')
                 ORDER BY d.id",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(ids.into_iter().map(TaskId).collect())
    }

    fn fable_gate(&self, task: &Task) -> Result<FableGate, StoreError> {
        let Some(ask) = task.fable_ask else {
            return Ok(FableGate::NotNeeded);
        };
        let answer: Option<String> = self
            .conn
            .query_row(
                "SELECT answer FROM asks WHERE id = ?1 AND state = 'answered'",
                params![ask.0],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(if answer.as_deref() == Some(FABLE_ALLOW) {
            FableGate::Allowed
        } else {
            FableGate::Waiting
        })
    }

    /// Applies a trigger to a task and logs the transition, or logs the refusal and returns it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Refused`] when the lifecycle refuses, or a read or write error.
    pub fn transition(
        &mut self,
        id: TaskId,
        trigger: &Trigger,
        actor: Actor,
    ) -> Result<Step, StoreError> {
        let tx = self.conn.transaction()?;
        match apply_in(&tx, id, trigger, actor)? {
            Ok(step) => {
                tx.commit()?;
                Ok(step)
            }
            Err((task, refusal)) => {
                drop(tx);
                Err(log_refusal(&self.conn, &task, trigger, actor, refusal)?)
            }
        }
    }

    /// Drops a task, and for a lead every part of it that may still be dropped, in one transaction: a lead's drop
    /// cascades to its live parts. Returns the parts dropped, oldest first; each still has to be closed.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Refused`] when the task itself may not be dropped, changing nothing, or a read or write
    /// error.
    pub fn drop_task(&mut self, id: TaskId, actor: Actor) -> Result<Vec<TaskId>, StoreError> {
        let tx = self.conn.transaction()?;
        let task = match apply_in(&tx, id, &Trigger::Drop, actor)? {
            Ok(_) => load_task(&tx, id)?,
            Err((task, refusal)) => {
                drop(tx);
                return Err(log_refusal(
                    &self.conn,
                    &task,
                    &Trigger::Drop,
                    actor,
                    refusal,
                )?);
            }
        };
        let mut dropped = Vec::new();
        if task.shape.is_lead() {
            for part in parts_of(&tx, id)? {
                if droppable(load_task(&tx, part)?.state) {
                    apply_in(&tx, part, &Trigger::Drop, actor)?.map_err(|(part, refusal)| {
                        StoreError::Refused {
                            task: part.name.to_string(),
                            refusal,
                        }
                    })?;
                    insert_event(
                        &tx,
                        actor,
                        Some(part),
                        None,
                        "drop-cascade",
                        &serde_json::json!({ "lead": task.name.to_string() }),
                    )?;
                    dropped.push(part);
                }
            }
        }
        tx.commit()?;
        Ok(dropped)
    }

    /// The parts of a lead, oldest first, closed ones included.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn parts(&self, lead: TaskId) -> Result<Vec<TaskId>, StoreError> {
        parts_of(&self.conn, lead)
    }

    /// How many parts of a lead are not closed yet: while any is, the lead may not finish (`lead-parts-live`).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_parts(&self, lead: TaskId) -> Result<u32, StoreError> {
        let live: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE parent_id = ?1 AND state <> 'closed'",
            params![lead.0],
            |row| row.get(0),
        )?;
        u32::try_from(live).map_err(|_| StoreError::OutOfRange(live))
    }

    /// Records a new session in `starting`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_session(&mut self, session: &NewSession, actor: Actor) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            &format!(
                "INSERT INTO sessions (id, task_id, role, rc_name, runtime, host, host_workspace, host_surface, state, started_at)
                 VALUES (?1, ?2, ?3, ?4, 'pane', ?5, ?6, ?7, 'starting', {NOW})"
            ),
            params![
                session.id,
                session.task_id.map(|id| id.0),
                session.role.as_str(),
                session.rc_name,
                session.host,
                session.host_workspace,
                session.host_surface,
            ],
        )?;
        let data = serde_json::json!({ "rc_name": session.rc_name, "role": session.role });
        insert_event(
            &tx,
            actor,
            session.task_id,
            Some(&session.id),
            "session-recorded",
            &data,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Sets a session's state; a move to `ended` or `gone` records the end unless one is recorded already.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_session_state(
        &mut self,
        id: &str,
        state: SessionState,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let task: Option<i64> = tx.query_row(
            "SELECT task_id FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        tx.execute(
            &format!(
                "UPDATE sessions SET state = ?1, last_event_at = {NOW},
                     ended_at = CASE WHEN ?1 IN ('ended', 'gone') THEN COALESCE(ended_at, {NOW}) ELSE ended_at END
                 WHERE id = ?2"
            ),
            params![state.as_str(), id],
        )?;
        insert_event(
            &tx,
            actor,
            task.map(TaskId),
            Some(id),
            "session-state",
            &serde_json::json!({ "state": state }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Records an ask put to the user.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn open_ask(&mut self, ask: &NewAsk, actor: Actor) -> Result<AskId, StoreError> {
        let tx = self.conn.transaction()?;
        let id = insert_ask(&tx, ask, AskState::Open)?;
        let data = serde_json::json!({ "ask": id.0, "kind": ask.kind, "question": ask.question });
        insert_event(
            &tx,
            actor,
            ask.task_id,
            ask.session_id.as_deref(),
            "ask-opened",
            &data,
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Records the answer to an ask.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error, or [`StoreError::AskNotWaiting`] when the ask was answered or closed already.
    pub fn answer_ask(&mut self, id: AskId, answer: &str, actor: Actor) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let (task, session): (Option<i64>, Option<String>) = tx.query_row(
            "SELECT task_id, session_id FROM asks WHERE id = ?1",
            params![id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let changed = tx.execute(
            &format!(
                "UPDATE asks SET state = 'answered', answer = ?1, answered_at = {NOW} WHERE id = ?2 AND state IN ('pending', 'open')"
            ),
            params![answer, id.0],
        )?;
        if changed == 0 {
            let (state, previous, at): (String, Option<String>, Option<String>) = tx.query_row(
                "SELECT state, answer, answered_at FROM asks WHERE id = ?1",
                params![id.0],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            return Err(StoreError::AskNotWaiting {
                ask: id.0,
                state,
                answer: previous,
                at,
            });
        }
        let data = serde_json::json!({ "ask": id.0, "answer": answer });
        insert_event(
            &tx,
            actor,
            task.map(TaskId),
            session.as_deref(),
            "ask-answered",
            &data,
        )?;
        match crate::outputs::record_decision(&tx, id.0, actor) {
            Ok(Some(decision)) if matches!(actor, Actor::Hook | Actor::User) => {
                crate::unread::mark_read_by_answer(
                    &tx,
                    decision.item_id,
                    &decision.created_at,
                    id.0,
                    actor,
                )?;
            }
            Ok(_) => {}
            Err(error) => {
                insert_event(
                    &tx,
                    actor,
                    task.map(TaskId),
                    session.as_deref(),
                    "decision-not-stored",
                    &serde_json::json!({ "ask": id.0, "error": error.to_string() }),
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The known projects, by name.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn projects(&self) -> Result<Vec<ProjectRow>, StoreError> {
        let rows: Vec<(String, String, bool)> = self
            .conn
            .prepare("SELECT name, main_path, enabled FROM projects ORDER BY name")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|(name, main_path, enabled)| {
                Ok(ProjectRow {
                    name: ProjectName::new(name)?,
                    main_path,
                    enabled,
                })
            })
            .collect()
    }

    /// Runs `read` inside one deferred transaction, so every query it makes sees the same committed state, and ends it
    /// without writing anything.
    ///
    /// # Errors
    ///
    /// Returns what `read` returns, or the SQLite error that starts or ends the transaction.
    pub fn read_consistent<T, E: From<StoreError>>(
        &self,
        read: impl FnOnce(&Self) -> Result<T, E>,
    ) -> Result<T, E> {
        self.conn
            .execute_batch("BEGIN DEFERRED")
            .map_err(StoreError::from)?;
        let result = read(self);
        let ended = self
            .conn
            .execute_batch("ROLLBACK")
            .map_err(StoreError::from);
        let value = result?;
        ended?;
        Ok(value)
    }

    /// Seconds since each task last changed, by task id, as SQLite's clock sees them.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_ages(&self) -> Result<std::collections::BTreeMap<i64, u64>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT id, MAX(0, CAST(strftime('%s', {NOW}) AS INTEGER) - CAST(strftime('%s', updated_at) AS INTEGER)) FROM tasks"
        ))?;
        let rows =
            statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?;
        let mut ages = std::collections::BTreeMap::new();
        for row in rows {
            let (id, seconds) = row?;
            ages.insert(id, u64::try_from(seconds).unwrap_or(0));
        }
        Ok(ages)
    }

    /// The board: the machine mode, projects, and every task that is not closed (all tasks with `all`), each with
    /// its latest session, waiting asks and latest pull request.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn board(&self, all: bool) -> Result<Board, StoreError> {
        let filter = if all { "" } else { "WHERE state <> 'closed'" };
        let tasks: Vec<RawTask> = self
            .conn
            .prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM tasks {filter} ORDER BY project, id"
            ))?
            .query_map([], RawTask::read)?
            .collect::<Result<_, _>>()?;
        let asks = self.waiting_asks()?;
        let tokens = self.usage_task_tokens()?;
        let comment_counts = self.pr_comment_counts()?;
        let ages = self.queued_ages()?;
        let mut board_tasks = Vec::with_capacity(tasks.len());
        for raw in tasks {
            let task = raw.into_task()?;
            let task_asks = asks
                .iter()
                .filter(|ask| ask.task_id == Some(task.id))
                .cloned()
                .collect();
            let models = if task.shape.is_lead() {
                tokens.tree(task.id)
            } else {
                tokens.own(task.id)
            };
            board_tasks.push(BoardTask {
                tokens: crate::usage::all_models(&models).total(),
                models,
                session: self.session_of(task.id)?,
                pr: self.latest_pr(task.id)?,
                pr_comments: comment_counts.get(&task.id).copied().unwrap_or_default(),
                review: self.review_summary(task.id)?,
                asks: task_asks,
                age_s: ages.get(&task.id.0).copied().unwrap_or(0),
                loop_row: crate::loop_cycles::row_of(&self.conn, &task)?,
                dead_dependency: if task.state == TaskState::Queued {
                    self.gone_dependency(&task)?
                        .map(|gone| format!("{} ({})", gone.name, gone.state.as_str()))
                } else {
                    None
                },
                task,
            });
        }
        let live = live_tasks(&self.conn)?;
        Ok(Board {
            machine: machine_mode(&self.conn)?,
            dispatch: crate::dispatch::dispatch_in(&self.conn)?,
            live_workers: count(live.iter().filter(|task| task.works()).count())?,
            waiting_workers: count(live.iter().filter(|task| task.waits()).count())?,
            projects: self.projects()?,
            tasks: board_tasks,
            other_asks: asks
                .into_iter()
                .filter(|ask| ask.task_id.is_none())
                .collect(),
            findings: self.open_findings()?,
            console: self.live_console_sessions()?,
            desk: self.live_sessions_of(Role::Desk)?,
        })
    }

    /// Seconds since each task was queued, by task id.
    fn queued_ages(&self) -> Result<std::collections::BTreeMap<i64, u64>, StoreError> {
        let ages = self
            .conn
            .prepare(&format!(
                "SELECT id, MAX(0, CAST(strftime('%s', {NOW}) AS INTEGER) - CAST(strftime('%s', queued_at) AS INTEGER)) FROM tasks"
            ))?
            .query_map([], |row| {
                let age: i64 = row.get(1)?;
                Ok((row.get(0)?, u64::try_from(age).unwrap_or(0)))
            })?
            .collect::<Result<_, _>>()?;
        Ok(ages)
    }

    /// The names of the standing sessions that hold the `[standing] max` cap: tasks with `keep` that are neither closed nor
    /// dropped, in every project, oldest first.
    fn standing_holders(conn: &Connection) -> Result<Vec<String>, StoreError> {
        let holders = conn
            .prepare(
                "SELECT project || '-' || slug FROM tasks WHERE keep = 1 AND state NOT IN ('closed', 'dropped') ORDER BY id",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(holders)
    }

    fn waiting_asks(&self) -> Result<Vec<AskRow>, StoreError> {
        type RawAsk = (
            i64,
            Option<i64>,
            String,
            String,
            String,
            String,
            Option<String>,
            String,
        );
        let rows: Vec<RawAsk> = self
            .conn
            .prepare(
                "SELECT id, task_id, kind, question, options, state, answer, created_at FROM asks
                 WHERE state IN ('pending', 'open') ORDER BY id",
            )?
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(
                |(id, task_id, kind, question, options, state, answer, created_at)| {
                    Ok(AskRow {
                        id: AskId(id),
                        task_id: task_id.map(TaskId),
                        kind: kind.parse()?,
                        question,
                        options: serde_json::from_str(&options)?,
                        state: state.parse()?,
                        answer,
                        created_at,
                    })
                },
            )
            .collect()
    }

    fn latest_pr(&self, task: TaskId) -> Result<Option<PrRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT url, state, checks_state, mergeable, review_state FROM prs WHERE task_id = ?1
                 ORDER BY id DESC LIMIT 1",
                params![task.0],
                |row| {
                    Ok(PrRow {
                        url: row.get(0)?,
                        state: row.get(1)?,
                        checks: word(row.get(2)?),
                        mergeable: word(row.get(3)?),
                        review: word(row.get(4)?),
                    })
                },
            )
            .optional()?)
    }

    /// The newest event's id; 0 for an empty log.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_event_id(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |row| {
                row.get(0)
            })?)
    }

    /// The newest events, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn events(&self, filter: EventFilter) -> Result<Vec<EventRecord>, StoreError> {
        self.events_without(filter, &[])
    }

    /// The newest events whose type is not in `skip`, oldest first; the limit counts only the events returned.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn events_without(
        &self,
        filter: EventFilter,
        skip: &[&str],
    ) -> Result<Vec<EventRecord>, StoreError> {
        type RawEvent = (
            i64,
            String,
            String,
            Option<i64>,
            Option<String>,
            Option<String>,
            String,
            String,
        );
        let rows: Vec<RawEvent> = self
            .conn
            .prepare(
                "SELECT * FROM (
                     SELECT e.id, e.at, e.actor, e.task_id, t.project || '-' || t.slug, e.session_id, e.type, e.data
                     FROM events e LEFT JOIN tasks t ON t.id = e.task_id
                     WHERE (?1 IS NULL OR e.task_id = ?1)
                       AND e.type NOT IN (SELECT value FROM json_each(?3))
                     ORDER BY e.id DESC LIMIT ?2
                 ) ORDER BY id",
            )?
            .query_map(params![filter.task.map(|id| id.0), filter.limit, serde_json::to_string(skip)?], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|(id, at, actor, task_id, task, session_id, kind, data)| {
                Ok(EventRecord {
                    id,
                    at,
                    actor: actor.parse()?,
                    task_id: task_id.map(TaskId),
                    task,
                    session_id,
                    kind,
                    data: serde_json::from_str(&data)?,
                })
            })
            .collect()
    }
}

fn insert_ask(tx: &Transaction<'_>, ask: &NewAsk, state: AskState) -> Result<AskId, StoreError> {
    tx.execute(
        &format!(
            "INSERT INTO asks (task_id, session_id, kind, question, options, state, created_at, header)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, {NOW}, ?7)"
        ),
        params![
            ask.task_id.map(|id| id.0),
            ask.session_id,
            ask.kind.as_str(),
            ask.question,
            serde_json::to_string(&ask.options)?,
            state.as_str(),
            ask.header,
        ],
    )?;
    Ok(AskId(tx.last_insert_rowid()))
}

fn word<T: std::str::FromStr>(text: Option<String>) -> Option<T> {
    text.and_then(|text| text.parse().ok())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod session_states_tests {
    use super::*;

    #[test]
    fn the_sql_session_states_are_the_states_that_have_a_session() {
        let conn = Connection::open_in_memory().unwrap();
        for state in [
            "queued",
            "spawning",
            "working",
            "needs_user",
            "in_review",
            "merged",
            "closing",
            "parking",
            "closed",
            "dropped",
            "failed",
            "interrupted",
            "parked",
        ] {
            let sql: bool = conn
                .query_row(
                    &format!("SELECT ?1 IN ({SESSION_STATES_SQL})"),
                    params![state],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                sql,
                state.parse::<TaskState>().unwrap().has_session(),
                "{state}"
            );
        }
    }
}
