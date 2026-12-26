//! The write operations behind the console's tools and the CLI.
//!
//! [`WriteAction`] and [`Action`] each run as one of the backlog's or the task and machine ops, and each run logs an
//! [`EVENT_ACTION_WRITE`] event.
//!
//! The console's tools build a [`WriteAction`] and call [`run`] as the console. The answer carries an HTTP-style status,
//! which the console keeps as its result code. The dashboard that once built these is removed
//! (`docs/decisions/2026-12-12-dashboard-removed.md`).

use anyhow::Result;
use headwork_adapters::gate::GateError;
use headwork_adapters::git::{GitHost, GitHostError};
use headwork_adapters::host::HostError;
use headwork_adapters::notes::NotesError;
use headwork_adapters::proc::ProcError;
use headwork_adapters::release::ReleaseError;
use headwork_adapters::timed::TimedError;
use headwork_adapters::trust::TrustError;
use headwork_adapters::worktree::WorktreeError;
use headwork_core::ConfigError;
use headwork_core::backlog::BlockReason;
use headwork_store::{AskId, BacklogEdit, ItemPlan, ItemShape, Store, StoreError, TaskId};
use serde::Serialize;

use super::Env;
use super::backlog::{self, AddRequest, AnalyzeResult, Change};
use super::clean::{self, CleanOptions};
use super::reap::{self, ReapOptions};
use super::refusal::Refusal;
use super::resume_backlog::{self, Retried};
use super::spawn::{Outcome, Pumped, pump};
use super::unread;

/// The event each write logs.
///
/// Its payload is `{action, items, status, error?, warning?, refused?}`, where `refused` lists the ids a write over
/// several items did not change; the actor is the user, the console or the desk. The stored value is kept from the removed
/// dashboard's days: it is stored history that queries and the guard read.
pub const EVENT_ACTION_WRITE: &str = "dash-write";

/// A write a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WritePath {
    /// Add an idea.
    Add,
    /// Analyze items.
    Analyze,
    /// Cancel items.
    Cancel,
    /// Put an item before another, or last.
    Order,
    /// Mark the results of every unread item read.
    ReadAll,
    /// Change an item's fields.
    Edit {
        /// The item.
        id: i64,
    },
    /// Make an item depend on others.
    Depend {
        /// The item.
        id: i64,
    },
    /// Remove one dependency.
    Undepend {
        /// The item.
        id: i64,
    },
    /// Block an item for a decision or an event.
    Block {
        /// The item.
        id: i64,
    },
    /// Drop a task and close it.
    CancelTask {
        /// The task.
        id: i64,
    },
    /// Analyze an item again with the user's note and answers.
    Reanalyze {
        /// The item.
        id: i64,
    },
    /// An item verb without a body.
    Item {
        /// The item.
        id: i64,
        /// What to do with it.
        verb: ItemVerb,
    },
    /// A task or machine action.
    Action(ActionPath),
}

/// What a body-less write does with one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemVerb {
    /// The user's start: the unblock of an analysis under review, else `backlog start` (an idea never analyzed is
    /// refused by the guard).
    Start,
    /// The user's go on an item never analyzed: its task spawns at once from the flags stored on it.
    StartNow,
    /// Park an analysis under review back in the backlog.
    Later,
    /// Respawn the task of an item whose task was lost or ended partial, or that is in progress with no live task.
    Retry,
    /// Take a blocked item back to where it was.
    Unblock,
    /// Take a done or cancelled item back to the backlog.
    Reopen,
    /// Mark the results of a finished item read (an epic's children with it).
    Read,
    /// Mark the results of a finished item unread.
    Unread,
}

impl ItemVerb {
    /// The word of the verb (`start`, `start-now`), as the event logs it.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::StartNow => "start-now",
            Self::Later => "later",
            Self::Retry => "retry",
            Self::Unblock => "unblock",
            Self::Reopen => "reopen",
            Self::Read => "read",
            Self::Unread => "unread",
        }
    }

    /// Every verb, in the order of its route word; the match of `word` names each, so a new verb needs a word and a place
    /// here.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Start,
        Self::StartNow,
        Self::Later,
        Self::Retry,
        Self::Unblock,
        Self::Reopen,
        Self::Read,
        Self::Unread,
    ];

    /// The verb's place in [`Self::ALL`]. The match names every variant, so a new verb does not compile until it has
    /// one. The test of `ALL` checks that each entry stands at its ordinal, which catches a clash or a gap; it cannot see a
    /// variant left out of `ALL` with the ordinal `COUNT`, so a new verb also goes into `ALL` and raises `COUNT`.
    /// Pure.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Start => 0,
            Self::StartNow => 1,
            Self::Later => 2,
            Self::Retry => 3,
            Self::Unblock => 4,
            Self::Reopen => 5,
            Self::Read => 6,
            Self::Unread => 7,
        }
    }

    /// How many verbs there are: one more than the largest [`Self::ordinal`].
    pub const COUNT: usize = 8;

    /// The verb a route word names.
    #[must_use]
    pub fn of(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|verb| verb.word() == word)
    }
}

impl WritePath {
    /// The kind's place in [`Self::KINDS`]. The match names every variant, so a new kind does not compile until it has
    /// one. The test of `KINDS` checks that each entry stands at its ordinal, which catches a clash or a gap; it cannot see a
    /// variant left out of `KINDS` with the ordinal `COUNT`, so a new kind also goes into `KINDS` and raises `COUNT`.
    /// Pure.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Add => 0,
            Self::Analyze => 1,
            Self::Cancel => 2,
            Self::Order => 3,
            Self::Edit { .. } => 4,
            Self::Depend { .. } => 5,
            Self::Undepend { .. } => 6,
            Self::Block { .. } => 7,
            Self::CancelTask { .. } => 8,
            Self::Reanalyze { .. } => 9,
            Self::Item { .. } => 10,
            Self::Action(_) => 11,
            Self::ReadAll => 12,
        }
    }

    /// Every write there is: one per kind, one per [`ItemVerb`] and one per [`ActionPath`], in the order of [`Self::KINDS`].
    #[must_use]
    pub fn every() -> Vec<Self> {
        let mut paths = Vec::new();
        for kind in Self::KINDS {
            match kind {
                Self::Item { id, .. } => paths.extend(
                    ItemVerb::ALL
                        .into_iter()
                        .map(|verb| Self::Item { id, verb }),
                ),
                Self::Action(_) => paths.extend(ActionPath::ALL.into_iter().map(Self::Action)),
                Self::Add
                | Self::Analyze
                | Self::Cancel
                | Self::Order
                | Self::ReadAll
                | Self::Edit { .. }
                | Self::Depend { .. }
                | Self::Undepend { .. }
                | Self::Block { .. }
                | Self::CancelTask { .. }
                | Self::Reanalyze { .. } => paths.push(kind),
            }
        }
        paths
    }

    /// How many kinds of write there are: one more than the largest [`Self::ordinal`].
    pub const COUNT: usize = 13;

    /// One write of every kind, at the place of its [`Self::ordinal`].
    pub const KINDS: [Self; Self::COUNT] = [
        Self::Add,
        Self::Analyze,
        Self::Cancel,
        Self::Order,
        Self::Edit { id: 1 },
        Self::Depend { id: 1 },
        Self::Undepend { id: 1 },
        Self::Block { id: 1 },
        Self::CancelTask { id: 1 },
        Self::Reanalyze { id: 1 },
        Self::Item {
            id: 1,
            verb: ItemVerb::Start,
        },
        Self::Action(ActionPath::Clean),
        Self::ReadAll,
    ];
}

/// A write, its body read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteAction {
    /// Add an idea.
    Add {
        /// The project.
        project: String,
        /// The text.
        text: String,
        /// The short title; derived from the text when absent.
        title: Option<String>,
        /// Note lines.
        notes: Vec<String>,
        /// A subheading.
        section: Option<String>,
        /// The flags the user chose, stored as the item's plan; a flag left out is the flag table's.
        plan: ItemPlan,
    },
    /// Analyze items.
    Analyze {
        /// The items.
        ids: Vec<i64>,
        /// The user's note.
        note: Option<String>,
        /// Park each item when its analysis finishes ([`headwork_store::Store::request_park`]).
        park: bool,
    },
    /// Cancel items.
    Cancel {
        /// The items.
        ids: Vec<i64>,
        /// The user's reason.
        reason: Option<String>,
    },
    /// Drop a task, whatever it works on, and close it.
    CancelTask {
        /// The task.
        id: i64,
    },
    /// Analyze one item again; `note` holds the user's note and answers as one line.
    Reanalyze {
        /// The item.
        id: i64,
        /// The note and answers.
        note: Option<String>,
    },
    /// Change an item's fields.
    Edit {
        /// The item.
        id: i64,
        /// The change.
        edit: Box<BacklogEdit>,
    },
    /// Make an item depend on others.
    Depend {
        /// The item.
        id: i64,
        /// The dependencies.
        on: Vec<i64>,
    },
    /// Remove one dependency of an item.
    Undepend {
        /// The item.
        id: i64,
        /// The dependency.
        on: i64,
    },
    /// Block an item for a decision or an event.
    Block {
        /// The item.
        id: i64,
        /// Decision or event.
        reason: BlockReason,
        /// Why.
        note: String,
    },
    /// Put an item before another, or last.
    Order {
        /// The item.
        id: i64,
        /// The item it goes before; last when absent.
        before: Option<i64>,
    },
    /// Mark the results of every unread item read.
    ReadAll,
    /// One item, no body.
    Item {
        /// The item.
        id: i64,
        /// What to do with it.
        verb: ItemVerb,
    },
    /// A task or machine action.
    Action(Action),
}

impl WriteAction {
    /// Whether the write starts work a dispatch pause refuses: an analyzer, or the task of a started, retried or unblocked
    /// item. Pure.
    #[must_use]
    pub const fn starts_work(&self) -> bool {
        matches!(
            self,
            Self::Analyze { .. }
                | Self::Reanalyze { .. }
                | Self::Item {
                    verb: ItemVerb::Start
                        | ItemVerb::StartNow
                        | ItemVerb::Unblock
                        | ItemVerb::Retry,
                    ..
                }
        )
    }

    /// Whether the write may spawn a task (an analyzer, or the task of a started or unblocked item) or close one (a
    /// cancelled task), so it acts outside the store and is refused over a sandbox home. Pure.
    #[must_use]
    pub const fn spawns(&self) -> bool {
        match self {
            Self::Analyze { .. }
            | Self::Reanalyze { .. }
            | Self::CancelTask { .. }
            | Self::Item {
                verb: ItemVerb::Start | ItemVerb::StartNow | ItemVerb::Unblock | ItemVerb::Retry,
                ..
            }
            | Self::Action(_) => true,
            Self::Add { .. }
            | Self::Cancel { .. }
            | Self::Edit { .. }
            | Self::Depend { .. }
            | Self::Undepend { .. }
            | Self::Block { .. }
            | Self::Order { .. }
            | Self::ReadAll
            | Self::Item {
                verb: ItemVerb::Later | ItemVerb::Reopen | ItemVerb::Read | ItemVerb::Unread,
                ..
            } => false,
        }
    }
}

impl WriteAction {
    /// The action's name in the [`EVENT_ACTION_WRITE`] event.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Add { .. } => "add",
            Self::Analyze { .. } => "analyze",
            Self::Cancel { .. } => "cancel",
            Self::Edit { .. } => "edit",
            Self::Depend { .. } => "depend",
            Self::Undepend { .. } => "undepend",
            Self::Block { .. } => "block",
            Self::Order { .. } => "order",
            Self::ReadAll => "read-all",
            Self::CancelTask { .. } => "cancel-task",
            Self::Reanalyze { .. } => "reanalyze",
            Self::Item { verb, .. } => verb.word(),
            Self::Action(action) => action.name(),
        }
    }

    /// The task the write names, for its event.
    #[must_use]
    pub const fn task(&self) -> Option<i64> {
        match self {
            Self::CancelTask { id } => Some(*id),
            Self::Action(action) => action.task(),
            Self::Add { .. }
            | Self::Analyze { .. }
            | Self::Cancel { .. }
            | Self::Order { .. }
            | Self::ReadAll
            | Self::Edit { .. }
            | Self::Depend { .. }
            | Self::Undepend { .. }
            | Self::Block { .. }
            | Self::Reanalyze { .. }
            | Self::Item { .. } => None,
        }
    }

    fn items(&self) -> Vec<i64> {
        match self {
            Self::Add { .. } | Self::ReadAll | Self::CancelTask { .. } | Self::Action(_) => {
                Vec::new()
            }
            Self::Analyze { ids, .. } | Self::Cancel { ids, .. } => ids.clone(),
            Self::Reanalyze { id, .. }
            | Self::Item { id, .. }
            | Self::Edit { id, .. }
            | Self::Depend { id, .. }
            | Self::Undepend { id, .. }
            | Self::Block { id, .. } => vec![*id],
            Self::Order { id, before } => std::iter::once(*id).chain(*before).collect(),
        }
    }
}

/// A task or machine action a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionPath {
    /// Answer an ask.
    Answer {
        /// The ask.
        ask: i64,
    },
    /// Close a task.
    Close {
        /// The task.
        task: i64,
    },
    /// Drop a task.
    Drop {
        /// The task.
        task: i64,
    },
    /// Clean.
    Clean,
    /// Reap.
    Reap,
}

impl ActionPath {
    /// The action's place in [`Self::ALL`]. The match names every variant, so a new action does not compile until it has
    /// one. The test of `ALL` checks that each entry stands at its ordinal, which catches a clash or a gap; it cannot see a
    /// variant left out of `ALL` with the ordinal `COUNT`, so a new action also goes into `ALL` and raises `COUNT`.
    /// Pure.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Answer { .. } => 0,
            Self::Close { .. } => 1,
            Self::Drop { .. } => 2,
            Self::Clean => 3,
            Self::Reap => 4,
        }
    }

    /// How many actions there are: one more than the largest [`Self::ordinal`].
    pub const COUNT: usize = 5;

    /// One action of every kind, at the place of its [`Self::ordinal`].
    pub const ALL: [Self; Self::COUNT] = [
        Self::Answer { ask: 1 },
        Self::Close { task: 1 },
        Self::Drop { task: 1 },
        Self::Clean,
        Self::Reap,
    ];
}

/// A task or machine action, its body read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Answer an ask the tick raised with one of its options.
    Answer {
        /// The ask.
        ask: i64,
        /// The option: its number from 1 or its whole text.
        choice: String,
    },
    /// Close a task; `force` finishes one stuck in closing.
    Close {
        /// The task.
        task: i64,
        /// Force-close.
        force: bool,
    },
    /// Drop a task and its parts, and close it.
    Drop {
        /// The task.
        task: i64,
        /// The user's reason, recorded as the drop's words.
        reason: Option<String>,
    },
    /// `headwork clean`.
    Clean {
        /// Report the plan and change nothing.
        dry_run: bool,
        /// Also run `git gc` in each quiet main checkout.
        gc: bool,
    },
    /// `headwork reap`.
    Reap {
        /// Report what would be ended and end nothing.
        dry_run: bool,
    },
}

impl Action {
    /// The action's name in the [`EVENT_ACTION_WRITE`] event: a dry run and a force-close have names of
    /// their own, so the log tells them from the real thing.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Answer { .. } => "answer",
            Self::Close { force: false, .. } => "close",
            Self::Close { force: true, .. } => "force-close",
            Self::Drop { .. } => "drop",
            Self::Clean { dry_run: true, .. } => "clean-dry-run",
            Self::Clean { dry_run: false, .. } => "clean",
            Self::Reap { dry_run: true } => "reap-dry-run",
            Self::Reap { dry_run: false } => "reap",
        }
    }

    /// The task the action names, for the event's `task`.
    #[must_use]
    pub const fn task(&self) -> Option<i64> {
        match self {
            Self::Close { task, .. } | Self::Drop { task, .. } => Some(*task),
            Self::Answer { .. } | Self::Clean { .. } | Self::Reap { .. } => None,
        }
    }
}

/// One item's outcome in a write over several items.
#[derive(Debug, Clone, Serialize)]
pub struct ItemOutcome {
    /// The item.
    pub item: i64,
    /// The change, when it was made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
    /// Why not, when it was refused or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// The status of that refusal or failure ([`failure_status`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

/// What a write answers: its HTTP status and its JSON body.
///
/// The status is 200 done; 409 refused by the guard or an op; 500 when the store, the disk, the config, the terminal host
/// or another adapter failed under it, a spawn failed, the start of the write's own task could not be judged or recorded,
/// or a task was spawned and not linked; 503 while another write holds the lock. A failure of another task the queue pump touched
/// is a `warning`, not a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The body.
    pub body: serde_json::Value,
}

/// Runs `action` through the backlog ops, or the task and machine ops of [`act_action`].
///
/// Logs [`EVENT_ACTION_WRITE`] as `env.actor`: the console for the console's tools.
///
/// A write over several items answers 200 when at least one was done; each item's own refusal is in its outcome and the
/// event lists the refused ids.
#[must_use]
pub fn run(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    action: &WriteAction,
) -> WriteAnswer {
    let (status, mut body) = match act(store, env, git, action) {
        Ok(answer) => (answer.status, answer.body),
        Err(error) => (
            failure_status(&error),
            serde_json::json!({ "error": format!("{error:#}") }),
        ),
    };
    if status >= 400 && body.get("error").is_none() {
        let why = refusals_of(&body);
        if !why.is_empty() {
            body["error"] = serde_json::Value::String(why);
        }
    }
    if status < 400 && action.spawns() {
        super::tick_wake::nudge(env.home.root());
    }
    let mut event = serde_json::json!({
        "action": action.name(),
        "items": action.items(),
        "status": status,
    });
    if let Some(task) = action.task() {
        event["task"] = serde_json::json!(task);
    }
    for key in ["error", "warning"] {
        if let Some(text) = body.get(key) {
            event[key] = text.clone();
        }
    }
    let refused: Vec<serde_json::Value> = body
        .get("results")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|result| result.get("refused").is_some())
        .filter_map(|result| result.get("item").cloned())
        .collect();
    if !refused.is_empty() {
        event["refused"] = serde_json::Value::Array(refused);
    }
    let task = action
        .task()
        .map(TaskId)
        .filter(|task| store.task(*task).is_ok());
    if let Err(error) = store.append_event(env.actor, task, None, EVENT_ACTION_WRITE, &event) {
        body["audit_failed"] = serde_json::Value::String(error.to_string());
    }
    WriteAnswer { status, body }
}

/// The refusals of a write over several items, one text: `#3: why; #4: why`. Empty when no item was refused.
fn refusals_of(body: &serde_json::Value) -> String {
    body.get("results")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|result| {
            let item = result.get("item")?.as_i64()?;
            let why = result.get("refused")?.as_str()?;
            Some(format!("#{item}: {why}"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The status of a failed op: the first cause in `error`'s chain that is classified decides.
///
/// A [`Refusal`] is the op declining the caller's request, answered by its kind. A [`StoreError`] is a refusal (409) or
/// broken data or infrastructure (500), each variant named, so a new store variant needs a decision: that part fails
/// safe. An I/O, JSON, TOML or config error, or an error of an adapter (terminal host, process, git host, notes, trust,
/// worktree, gate, release, timed run), is 500. An error with no classified cause is 500: a refusal the ops raise must be
/// a [`Refusal`], so an error of no known type is a fault, never a guess from its text.
#[must_use]
pub fn failure_status(error: &anyhow::Error) -> u16 {
    error.chain().find_map(cause_status).unwrap_or(500)
}

fn cause_status(cause: &(dyn std::error::Error + 'static)) -> Option<u16> {
    if let Some(refusal) = cause.downcast_ref::<Refusal>() {
        return Some(refusal.kind().status());
    }
    if let Some(store) = cause.downcast_ref::<StoreError>() {
        return Some(store_status(store));
    }
    let broken = cause.is::<std::io::Error>()
        || cause.is::<serde_json::Error>()
        || cause.is::<ConfigError>()
        || cause.is::<HostError>()
        || cause.is::<ProcError>()
        || cause.is::<GitHostError>()
        || cause.is::<NotesError>()
        || cause.is::<TrustError>()
        || cause.is::<WorktreeError>()
        || cause.is::<GateError>()
        || cause.is::<ReleaseError>()
        || cause.is::<TimedError>()
        || cause.is::<toml::de::Error>();
    broken.then_some(500)
}

/// 409 for a refusal of the caller's request, 500 for broken data or infrastructure.
const fn store_status(error: &StoreError) -> u16 {
    match error {
        StoreError::Refused { .. }
        | StoreError::NotAdmitted(_)
        | StoreError::UnknownTask(_)
        | StoreError::UnknownBacklogItem(_)
        | StoreError::BacklogRefused { .. }
        | StoreError::BacklogAddRefused(_)
        | StoreError::ParkRefused(_)
        | StoreError::NotQueued(_)
        | StoreError::NameTaken(_)
        | StoreError::AmbiguousSlug { .. }
        | StoreError::UnknownRule(_)
        | StoreError::NotALead { .. }
        | StoreError::UnknownOutput(_)
        | StoreError::OutputRefused(_)
        | StoreError::AskNotWaiting { .. }
        | StoreError::NotALoop(_)
        | StoreError::LoopStart(_)
        | StoreError::LoopEnd(_)
        | StoreError::InvalidBacklogItem(_) => 409,
        StoreError::Sqlite(_)
        | StoreError::SchemaTooNew { .. }
        | StoreError::SchemaBehind { .. }
        | StoreError::MigrationRefused { .. }
        | StoreError::SchemaNamesDisagree { .. }
        | StoreError::MigrationFailed { .. }
        | StoreError::DanglingRows { .. }
        | StoreError::UnknownWord(_)
        | StoreError::BadRow { .. }
        | StoreError::BadName(_)
        | StoreError::OutOfRange(_)
        | StoreError::BadShape(_)
        | StoreError::BadNode(_)
        | StoreError::BadBacklogRow { .. }
        | StoreError::BadBacklogDate(_)
        | StoreError::BadLoopSpec(_)
        | StoreError::Json(_) => 500,
    }
}

#[expect(clippy::too_many_lines, reason = "one arm per route")]
fn act(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    action: &WriteAction,
) -> Result<WriteAnswer> {
    if action.spawns() {
        super::sandbox::refuse_outside(env.home, &format!("the {}", action.name()))?;
    }
    if action.starts_work() {
        super::dispatch::refuse_while_paused(store)?;
    }
    match action {
        WriteAction::Add {
            project,
            text,
            title,
            notes,
            section,
            plan,
        } => {
            let request = AddRequest {
                project: project.clone(),
                text: text.clone(),
                title: title.clone(),
                section: section.clone(),
                owner: None,
                not_before: None,
                due: None,
                notes: notes.clone(),
                shape: ItemShape {
                    plan: plan.clone(),
                    ..ItemShape::default()
                },
            };
            done(&backlog::add(store, env, &request)?)
        }
        WriteAction::Analyze { ids, note, park } => analyzed(&backlog::analyze(
            store,
            env,
            ids,
            (note.as_deref(), *park),
        )?),
        WriteAction::Reanalyze { id, note } => analyzed(&backlog::analyze(
            store,
            env,
            &[*id],
            (note.as_deref(), false),
        )?),
        WriteAction::Cancel { ids, reason } => {
            let outcomes: Vec<ItemOutcome> = ids
                .iter()
                .map(
                    |&id| match backlog::cancel(store, env, id, reason.as_deref()) {
                        Ok(change) => ItemOutcome {
                            item: id,
                            change: Some(change),
                            refused: None,
                            status: None,
                        },
                        Err(error) => ItemOutcome {
                            item: id,
                            change: None,
                            refused: Some(format!("{error:#}")),
                            status: Some(failure_status(&error)),
                        },
                    },
                )
                .collect();
            cancelled(&outcomes)
        }
        WriteAction::Edit { id, edit } => changed(&backlog::edit(store, env, *id, edit)?),
        WriteAction::Depend { id, on } => changed(&backlog::depend(store, env, *id, on)?),
        WriteAction::Undepend { id, on } => changed(&backlog::undepend(store, env, *id, *on)?),
        WriteAction::Block { id, reason, note } => {
            changed(&backlog::block(store, env, None, *id, *reason, Some(note))?)
        }
        WriteAction::ReadAll => {
            let marked = unread::read(store, env.actor, unread::ReadTarget::All)?;
            done(&serde_json::json!({ "marked": marked }))
        }
        WriteAction::Order { id, before } => changed(&backlog::order(store, env, *id, *before)?),
        WriteAction::CancelTask { id } => {
            let report = super::close::drop_and_close(store, env, TaskId(*id), "cancelled")?;
            let body = serde_json::json!({
                "task": report.task,
                "state": report.close.state.to_string(),
                "pending": report.close.pending,
                "parts": report.parts,
                "dropped": report.dropped,
            });
            Ok(acted(Acted::of(&body)?.pumped(pump(store, env))))
        }
        WriteAction::Item { id, verb } => {
            let id = *id;
            let change = match verb {
                ItemVerb::Start => backlog::start_or_approve(store, env, id)?,
                ItemVerb::StartNow => backlog::start_now(store, env, id)?,
                ItemVerb::Later => backlog::later(store, env, id)?,
                ItemVerb::Unblock => backlog::unblock(store, env, id)?,
                ItemVerb::Reopen => backlog::reopen(store, env, id)?,
                ItemVerb::Retry => return retried(&resume_backlog::retry(store, env, id)?),
                ItemVerb::Read | ItemVerb::Unread => return mark_results(store, env, id, *verb),
            };
            changed(&change)
        }
        WriteAction::Action(action) => Ok(acted(act_action(store, env, git, action)?)),
    }
}

/// A task or machine action's answer: 200 with its warnings, 500 with the problems after it ran.
fn acted(acted: Acted) -> WriteAnswer {
    Aftermath {
        problems: acted.problems,
        warnings: acted.warnings,
    }
    .answer(acted.body, 200)
}

/// Marks the results of `id` read or unread as the user, with no change of status to export.
fn mark_results(store: &mut Store, env: &Env<'_>, id: i64, verb: ItemVerb) -> Result<WriteAnswer> {
    if verb == ItemVerb::Read {
        let marked = unread::read(store, env.actor, unread::ReadTarget::Item(id))?;
        return done(&serde_json::json!({ "item": id, "marked": marked }));
    }
    let item = unread::unread(store, env.actor, id)?;
    done(&serde_json::json!({ "item": id, "change": item.line() }))
}

/// A cancel answers 500 when an item failed with 500, else 200 when one was cancelled, else 409.
fn cancelled(outcomes: &[ItemOutcome]) -> Result<WriteAnswer> {
    let status = if outcomes.iter().any(|outcome| outcome.status == Some(500)) {
        500
    } else if outcomes.iter().any(|outcome| outcome.change.is_some()) {
        200
    } else {
        409
    };
    Ok(WriteAnswer {
        status,
        body: results(outcomes)?,
    })
}

/// What the queue pump could not do for one queued task and why; `None` when it started it or left it waiting.
fn queue_failure(outcome: &Outcome) -> Option<(&'static str, &str)> {
    match outcome {
        Outcome::Failed { error } | Outcome::Errored { error, .. } => Some(("start failed", error)),
        Outcome::Started { .. } | Outcome::Unconfirmed { .. } | Outcome::Waiting { .. } => None,
    }
}

/// What went wrong after a write moved its items: problems answer 500, warnings ride along a 200.
#[derive(Debug, Default)]
struct Aftermath {
    problems: Vec<String>,
    warnings: Vec<String>,
}

impl Aftermath {
    /// Sorts the tasks the queue pump could not start: one of `own`, the write's own tasks, is a problem; another queued
    /// task's is a warning.
    fn pumped(&mut self, queue: &[Pumped], own: &[&str]) {
        for pumped in queue {
            let Some((what, error)) = queue_failure(&pumped.outcome) else {
                continue;
            };
            if own.contains(&pumped.name.as_str()) {
                self.problems
                    .push(format!("{}: the {what}: {error}", pumped.name));
            } else {
                self.warnings
                    .push(format!("{}: queued task's {what}: {error}", pumped.name));
            }
        }
    }

    /// `body` answered with `status`, the warnings as its `warning`; 500 with the problems as its `error` when there are
    /// any.
    fn answer(self, mut body: serde_json::Value, status: u16) -> WriteAnswer {
        if !self.warnings.is_empty() {
            body["warning"] = serde_json::Value::String(self.warnings.join("; "));
        }
        if self.problems.is_empty() {
            return WriteAnswer { status, body };
        }
        body["error"] = serde_json::Value::String(self.problems.join("; "));
        WriteAnswer { status: 500, body }
    }
}

/// A change that moved its item but whose spawn failed, whose task runs unlinked or whose task's start errored answers
/// 500 with the change and why; a start that is not confirmed yet is no failure. A change with no task of its own
/// (an epic's start, whose pump starts its
/// children) only warns of errored starts.
fn changed(change: &Change) -> Result<WriteAnswer> {
    let mut after = Aftermath::default();
    after.problems.extend(change.spawn_failed.iter().cloned());
    after.warnings.extend(change.wip_over.iter().cloned());
    after.warnings.extend(change.number_missing.iter().cloned());
    let own: Vec<&str> = change
        .spawned
        .iter()
        .map(|started| started.task.as_str())
        .collect();
    if let Some(started) = &change.spawned {
        after.problems.extend(started.unlinked.iter().cloned());
        after.pumped(&started.queue, &own);
    }
    after.pumped(&change.queue, &own);
    Ok(after.answer(serde_json::to_value(change)?, 200))
}

/// A retry whose task runs unlinked or whose task's start errored answers 500; an uncounted respawn and another task's
/// errored start are warnings.
fn retried(retried: &Retried) -> Result<WriteAnswer> {
    let mut after = Aftermath::default();
    after.problems.extend(retried.unlinked.iter().cloned());
    after.warnings.extend(retried.uncounted.iter().cloned());
    after.pumped(&retried.queue, &[retried.respawned.task.as_str()]);
    Ok(after.answer(serde_json::to_value(retried)?, 200))
}

/// An analysis answers 409 when no analyzer started; 500 when one runs unlinked or the start of one this write spawned
/// errored; a lost note and another task's errored start are warnings.
fn analyzed(analyses: &[AnalyzeResult]) -> Result<WriteAnswer> {
    let own: Vec<&str> = analyses
        .iter()
        .filter_map(|result| result.spawned.as_ref())
        .map(|started| started.task.as_str())
        .collect();
    let mut after = Aftermath::default();
    for result in analyses {
        let Some(started) = &result.spawned else {
            continue;
        };
        after.problems.extend(started.unlinked.iter().cloned());
        after.pumped(&started.queue, &own);
        if let Some(why) = &started.note_failed {
            after
                .warnings
                .push(format!("#{}: the note was not added: {why}", result.item));
        }
    }
    let status = if own.is_empty() { 409 } else { 200 };
    Ok(after.answer(results(analyses)?, status))
}

fn results(value: &(impl Serialize + ?Sized)) -> Result<serde_json::Value> {
    let mut body = serde_json::Map::new();
    body.insert("results".to_owned(), serde_json::to_value(value)?);
    Ok(serde_json::Value::Object(body))
}

fn done(value: &impl Serialize) -> Result<WriteAnswer> {
    Ok(WriteAnswer {
        status: 200,
        body: serde_json::to_value(value)?,
    })
}

/// What an action answers: its status, its body as JSON, and the failures after it ran that turn a 200 into a 500 or
/// ride along it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acted {
    /// The body.
    pub body: serde_json::Value,
    /// What went wrong after the action ran, each answered as part of a 500 `error`.
    pub problems: Vec<String>,
    /// What went wrong elsewhere, a `warning` beside a 200.
    pub warnings: Vec<String>,
}

impl Acted {
    pub(super) fn of(value: &impl Serialize) -> Result<Self> {
        Ok(Self {
            body: serde_json::to_value(value)?,
            problems: Vec::new(),
            warnings: Vec::new(),
        })
    }

    /// A report that says something failed: a problem (500) for a real run, a warning beside a 200 for a dry run, which
    /// only lists what a real run would do and must stay readable to be confirmed.
    fn failure(&mut self, dry_run: bool, text: &str) {
        let list = if dry_run {
            &mut self.warnings
        } else {
            &mut self.problems
        };
        list.push(text.to_owned());
    }

    /// The queue pump after a task action: a task it could not start, or the pump failing, is a warning, since the
    /// action itself was done.
    pub(super) fn pumped(mut self, pumped: Result<Vec<Pumped>>) -> Self {
        match pumped {
            Ok(queue) => {
                for started in queue {
                    if let Some((what, error)) = queue_failure(&started.outcome) {
                        self.warnings
                            .push(format!("{}: queued task's {what}: {error}", started.name));
                    }
                }
            }
            Err(error) => self
                .warnings
                .push(format!("the queue did not run: {error:#}")),
        }
        self
    }
}

/// Runs `action` with `env` (actor user): the op, then for a task action the queue pump.
///
/// # Errors
///
/// Fails with the op's typed [`Refusal`] when it refuses (409), or with the store's, host's or disk's error (500).
pub fn act_action(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    action: &Action,
) -> Result<Acted> {
    super::sandbox::refuse_outside(env.home, &format!("the {}", action.name()))?;
    match action {
        Action::Answer { ask, choice } => {
            let report = super::answer::answer(store, env, AskId(*ask), choice)?;
            Ok(Acted::of(&report)?.pumped(pump(store, env)))
        }
        Action::Close { task, force } => {
            let id = TaskId(*task);
            let report = if *force {
                super::close::close_forced(store, env, git, id, None)?
            } else if store.task(id)?.keep {
                super::standing::release_and_close(store, env, git, id, None)?
            } else {
                super::close::close(store, env, id, None)?
            };
            let mut acted = Acted::of(&report)?;
            if let Err(error) = super::prs::refresh_dependencies(store, env, git) {
                acted
                    .warnings
                    .push(format!("dependencies were not refreshed: {error:#}"));
            }
            Ok(acted.pumped(pump(store, env)))
        }
        Action::Drop { task, reason } => {
            let words = reason.as_deref().unwrap_or("dropped");
            let report = super::close::drop_and_close(store, env, TaskId(*task), words)?;
            Ok(Acted::of(&report)?.pumped(pump(store, env)))
        }
        Action::Clean { dry_run, gc } => {
            let report = clean::clean(
                store,
                env,
                CleanOptions {
                    dry_run: *dry_run,
                    gc: *gc,
                },
            )?;
            let mut acted = Acted::of(&report)?;
            if report.failed() {
                acted.failure(
                    *dry_run,
                    "a project could not be read or a removal or `git gc` failed: see the report",
                );
            }
            Ok(acted)
        }
        Action::Reap { dry_run } => {
            let report = reap::reap(store, env, ReapOptions { dry_run: *dry_run })?;
            let mut acted = Acted::of(&report)?;
            if report.failed() {
                acted.failure(*dry_run, "a process could not be ended: see the report");
            }
            Ok(acted)
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    #[test]
    fn the_lists_of_verbs_and_write_kinds_hold_every_one_once_at_its_ordinal() {
        assert_eq!(ItemVerb::ALL.len(), ItemVerb::COUNT, "every verb is listed");
        for (place, verb) in ItemVerb::ALL.into_iter().enumerate() {
            assert_eq!(verb.ordinal(), place, "{verb:?} stands at its ordinal");
        }
        assert_eq!(
            WritePath::KINDS.len(),
            WritePath::COUNT,
            "every kind is listed"
        );
        for (place, kind) in WritePath::KINDS.into_iter().enumerate() {
            assert_eq!(kind.ordinal(), place, "{kind:?} stands at its ordinal");
        }
    }

    #[test]
    fn an_infrastructure_failure_is_500_and_a_refusal_409() {
        let refusal =
            anyhow::Error::from(Refusal::wrong_state("#3 is already backlog")).context("starting");
        assert_eq!(failure_status(&refusal), 409, "a typed refusal");
        let plain = anyhow::anyhow!("#3 is already backlog");
        assert_eq!(failure_status(&plain), 500, "an untyped error is a fault");
        let disk = anyhow::Error::from(std::io::Error::other("disk full")).context("exporting");
        assert_eq!(failure_status(&disk), 500, "io");
        let json = anyhow::Error::from(serde_json::from_str::<u8>("x").unwrap_err());
        assert_eq!(failure_status(&json), 500, "json");
        let proc = anyhow::Error::from(ProcError::Spawn {
            program: "git".to_owned(),
            source: std::io::Error::other("gone"),
        });
        assert_eq!(failure_status(&proc), 500, "an adapter");
        let unknown = anyhow::Error::from(StoreError::UnknownTask(4));
        assert_eq!(
            failure_status(&unknown),
            409,
            "an unknown id is the caller's"
        );
        let first = anyhow::Error::from(StoreError::BadBacklogRow {
            id: 3,
            source: Box::new(StoreError::UnknownTask(4)),
        });
        assert_eq!(
            failure_status(&first),
            500,
            "the first classified cause decides"
        );
        let respawn = anyhow::Error::from(HostError::Failed {
            command: "new-split".to_owned(),
            message: "no zellij".to_owned(),
        })
        .context("also: dropping demo-x: database is locked");
        assert_eq!(
            failure_status(&respawn),
            500,
            "a respawn's undo notes keep the cause"
        );
    }

    #[test]
    fn every_store_error_is_classified_and_broken_data_is_500() {
        let backlog = || headwork_core::backlog::BacklogError::BadDate("x".to_owned());
        let refusals = [
            StoreError::UnknownTask(1),
            StoreError::UnknownBacklogItem(1),
            StoreError::BacklogRefused {
                id: 1,
                reason: "no".to_owned(),
            },
            StoreError::BacklogAddRefused("no".to_owned()),
            StoreError::ParkRefused("parking".to_owned()),
            StoreError::NotQueued("t".to_owned()),
            StoreError::NameTaken("t".to_owned()),
            StoreError::UnknownRule(1),
            StoreError::NotALead {
                lead: "t".to_owned(),
                reason: "no",
            },
            StoreError::InvalidBacklogItem(backlog()),
        ];
        for error in refusals {
            let text = error.to_string();
            assert_eq!(failure_status(&anyhow::Error::from(error)), 409, "{text}");
        }
        let broken = [
            StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows),
            StoreError::SchemaTooNew {
                found: 9,
                known: 1,
                cause: headwork_store::TooNew::Ahead,
            },
            StoreError::SchemaBehind { found: 1, known: 9 },
            StoreError::OutOfRange(-1),
            StoreError::BadBacklogDate(backlog()),
            StoreError::BadBacklogRow {
                id: 1,
                source: Box::new(StoreError::OutOfRange(-1)),
            },
            StoreError::Json(serde_json::from_str::<u8>("x").unwrap_err()),
        ];
        for error in broken {
            let text = error.to_string();
            assert_eq!(failure_status(&anyhow::Error::from(error)), 500, "{text}");
        }
    }

    #[test]
    fn a_sqlite_host_or_config_failure_under_context_is_500() {
        let sqlite = anyhow::Error::from(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
            .context("opening the store");
        assert_eq!(failure_status(&sqlite), 500, "sqlite");
        let host = anyhow::Error::from(HostError::Failed {
            command: "list".to_owned(),
            message: "no zellij".to_owned(),
        })
        .context("spawning");
        assert_eq!(failure_status(&host), 500, "host");
        let config = anyhow::Error::from(ConfigError::UpdateProject(
            headwork_core::ProjectName::headwork(),
        ))
        .context("loading");
        assert_eq!(failure_status(&config), 500, "config");
    }

    fn outcome(item: i64, status: Option<u16>) -> ItemOutcome {
        ItemOutcome {
            item,
            change: status.is_none().then(plain_change),
            refused: status.map(|status| format!("failed with {status}")),
            status,
        }
    }

    #[test]
    fn a_cancel_answers_500_on_any_broken_item_else_200_on_any_cancelled_else_409() {
        let table = [
            (vec![outcome(1, None), outcome(2, Some(409))], 200),
            (vec![outcome(1, None), outcome(2, Some(500))], 500),
            (vec![outcome(1, Some(409)), outcome(2, Some(409))], 409),
            (vec![outcome(1, Some(409)), outcome(2, Some(500))], 500),
        ];
        for (outcomes, want) in table {
            let answer = cancelled(&outcomes).unwrap();
            assert_eq!(answer.status, want, "{}", answer.body);
        }
        let answer = cancelled(&[outcome(3, Some(500))]).unwrap();
        assert_eq!(answer.body["results"][0]["status"], 500, "{}", answer.body);
    }

    fn plain_change() -> Change {
        Change {
            items: vec!["#1 started".to_owned()],
            spawned: None,
            spawn_failed: None,
            queue: Vec::new(),
            wip_over: None,
            number_missing: None,
        }
    }

    fn started(item: i64) -> backlog::Started {
        backlog::Started {
            item,
            task: "demo-task".to_owned(),
            state: headwork_core::TaskState::Queued,
            plan: None,
            queue: Vec::new(),
            unlinked: None,
            note_failed: None,
        }
    }

    #[test]
    fn a_change_answers_500_when_its_spawn_failed_or_its_task_is_unlinked() {
        let plain = changed(&plain_change()).unwrap();
        assert_eq!(plain.status, 200, "{}", plain.body);
        assert!(plain.body.get("error").is_none(), "{}", plain.body);

        let failed = changed(&Change {
            spawn_failed: Some("worktree busy".to_owned()),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(failed.status, 500, "{}", failed.body);
        assert_eq!(failed.body["error"], "worktree busy");

        let unlinked = changed(&Change {
            spawned: Some(backlog::Started {
                unlinked: Some("item moved".to_owned()),
                ..started(1)
            }),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(unlinked.status, 500, "{}", unlinked.body);
        assert_eq!(unlinked.body["error"], "item moved");
    }

    #[test]
    fn analyzed_warns_on_a_lost_note_fails_on_an_unlinked_task_and_refuses_when_none_started() {
        let noted = analyzed(&[AnalyzeResult {
            item: 7,
            spawned: Some(backlog::Started {
                note_failed: Some("locked".to_owned()),
                ..started(7)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(noted.status, 200, "{}", noted.body);
        let warning = noted.body["warning"].as_str().unwrap();
        assert!(
            warning.contains("#7") && warning.contains("locked"),
            "{warning}"
        );

        let unlinked = analyzed(&[AnalyzeResult {
            item: 8,
            spawned: Some(backlog::Started {
                unlinked: Some("not linked".to_owned()),
                ..started(8)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(unlinked.status, 500, "{}", unlinked.body);
        assert_eq!(unlinked.body["error"], "not linked");

        let refused = analyzed(&[AnalyzeResult {
            item: 9,
            spawned: None,
            refused: Some("for you".to_owned()),
        }])
        .unwrap();
        assert_eq!(refused.status, 409, "{}", refused.body);
        assert!(refused.body.get("error").is_none(), "{}", refused.body);
    }

    fn failed_start(name: &str) -> Pumped {
        Pumped {
            name: name.to_owned(),
            outcome: Outcome::Errored {
                task: TaskId(1),
                error: "zellij is not running".to_owned(),
                host_cannot_run: false,
            },
        }
    }

    fn unconfirmed(name: &str) -> Pumped {
        Pumped {
            name: name.to_owned(),
            outcome: Outcome::Unconfirmed {
                error: "zellij did not answer".to_owned(),
            },
        }
    }

    #[test]
    fn a_start_that_is_not_confirmed_yet_is_neither_a_problem_nor_a_warning() {
        let queue = || vec![unconfirmed("demo-task"), unconfirmed("demo-new")];
        let answers = [
            changed(&Change {
                spawned: Some(backlog::Started {
                    queue: queue(),
                    ..started(1)
                }),
                ..plain_change()
            }),
            retried(&retry_of(queue())),
            analyzed(&[AnalyzeResult {
                item: 4,
                spawned: Some(backlog::Started {
                    queue: queue(),
                    ..started(4)
                }),
                refused: None,
            }]),
        ];
        for answer in answers {
            let answer = answer.unwrap();
            assert_eq!(answer.status, 200, "{}", answer.body);
            assert!(answer.body.get("error").is_none(), "{}", answer.body);
            assert!(answer.body.get("warning").is_none(), "{}", answer.body);
        }
        let action = acted().pumped(Ok(queue()));
        assert!(
            action.problems.is_empty() && action.warnings.is_empty(),
            "{action:?}"
        );
    }

    #[test]
    fn only_the_writes_own_failed_start_answers_500_and_another_tasks_warns() {
        let start = changed(&Change {
            spawned: Some(backlog::Started {
                queue: vec![failed_start("demo-task"), failed_start("demo-other")],
                ..started(1)
            }),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(start.status, 500, "{}", start.body);
        let error = start.body["error"].as_str().unwrap();
        assert!(
            error.contains("demo-task") && error.contains("zellij is not running"),
            "{error}"
        );
        assert!(!error.contains("demo-other"), "{error}");
        let warning = start.body["warning"].as_str().unwrap();
        assert!(
            warning.contains("demo-other: queued task's start failed"),
            "{warning}"
        );

        let other = changed(&Change {
            spawned: Some(backlog::Started {
                queue: vec![failed_start("demo-other")],
                ..started(1)
            }),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(other.status, 200, "another task's start: {}", other.body);
        assert!(other.body.get("warning").is_some(), "{}", other.body);

        let pumped = changed(&Change {
            queue: vec![failed_start("demo-child")],
            ..plain_change()
        })
        .unwrap();
        assert_eq!(
            pumped.status, 200,
            "an epic's pump has no own task: {}",
            pumped.body
        );
        assert!(
            pumped.body["warning"]
                .as_str()
                .unwrap()
                .contains("demo-child"),
            "{}",
            pumped.body
        );

        let waiting = changed(&Change {
            queue: vec![Pumped {
                name: "demo-task".to_owned(),
                outcome: Outcome::Waiting {
                    reason: "project full".to_owned(),
                },
            }],
            ..plain_change()
        })
        .unwrap();
        assert_eq!(
            waiting.status, 200,
            "a queued task is no failure: {}",
            waiting.body
        );
        assert!(waiting.body.get("warning").is_none(), "{}", waiting.body);

        let analyze = analyzed(&[AnalyzeResult {
            item: 4,
            spawned: Some(backlog::Started {
                queue: vec![failed_start("demo-task")],
                ..started(4)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(analyze.status, 500, "{}", analyze.body);
        let analyze_other = analyzed(&[AnalyzeResult {
            item: 4,
            spawned: Some(backlog::Started {
                queue: vec![failed_start("demo-other")],
                ..started(4)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(analyze_other.status, 200, "{}", analyze_other.body);
        assert!(
            analyze_other.body.get("warning").is_some(),
            "{}",
            analyze_other.body
        );
    }

    fn retry_of(queue: Vec<Pumped>) -> Retried {
        Retried {
            respawned: headwork_core::backlog::Respawned {
                item: 5,
                text: "Lost".to_owned(),
                old_task: Some("demo-old".to_owned()),
                task: "demo-new".to_owned(),
            },
            queue,
            unlinked: None,
            uncounted: None,
            resumed: false,
        }
    }

    #[test]
    fn a_retry_fails_on_an_unlinked_task_or_its_own_failed_start_and_warns_on_the_rest() {
        let plain = retried(&retry_of(Vec::new())).unwrap();
        assert_eq!(plain.status, 200, "{}", plain.body);
        assert!(plain.body.get("warning").is_none(), "{}", plain.body);
        assert_eq!(
            plain.body["respawned"]["task"], "demo-new",
            "{}",
            plain.body
        );

        let unlinked = retried(&Retried {
            unlinked: Some("the item moved".to_owned()),
            ..retry_of(Vec::new())
        })
        .unwrap();
        assert_eq!(unlinked.status, 500, "{}", unlinked.body);
        assert_eq!(unlinked.body["error"], "the item moved");

        let own = retried(&retry_of(vec![failed_start("demo-new")])).unwrap();
        assert_eq!(own.status, 500, "{}", own.body);
        assert!(
            own.body["error"].as_str().unwrap().contains("demo-new"),
            "{}",
            own.body
        );

        let uncounted = retried(&Retried {
            uncounted: Some("not counted".to_owned()),
            ..retry_of(Vec::new())
        })
        .unwrap();
        assert_eq!(uncounted.status, 200, "{}", uncounted.body);
        assert_eq!(uncounted.body["warning"], "not counted");
        assert!(uncounted.body.get("error").is_none(), "{}", uncounted.body);

        let other = retried(&retry_of(vec![failed_start("demo-other")])).unwrap();
        assert_eq!(other.status, 200, "{}", other.body);
        assert!(
            other.body["warning"]
                .as_str()
                .unwrap()
                .contains("demo-other"),
            "{}",
            other.body
        );
    }

    #[test]
    fn the_list_of_actions_holds_every_action_once_at_its_ordinal() {
        for (place, action) in ActionPath::ALL.into_iter().enumerate() {
            assert_eq!(action.ordinal(), place, "{action:?} stands at its ordinal");
        }
        assert_eq!(
            ActionPath::ALL.len(),
            ActionPath::COUNT,
            "the count matches the list"
        );
    }

    fn acted() -> Acted {
        Acted::of(&serde_json::json!({})).unwrap()
    }

    #[test]
    fn a_pump_that_fails_or_cannot_start_a_task_is_a_warning_and_never_a_problem() {
        let failed = acted().pumped(Err(anyhow::anyhow!("store gone")));
        assert!(failed.problems.is_empty(), "{failed:?}");
        assert_eq!(failed.warnings.len(), 1, "{failed:?}");
        assert!(failed.warnings[0].contains("store gone"), "{failed:?}");
        let pane = acted().pumped(Ok(vec![failed_start("demo-next")]));
        assert!(pane.problems.is_empty(), "{pane:?}");
        assert_eq!(pane.warnings.len(), 1, "{pane:?}");
        assert!(pane.warnings[0].contains("demo-next"), "{pane:?}");
        let quiet = acted().pumped(Ok(Vec::new()));
        assert!(
            quiet.warnings.is_empty() && quiet.problems.is_empty(),
            "{quiet:?}"
        );
    }

    #[test]
    fn a_task_the_pump_could_not_start_is_told_after_a_write_and_after_an_action() {
        let queue = vec![
            Pumped {
                name: "demo-own".to_owned(),
                outcome: Outcome::Errored {
                    task: TaskId(1),
                    error: "bad row".to_owned(),
                    host_cannot_run: false,
                },
            },
            Pumped {
                name: "demo-other".to_owned(),
                outcome: Outcome::Errored {
                    task: TaskId(2),
                    error: "bad row".to_owned(),
                    host_cannot_run: false,
                },
            },
        ];
        let mut after = Aftermath::default();
        after.pumped(&queue, &["demo-own"]);
        assert_eq!(after.problems, ["demo-own: the start failed: bad row"]);
        assert_eq!(
            after.warnings,
            ["demo-other: queued task's start failed: bad row"]
        );
        let action = acted().pumped(Ok(queue));
        assert_eq!(action.warnings.len(), 2, "{action:?}");
    }

    #[test]
    fn a_failed_dry_run_is_a_warning_and_a_failed_real_run_a_problem() {
        let mut dry = acted();
        dry.failure(true, "x");
        assert_eq!((dry.problems.len(), dry.warnings.len()), (0, 1), "{dry:?}");
        let mut real = acted();
        real.failure(false, "x");
        assert_eq!(
            (real.problems.len(), real.warnings.len()),
            (1, 0),
            "{real:?}"
        );
    }

    #[test]
    fn names_tell_a_dry_run_and_a_force_from_the_real_thing() {
        assert_eq!(
            Action::Clean {
                dry_run: true,
                gc: false
            }
            .name(),
            "clean-dry-run",
            "dry clean"
        );
        assert_eq!(Action::Reap { dry_run: false }.name(), "reap", "reap");
        assert_eq!(
            Action::Close {
                task: 1,
                force: true
            }
            .name(),
            "force-close",
            "force"
        );
    }
}
