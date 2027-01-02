//! The backlog list (`docs/backlog.md`): items and their link to the task spawned for them.
//!
//! `backlog_items.position` orders the list; a new item goes last. `backlog_items.notes` holds the sub-bullets one per line.

use std::num::NonZeroU32;

use headwork_core::backlog::{
    BacklogActor, BacklogDate, BacklogDraft, BacklogItem, BacklogOwner, BacklogStatus, BlockReason,
    Closing, DESK_PLAN_REASON, DateEffect, DepNeeds, DepNode, DeskPlanFacts, EndedBy, GrillPick,
    ItemBrief, ItemKind, ItemMove, ItemStatus, LinkEffect, LinkedEnd, LinkedTask, LoopChange,
    LoopSpec, MakeEpicFacts, MoveFacts, MoveKind, MoveRefusal, MoveVia, PROPOSED_BY, ParentFacts,
    Relation, Target, TaskEndEffect, TaskOutcome, WaitingDependencies, check_dependency,
    check_make_epic, check_parent, check_title, dependency_block, derive_title, drop_cancels_child,
    item_brief, on_analyzer_end, on_linked_end, on_task_end, transition, with_relation_note,
};
use headwork_core::{Actor, CloseMode, Effort, MergeMode, TaskState};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;

use crate::digest::EVENT_ANALYSIS_CLOSED;
use crate::proposals::EVENT_PROPOSALS_DECIDED;
use crate::queries::{EVENT_TRANSITION, insert_event};
use crate::reports::EVENT_REPORT;
use crate::{NOW, Store, StoreError, Task, TaskId};

/// The event of a new item.
pub const EVENT_BACKLOG_ADDED: &str = "backlog-added";

/// The event of a proposal (`item`, `task`, `lead_item`, `project`), in the transaction that adds the item.
pub const EVENT_ITEM_PROPOSED: &str = "item-proposed";

/// A proposal of a lead or a part for [`Store::propose_backlog_item`].
#[derive(Debug, Clone, Copy)]
pub struct Proposal<'a> {
    /// The item; its status is `backlog` and its owner the agent.
    pub draft: &'a BacklogDraft,
    /// The title, when given.
    pub title: Option<&'a str>,
    /// The item's shape: a plain one.
    pub shape: &'a ItemShape,
    /// The lead or part that proposes.
    pub task: &'a Task,
    /// The backlog item the proposing task works on (for a part, its lead's), named in the item's note.
    pub lead_item: Option<i64>,
    /// Who the changes are logged for.
    pub by: Actor,
}

/// The event an exploration's `Backlog` ask leaves: how many candidates the user picked (`{"count": N, "picks": [...]}`).
pub const EVENT_BACKLOG_PICKED: &str = "backlog-picked";

/// The event of an item done, as written before stored statuses (2026-11-27); a move now logs [`EVENT_BACKLOG_MOVED`].
pub const EVENT_BACKLOG_DONE: &str = "backlog-done";

/// The event of an item dropped, as written before stored statuses (2026-11-27); a cancel now logs
/// [`EVENT_BACKLOG_MOVED`].
pub const EVENT_BACKLOG_DROPPED: &str = "backlog-dropped";

/// The event of an item's status moved (`item`, `from`, `to`, `actor`, `reason`, `kind`, `task`), in the same transaction
/// as the move.
pub const EVENT_BACKLOG_MOVED: &str = "backlog-moved";

/// The event of a move headwork wanted at a task's end and the guard refused (`item`, `reason`); the task's transition
/// stands.
pub const EVENT_BACKLOG_MOVE_REFUSED: &str = "backlog-move-refused";

/// The event of a worker's `done` that said it did not finish the work (`outcome`, `note`, `items`).
pub(crate) const EVENT_TASK_OUTCOME: &str = "task-outcome";

/// The event of an item respawned by a resume (`item`, `old_task`, `task`); its `backlog_items.respawns` count went up in the
/// same transaction.
pub const EVENT_BACKLOG_RESPAWNED: &str = "backlog-respawned";

/// The event of a dependency added (`item`, `depends_on`).
pub const EVENT_BACKLOG_DEPENDED: &str = "backlog-depended";

/// The event of a dependency removed (`item`, `depends_on`).
pub const EVENT_BACKLOG_UNDEPENDED: &str = "backlog-undepended";

/// The event of an item put in another place of the backlog's order (`id`, `project`, `text`, `status`).
pub const EVENT_BACKLOG_ORDERED: &str = "backlog-ordered";

/// The event of an item's fields changed.
pub const EVENT_BACKLOG_EDITED: &str = "backlog-edited";

/// The event of an item moved into another epic or out of its epic (`item`, `from`, `to`): what its epic saw of it before
/// (its starts) stays with the epic it left.
pub const EVENT_BACKLOG_REPARENTED: &str = "backlog-reparented";

/// The event of a task recorded as the explorer of an epic, or the analyzer of an item (`epic`).
pub const EVENT_TASK_EPIC: &str = "task-epic";

/// The event of an item made an epic by its analyzer (`item`, `from`, `to`, `task`).
pub const EVENT_BACKLOG_KIND: &str = "backlog-kind";

const TODAY: &str = "date('now', 'localtime')";

pub(crate) const COLUMNS: &str = "t.id, t.project, t.section, t.text, t.notes, t.status, t.owner, t.added, t.not_before, t.due, \
                       t.done_on, t.done_note, t.task_id, k.project, k.slug, k.state, t.position, t.blocked_reason, \
                       t.blocked_note, t.status_before_block, t.kind, t.parent_id, t.go_at, t.title, t.results_read_at, \
                       t.loop_goal, t.loop_max_cycles, t.loop_metric";

/// Which items to list; an absent field matches everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BacklogFilter {
    /// Only this project.
    pub project: Option<String>,
    /// Only this owner.
    pub owner: Option<BacklogOwner>,
    /// Only these statuses; empty matches every status.
    pub statuses: Vec<ItemStatus>,
    /// Only the children of this epic.
    pub epic: Option<i64>,
    /// Only the items with the user's go.
    pub go: bool,
}

/// An item blocked `task_lost`, with the task it lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LostItem {
    /// The item.
    pub item: i64,
    /// The task it lost, from the move that blocked it.
    pub old_task: Option<TaskId>,
}

/// A done item that an edge waiting for the install holds back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInstall {
    /// The item.
    pub item: i64,
    /// Its project.
    pub project: String,
    /// The merge commits read for it before, one per merged pull request; empty when none was read.
    pub merge_commits: Vec<String>,
    /// The installed commit it was last checked against, if any.
    pub checked_for: Option<String>,
    /// The error of a read that failed in the last ten minutes, if any: the read waits.
    pub recent_error: Option<String>,
    /// The items whose edge waits for it, in ascending order.
    pub waiting: Vec<i64>,
}

/// Where a new item sits: its kind, its epic, the items it waits for, and what its explorer planned for its spawn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemShape {
    /// An item, or an epic.
    pub kind: Option<ItemKind>,
    /// The epic it belongs to.
    pub parent: Option<i64>,
    /// The items it depends on, each until it is merged.
    pub after: Vec<i64>,
    /// The items it depends on, each until it is merged and installed in headwork (`headwork_core::backlog::DepNeeds`).
    pub installed: Vec<i64>,
    /// The brief, task kind, model and review level of an epic's child.
    pub plan: ItemPlan,
}

/// What a spawn of an epic's child needs, written by the epic's explorer (`docs/backlog.md`, section 12). On an edit, a
/// field that is `None` stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ItemPlan {
    /// The full task brief.
    pub brief: Option<String>,
    /// The task kind, such as `code` or `explore`.
    pub task_kind: Option<String>,
    /// The model; the kind's default when absent.
    pub model: Option<String>,
    /// The planned review level, 0 to 3.
    pub review: Option<u8>,
    /// The planned merge mode; the flag table's when absent.
    pub merge: Option<MergeMode>,
    /// The planned close mode; the flag table's when absent.
    pub close: Option<CloseMode>,
    /// The planned effort; the flag table's when absent.
    pub effort: Option<Effort>,
    /// Whether the task adds a store migration (`docs/backlog.md`, holds).
    pub migration: Option<bool>,
    /// The me-sim scene the task works on; on an edit `None` keeps the stored scene and a blank one clears it.
    pub scene: Option<String>,
    /// Whether the task spawned for the item is a standing session (`keep`); only the user sets it, `Some(false)` clears it.
    pub keep: Option<bool>,
    /// The improvement loop the task spawned for the item works; setting one sets `keep`, and on an edit `None` keeps the
    /// stored one. An edit leaves it `None` and names its loop in [`BacklogEdit::loop_change`].
    #[serde(skip)]
    pub loop_spec: Option<Box<LoopSpec>>,
}

/// A move of an item's status, checked by [`transition`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklogMove<'a> {
    /// Where it goes.
    pub target: Target,
    /// Who moves it, for the guard.
    pub actor: BacklogActor,
    /// Who moves it, for the event log.
    pub by: Actor,
    /// The acting worker's or explorer's own task. The worker item tools fill it in, for the guard's worker rows.
    pub actor_task: Option<TaskId>,
    /// Whether a task can work on it; the caller knows the configured projects, or a spawn names one.
    pub has_project: bool,
    /// The note of a finish, the reason of a cancel, or why the move was made; logged with the move.
    pub reason: Option<&'a str>,
    /// The task a start, relink or respawn links it to.
    pub link: Option<TaskId>,
    /// The acting explorer's epic: its children are in its reach, and the epic itself only for `plan_finish`.
    pub actor_epic: Option<i64>,
    /// Why the move is made (`docs/backlog.md`, section 15): plain unless a spawn, an analyzer's spawn or an analysis.
    pub via: MoveVia,
    /// The stage cap of the item's epic for a start (`max_parallel` of its project, 0: no limit): a move to in progress
    /// of a child that is not `explore` is refused, in the move's own transaction, while that many other non-explore
    /// children of the epic are in progress. `None` checks no cap.
    pub epic_cap: Option<u32>,
    /// What a planned go from the console tier names ([`MoveVia::DeskPlan`]); `None` for every other move.
    pub desk_plan: Option<DeskPlanRequest<'a>>,
}

/// A planned go from the console tier ([`Store::plan_at_desk`]).
#[derive(Debug, Clone, Copy)]
pub struct DeskPlan<'a> {
    /// Who plans: a console or desk session, logged with the changes.
    pub by: Actor,
    /// Whether a task can work on the item.
    pub has_project: bool,
    /// What the guard checks.
    pub request: DeskPlanRequest<'a>,
    /// The plan to store: the brief and the flags; its kind is [`DeskPlanRequest::kind`].
    pub plan: &'a ItemPlan,
}

/// A new item added with a planned go ([`Store::add_planned_backlog_item`]).
#[derive(Debug, Clone, Copy)]
pub struct PlannedAdd<'a> {
    /// The new item.
    pub draft: &'a BacklogDraft,
    /// The short title, checked and stored with the item.
    pub title: Option<&'a str>,
    /// Who moves the item in.
    pub mover: BacklogActor,
    /// The item's own shape and plan, stored as it is when the go falls back to an idea.
    pub shape: &'a ItemShape,
    /// The planned go; its plan carries the planned kind.
    pub desk: DeskPlan<'a>,
}

/// What [`Store::add_planned_backlog_item`] stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedItem {
    /// The item as stored.
    pub item: BacklogItem,
    /// Why the go was not taken and the item is an idea; `None` when it is planned with its go.
    pub idea_because: Option<String>,
}

/// What a planned go from the console tier names, for the guard's [`DeskPlanFacts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeskPlanRequest<'a> {
    /// The acting console or desk session.
    pub session: &'a str,
    /// The task kind the plan names.
    pub kind: &'a str,
    /// Whether `[dispatch] start_now_kinds` lists the kind.
    pub kind_listed: bool,
    /// Whether the item's project has the kind in its `main_only`.
    pub kind_main_only: bool,
}

/// The moves that finish an analysis ([`Store::finish_analysis`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisFinish<'a> {
    /// The analysis block, `via analysis`.
    pub block: BacklogMove<'a>,
    /// The move after it, `via grill`: a later for a Park, a cancel for a Drop.
    pub then: Option<BacklogMove<'a>>,
    /// The cancel, `via grill` by the analyzer with a reason, that each child of the item [`drop_cancels_child`] takes
    /// after the block and before `then`, for a Drop of an epic.
    pub cancel_children: Option<BacklogMove<'a>>,
    /// Why the analyzer's `reject` closes the item: logged for the digest, and for a duplicate what waits on the item
    /// waits on the other one instead.
    pub closing: Option<&'a Closing>,
    /// The items this one waits for, each with what it waits for, stored after the block and before any later move.
    pub waits_for: &'a [(i64, DepNeeds)],
    /// What a Go does besides `then`; `None` for any other outcome.
    pub go: Option<AnalysisGo<'a>>,
}

/// How [`Store::finish_analysis`] carries out a Go: by `then`, unless the item cannot start now, when the go is recorded
/// on it for the item runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisGo<'a> {
    /// The move made instead of `then` while a dependency holds the item: back to the backlog, where it is blocked for it.
    pub held: BacklogMove<'a>,
    /// Whether dispatch is paused, so nothing starts now: `then` is left out.
    pub paused: bool,
}

/// What [`Store::finish_analysis`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedAnalysis {
    /// The item after its last move.
    pub item: BacklogItem,
    /// The children cancelled, after their move.
    pub cancelled: Vec<BacklogItem>,
    /// The open children a live task works on, which a Drop leaves open ([`drop_cancels_child`]).
    pub kept_open: Vec<i64>,
    /// The dependencies that hold the item.
    pub waiting: WaitingDependencies,
}

impl<'a> BacklogMove<'a> {
    /// A move by `actor` (logged as `by`) to `target`, with no reason, link or own task; `has_project` says whether a task
    /// can work on the item.
    #[must_use]
    pub const fn new(target: Target, actor: BacklogActor, by: Actor, has_project: bool) -> Self {
        Self {
            target,
            actor,
            by,
            actor_task: None,
            has_project,
            reason: None,
            link: None,
            actor_epic: None,
            via: MoveVia::Plain,
            epic_cap: None,
            desk_plan: None,
        }
    }

    /// The same move with a reason.
    #[must_use]
    pub fn with_reason(self, reason: Option<&'a str>) -> Self {
        Self { reason, ..self }
    }

    /// The same move made for `via`.
    #[must_use]
    pub fn with_via(self, via: MoveVia) -> Self {
        Self { via, ..self }
    }

    /// The same move as a planned go from the console tier ([`MoveVia::DeskPlan`]), with its reason.
    #[must_use]
    pub fn with_desk_plan(self, request: DeskPlanRequest<'a>) -> Self {
        Self {
            via: MoveVia::DeskPlan,
            reason: Some(DESK_PLAN_REASON),
            desk_plan: Some(request),
            ..self
        }
    }

    /// The same move checked against the stage cap `cap` of the item's epic ([`BacklogMove::epic_cap`]).
    #[must_use]
    pub fn with_epic_cap(self, cap: u32) -> Self {
        Self {
            epic_cap: Some(cap),
            ..self
        }
    }
}

/// A change to an item; an absent field stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BacklogEdit {
    /// The new text.
    pub text: Option<String>,
    /// The new title, at most 70 characters.
    pub title: Option<String>,
    /// The new project.
    pub project: Option<String>,
    /// The new section; `Some(None)` takes it out of its section.
    pub section: Option<Option<String>>,
    /// The new owner.
    pub owner: Option<BacklogOwner>,
    /// The new first day; `Some(None)` clears it.
    pub not_before: Option<Option<BacklogDate>>,
    /// The new due day; `Some(None)` clears it.
    pub due: Option<Option<BacklogDate>>,
    /// A note line to add.
    pub append: Option<String>,
    /// The day it was added, when the new text says so in an `(added D)` group.
    pub added: Option<BacklogDate>,
    /// The brief, task kind, model and review level to set; a field that is `None` stays.
    pub plan: ItemPlan,
    /// What becomes of the item's improvement loop. [`LoopChange::Off`] clears its goal, cycle limit and metric, and `keep`
    /// with them unless `plan.keep` sets it; an item with no loop stays as it is.
    pub loop_change: LoopChange,
    /// The user's go: `true` sets it now, `false` takes it back.
    pub go: Option<bool>,
    /// The new epic; `Some(None)` takes the item out of its epic.
    pub parent: Option<Option<i64>>,
}

pub(crate) struct RawBacklogItem {
    id: i64,
    project: String,
    section: Option<String>,
    text: String,
    notes: Option<String>,
    status: String,
    block: (Option<String>, Option<String>, Option<String>),
    owner: String,
    dates: [Option<String>; 4],
    done_note: Option<String>,
    task: Option<(i64, String, String, String)>,
    position: i64,
    kind: String,
    parent: Option<i64>,
    go_at: Option<String>,
    title: String,
    results_read_at: Option<String>,
    loop_columns: (Option<String>, Option<i64>, Option<String>),
}

impl RawBacklogItem {
    pub(crate) fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let task_id: Option<i64> = row.get(12)?;
        let task = match task_id {
            Some(id) => Some((id, row.get(13)?, row.get(14)?, row.get(15)?)),
            None => None,
        };
        Ok(Self {
            id: row.get(0)?,
            project: row.get(1)?,
            section: row.get(2)?,
            text: row.get(3)?,
            notes: row.get(4)?,
            status: row.get(5)?,
            block: (row.get(17)?, row.get(18)?, row.get(19)?),
            owner: row.get(6)?,
            dates: [row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?],
            done_note: row.get(11)?,
            task,
            position: row.get(16)?,
            kind: row.get(20)?,
            parent: row.get(21)?,
            go_at: row.get(22)?,
            title: row.get(23)?,
            results_read_at: row.get(24)?,
            loop_columns: (row.get(25)?, row.get(26)?, row.get(27)?),
        })
    }

    pub(crate) fn into_backlog_item(self, conn: &Connection) -> Result<BacklogItem, StoreError> {
        let id = self.id;
        let mut item = self.parse().map_err(|source| StoreError::BadBacklogRow {
            id,
            source: Box::new(source),
        })?;
        item.deps = dependencies(conn, id)?;
        item.uninstalled_deps = uninstalled_dependencies(conn, id)?;
        Ok(item)
    }

    fn parse(self) -> Result<BacklogItem, StoreError> {
        let [added, not_before, due, done_on] = self.dates;
        let date = |text: Option<String>| text.map(|text| BacklogDate::parse(&text)).transpose();
        let task = self
            .task
            .map(|(id, project, slug, state)| {
                Ok::<_, StoreError>(LinkedTask {
                    id,
                    name: format!("{project}-{slug}"),
                    state: state.parse()?,
                })
            })
            .transpose()?;
        Ok(BacklogItem {
            id: self.id,
            position: self.position,
            task,
            kind: self.kind.parse()?,
            parent: self.parent,
            deps: Vec::new(),
            uninstalled_deps: Vec::new(),
            title: if self.title.trim().is_empty() {
                derive_title(&self.text)
            } else {
                self.title
            },
            go_at: self.go_at,
            results_read_at: self.results_read_at,
            loop_spec: {
                let (goal, max_cycles, metric) = self.loop_columns;
                crate::loop_spec::from_columns(goal, max_cycles, metric)?
            },
            draft: BacklogDraft {
                project: self.project,
                section: self.section,
                text: self.text,
                notes: self
                    .notes
                    .map(|notes| notes.lines().map(str::to_owned).collect())
                    .unwrap_or_default(),
                status: {
                    let (reason, note, before) = self.block;
                    BacklogStatus::from_columns(
                        &self.status,
                        reason.as_deref(),
                        note,
                        before.as_deref(),
                    )?
                },
                owner: self.owner.parse()?,
                added: date(added)?,
                not_before: date(not_before)?,
                due: date(due)?,
                done_on: date(done_on)?,
                done_note: self.done_note,
            },
        })
    }
}

pub(crate) fn load(conn: &Connection, id: i64) -> Result<BacklogItem, StoreError> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id WHERE t.id = ?1"
        ),
        params![id],
        RawBacklogItem::read,
    )
    .optional()?
    .ok_or(StoreError::UnknownBacklogItem(id))?
    .into_backlog_item(conn)
}

/// The subquery for the id of the newest [`EVENT_BACKLOG_MOVED`] event into a block of the item `item` names (a
/// placeholder or a column), the event type bound as `?1`.
fn newest_block_move(item: &str) -> String {
    format!(
        "(SELECT max(m.id) FROM events m WHERE m.type = ?1 AND json_extract(m.data, '$.item') = {item}
          AND json_extract(m.data, '$.to') = 'blocked' AND json_extract(m.data, '$.pause') IS NOT 1)"
    )
}

fn dependencies(conn: &Connection, id: i64) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare(
            "SELECT depends_on_id FROM backlog_deps WHERE item_id = ?1 ORDER BY depends_on_id",
        )?
        .query_map(params![id], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn uninstalled_dependencies(conn: &Connection, id: i64) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare(
            "SELECT d.depends_on_id FROM backlog_deps d JOIN backlog_items t ON t.id = d.depends_on_id
             WHERE d.item_id = ?1 AND d.needs = 'installed' AND d.installed_at IS NULL AND t.status = 'done'
             ORDER BY d.depends_on_id",
        )?
        .query_map(params![id], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn dependants(conn: &Connection, id: i64) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare("SELECT item_id FROM backlog_deps WHERE depends_on_id = ?1 ORDER BY item_id")?
        .query_map(params![id], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn children(conn: &Connection, epic: i64) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare("SELECT id FROM backlog_items WHERE parent_id = ?1 ORDER BY id")?
        .query_map(params![epic], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

pub(crate) fn edges(conn: &Connection) -> Result<Vec<(i64, i64)>, StoreError> {
    Ok(conn
        .prepare("SELECT item_id, depends_on_id FROM backlog_deps")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?)
}

/// What still holds item `id` back: its dependencies by status, a done stage lost with its epic read as cancelled, and
/// those blocked as `paused` apart.
fn waiting_dependencies(conn: &Connection, id: i64) -> Result<WaitingDependencies, StoreError> {
    let rows = conn
        .prepare(
            "SELECT t.id, t.status, t.blocked_reason FROM backlog_deps d JOIN backlog_items t ON t.id = d.depends_on_id
             WHERE d.item_id = ?1 ORDER BY t.id",
        )?
        .query_map(params![id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut statuses = Vec::with_capacity(rows.len());
    let mut paused_ids = Vec::new();
    for (dep, status, reason) in rows {
        let parsed = status.parse::<ItemStatus>()?;
        if parsed == ItemStatus::Blocked && reason.as_deref() == Some(BlockReason::Paused.as_str())
        {
            paused_ids.push(dep);
        }
        statuses.push((dep, parsed));
    }
    Ok(WaitingDependencies::of(&statuses)
        .with_paused(&paused_ids)
        .with_uninstalled(&uninstalled_dependencies(conn, id)?))
}

pub(crate) fn open_children(conn: &Connection, epic: i64) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare(
            "SELECT id FROM backlog_items WHERE parent_id = ?1 AND status IN ('backlog', 'in_progress', 'blocked')
             ORDER BY position, id",
        )?
        .query_map(params![epic], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// The open children of an epic, leaving out those linked to `own_task`: an explorer's own re-plan child is open while
/// its explorer runs, and must not stop that explorer's `plan_finish`.
pub(crate) fn open_children_except(
    conn: &Connection,
    epic: i64,
    own_task: Option<TaskId>,
) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare(
            "SELECT id FROM backlog_items WHERE parent_id = ?1 AND status IN ('backlog', 'in_progress', 'blocked')
             AND (?2 IS NULL OR task_id IS NOT ?2) ORDER BY position, id",
        )?
        .query_map(params![epic, own_task.map(|task| task.0)], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

pub(crate) fn today(conn: &Connection) -> Result<BacklogDate, StoreError> {
    let text: String = conn.query_row(&format!("SELECT {TODAY}"), [], |row| row.get(0))?;
    Ok(BacklogDate::parse(&text)?)
}

fn block_columns(
    status: &BacklogStatus,
) -> (Option<&'static str>, Option<&str>, Option<&'static str>) {
    status.block().map_or((None, None, None), |block| {
        (
            Some(block.reason.as_str()),
            block.note.as_deref(),
            Some(block.before.as_str()),
        )
    })
}

fn insert(
    tx: &Transaction<'_>,
    draft: &BacklogDraft,
    kind: ItemKind,
    parent: Option<i64>,
    plan: &ItemPlan,
) -> Result<i64, StoreError> {
    draft.validate().map_err(StoreError::InvalidBacklogItem)?;
    let position: i64 = tx.query_row(
        "SELECT COALESCE(MAX(position), 0) + 1 FROM backlog_items",
        [],
        |row| row.get(0),
    )?;
    let notes = (!draft.notes.is_empty()).then(|| draft.notes.join("\n"));
    let (reason, note, before) = block_columns(&draft.status);
    tx.execute(
        &format!(
            "INSERT INTO backlog_items (project, section, text, notes, status, owner, added, not_before, due, done_on, done_note,
                                position, blocked_reason, blocked_note, status_before_block, kind, parent_id, brief, task_kind,
                                model, review, title, merge, close, effort, migration, scene, keep, loop_goal, loop_max_cycles,
                                loop_metric, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22,
                     ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, {NOW}, {NOW})"
        ),
        params![
            draft.project,
            draft.section,
            draft.text,
            notes,
            draft.status.kind().as_str(),
            draft.owner.as_str(),
            draft.added.as_ref().map(BacklogDate::as_str),
            draft.not_before.as_ref().map(BacklogDate::as_str),
            draft.due.as_ref().map(BacklogDate::as_str),
            draft.done_on.as_ref().map(BacklogDate::as_str),
            draft.done_note,
            position,
            reason,
            note,
            before,
            kind.as_str(),
            parent,
            plan.brief,
            plan.task_kind,
            plan.model,
            plan.review,
            derive_title(&draft.text),
            plan.merge.map(MergeMode::as_str),
            plan.close.map(CloseMode::as_str),
            plan.effort.map(Effort::as_str),
            plan.migration.unwrap_or(false),
            plan.scene.as_deref().map(str::trim).filter(|scene| !scene.is_empty()),
            plan.keep.unwrap_or(false) || plan.loop_spec.is_some(),
            plan.loop_spec.as_deref().map(LoopSpec::goal),
            plan.loop_spec.as_deref().and_then(LoopSpec::max_cycles).map(NonZeroU32::get),
            plan.loop_spec.as_deref().and_then(LoopSpec::metric),
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

/// The text in column `index` parsed as a word of its enum, or none when it is null.
fn parsed_column<T>(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<T>>
where
    T: std::str::FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    row.get::<_, Option<String>>(index)?
        .map(|text| {
            text.parse().map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()
}

fn event(
    tx: &Transaction<'_>,
    actor: Actor,
    task: Option<TaskId>,
    kind: &str,
    item: &BacklogItem,
) -> Result<(), StoreError> {
    let data = serde_json::json!({
        "id": item.id,
        "project": item.draft.project,
        "text": item.draft.text,
        "status": item.draft.status.kind(),
        "kind": item.kind.as_str(),
    });
    insert_event(tx, actor, task, None, kind, &data)
}

fn facts<'a>(
    item: &'a BacklogItem,
    request: &BacklogMove<'a>,
    waiting: &WaitingDependencies,
    (open_children, analyzed, analysis_block, block_by_actor, in_grilled_epic, go_default): (
        usize,
        bool,
        bool,
        bool,
        bool,
        bool,
    ),
) -> MoveFacts<'a> {
    let live_task = item
        .task
        .as_ref()
        .filter(|task| task.is_live())
        .map(|task| task.name.as_str());
    MoveFacts {
        live_task,
        linked_to_actor: request
            .actor_task
            .is_some_and(|own| item.task.as_ref().is_some_and(|task| task.id == own.0)),
        in_actor_epic: request
            .actor_epic
            .is_some_and(|epic| item.parent == Some(epic)),
        is_actor_epic: request.actor_epic == Some(item.id),
        open_children,
        is_epic: item.kind == ItemKind::Epic,
        has_project: request.has_project,
        links_another_task: request.link.is_some_and(|link| {
            item.task
                .as_ref()
                .is_some_and(|task| task.is_live() && task.id != link.0)
        }),
        open_dependencies: waiting.not_done(),
        cancelled_dependencies: waiting.cancelled.len(),
        reason: request.reason,
        via: request.via,
        analyzed,
        analysis_block,
        made_analysis_block: analysis_block && block_by_actor,
        in_grilled_epic,
        go_default,
        live_children: 0,
        before_pause: None,
        desk_plan: None,
    }
}

/// The plan of a planned go for item `id`, written with the go in `tx` (see [`Store::plan_at_desk`]).
fn plan_in(tx: &Transaction<'_>, id: i64, desk: &DeskPlan<'_>) -> Result<BacklogItem, Box<Denied>> {
    if desk
        .plan
        .brief
        .as_deref()
        .is_none_or(|brief| brief.trim().is_empty())
    {
        return Err(refused(id, "a planned go needs the plan's brief".to_owned()).into());
    }
    let before = load(tx, id)?;
    let request = BacklogMove::new(
        Target::Backlog,
        BacklogActor::User,
        desk.by,
        desk.has_project,
    )
    .with_desk_plan(desk.request);
    let step = check_typed(tx, &before, &request)?;
    let plan = ItemPlan {
        task_kind: Some(desk.request.kind.to_owned()),
        ..desk.plan.clone()
    };
    write_plan(tx, id, &plan)?;
    write_move(tx, &before, &step, &request)?;
    tx.execute(
        &format!(
            "UPDATE backlog_items SET go_at = coalesce(go_at, {NOW}), updated_at = {NOW} WHERE id = ?1"
        ),
        params![id],
    )?;
    let item = load(tx, id)?;
    event(tx, desk.by, None, EVENT_BACKLOG_EDITED, &item)?;
    Ok(item)
}

/// Adds the item of `added` with its title in `tx`.
fn add_titled(tx: &Transaction<'_>, added: &PlannedAdd<'_>) -> Result<BacklogItem, StoreError> {
    let item = add_shaped(
        tx,
        added.draft,
        added.desk.by,
        added.mover,
        None,
        added.shape,
    )?;
    let Some(title) = added.title else {
        return Ok(item);
    };
    let title = check_title(title).map_err(StoreError::InvalidBacklogItem)?;
    tx.execute(
        &format!("UPDATE backlog_items SET title = ?2, updated_at = {NOW} WHERE id = ?1"),
        params![item.id, title],
    )?;
    load(tx, item.id)
}

/// Whether the guard's `refusal` of a planned go leaves the item as an idea ([`Store::add_planned_backlog_item`]).
const fn leaves_an_idea(refusal: &MoveRefusal) -> bool {
    matches!(
        refusal,
        MoveRefusal::NotTyped
            | MoveRefusal::PlannedEpic
            | MoveRefusal::PlannedChild
            | MoveRefusal::PlannedForUser
            | MoveRefusal::PlannedMainOnly(_)
            | MoveRefusal::PlannedKindNotListed(_)
    )
}

/// The facts of a planned go: who moves, whether the session's newest prompt is typed, the kind and the item's shape.
fn desk_plan_facts<'a>(
    conn: &Connection,
    item: &BacklogItem,
    request: &BacklogMove<'a>,
) -> Result<Option<DeskPlanFacts<'a>>, StoreError> {
    let Some(plan) = request.desk_plan else {
        return Ok(None);
    };
    Ok(Some(DeskPlanFacts {
        console_tier: matches!(request.by, Actor::Console | Actor::Desk),
        typed_turn: crate::hooks::newest_prompt_typed(conn, plan.session)?,
        kind: plan.kind,
        kind_listed: plan.kind_listed,
        kind_main_only: plan.kind_main_only,
        is_child: item.parent.is_some(),
        agent_owned: item.draft.owner == BacklogOwner::Agent,
    }))
}

/// How many open children of epic `epic` a live task works on.
fn live_children(conn: &Connection, epic: i64) -> Result<usize, StoreError> {
    let mut live = 0;
    for child in children(conn, epic)? {
        let child = load(conn, child)?;
        if child.draft.status.is_open() && child.task.as_ref().is_some_and(LinkedTask::is_live) {
            live += 1;
        }
    }
    Ok(live)
}

/// The block item `id` had when it was paused, from the newest pause's `backlog-moved` event (`from_blocked_reason`,
/// `from_blocked_note`); `None` when it was not blocked then.
fn block_before_pause(
    conn: &Connection,
    id: i64,
) -> Result<Option<(BlockReason, Option<String>)>, StoreError> {
    let row: Option<(Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT json_extract(data, '$.from_blocked_reason'), json_extract(data, '$.from_blocked_note') FROM events
             WHERE id = (SELECT max(id) FROM events WHERE type = ?1 AND json_valid(data)
                         AND json_extract(data, '$.item') = ?2 AND json_extract(data, '$.blocked_reason') = 'paused')",
            params![EVENT_BACKLOG_MOVED, id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((Some(reason), note)) = row else {
        return Ok(None);
    };
    Ok(Some((reason.parse()?, note)))
}

/// The note a child paused with its epic carries; the unpause of the epic resumes exactly the children that carry it.
fn paused_with_epic(epic: i64) -> String {
    format!("paused with epic #{epic}")
}

/// Whether `task` is the analyzer of `item`: a `backlog-moved` event of kind `analyze` linked it to the item. A P4 epic
/// explorer also records the epic on its task, but its link was a start, never an analyze.
pub(crate) fn is_analyzer(conn: &Connection, item: i64, task: TaskId) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1 AND json_valid(data)
         AND json_extract(data, '$.item') = ?2 AND json_extract(data, '$.kind') = ?3
         AND json_extract(data, '$.task') = ?4)",
        params![
            EVENT_BACKLOG_MOVED,
            item,
            kind_word(MoveKind::Analyze),
            task.0
        ],
        |row| row.get(0),
    )?)
}

/// Whether `item` was ever analyzed: a `backlog-moved` event of kind `analysis` (its analysis block) is logged for it, or it
/// has a parent, whose epic's plan is its analysis. The user's own item (`For you`) counts as analyzed: it is never
/// analyzed, and the user starts it to say they work on it.
pub(crate) fn item_analyzed(conn: &Connection, item: &BacklogItem) -> Result<bool, StoreError> {
    if item.parent.is_some() || item.draft.owner == BacklogOwner::User {
        return Ok(true);
    }
    analysis_logged(conn, item.id)
}

/// Whether a `backlog-moved` event of kind `analysis` is logged for item `id`: it was analyzed, whoever owns it.
pub(crate) fn analysis_logged(conn: &Connection, id: i64) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1 AND json_valid(data)
         AND json_extract(data, '$.item') = ?2 AND json_extract(data, '$.kind') = ?3)",
        params![EVENT_BACKLOG_MOVED, id, kind_word(MoveKind::Analysis)],
        |row| row.get(0),
    )?)
}

/// Whether `item` is blocked by its analysis: blocked, and the newest `backlog-moved` event into a block is of kind
/// `analysis`.
pub(crate) fn analysis_block(conn: &Connection, item: &BacklogItem) -> Result<bool, StoreError> {
    if item.draft.status.block().is_none() || item.draft.status.is_paused() {
        return Ok(false);
    }
    let Some(event) = crate::epics::latest_block_event(conn, item.id)? else {
        return Ok(false);
    };
    let kind: Option<String> = conn.query_row(
        "SELECT json_extract(data, '$.kind') FROM events WHERE id = ?1",
        params![event],
        |row| row.get(0),
    )?;
    Ok(kind.as_deref() == Some(kind_word(MoveKind::Analysis).as_str()))
}

/// Whether the newest `backlog-moved` event into the block of `item` names `task`: the task whose analysis block it is,
/// which the block no longer links. False when the item is not blocked or no task is given.
fn block_made_by(
    conn: &Connection,
    item: &BacklogItem,
    task: Option<TaskId>,
) -> Result<bool, StoreError> {
    let Some(task) = task else {
        return Ok(false);
    };
    if item.draft.status.block().is_none() {
        return Ok(false);
    }
    let Some(event) = crate::epics::latest_block_event(conn, item.id)? else {
        return Ok(false);
    };
    let named: Option<i64> = conn.query_row(
        "SELECT json_extract(data, '$.task') FROM events WHERE id = ?1",
        params![event],
        |row| row.get(0),
    )?;
    Ok(named == Some(task.0))
}

/// The word a `backlog-moved` event's `kind` holds for `kind`.
pub(crate) fn kind_word(kind: MoveKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) fn check(
    conn: &Connection,
    item: &BacklogItem,
    request: &BacklogMove<'_>,
) -> Result<ItemMove, StoreError> {
    check_typed(conn, item, request).map_err(|denied| denied.error)
}

/// A move the guard or a cap refused: the store's error, and the guard's own refusal when the guard refused.
#[derive(Debug)]
pub(crate) struct Denied {
    /// The guard's refusal; `None` for a stage cap, a read error or a write error.
    pub(crate) refusal: Option<MoveRefusal>,
    /// The error [`check`] returns.
    pub(crate) error: StoreError,
}

impl From<StoreError> for Box<Denied> {
    fn from(error: StoreError) -> Self {
        Self::new(Denied {
            refusal: None,
            error,
        })
    }
}

impl From<rusqlite::Error> for Box<Denied> {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::from(error).into()
    }
}

/// [`check`] that keeps the guard's typed refusal.
fn check_typed(
    conn: &Connection,
    item: &BacklogItem,
    request: &BacklogMove<'_>,
) -> Result<ItemMove, Box<Denied>> {
    let waiting = waiting_dependencies(conn, item.id)?;
    let own_task = request
        .actor_task
        .filter(|_| request.actor == BacklogActor::Explorer);
    let children = if item.kind == ItemKind::Epic {
        open_children_except(conn, item.id, own_task)?.len()
    } else {
        0
    };
    let analyzed = item_analyzed(conn, item)?;
    let in_analysis_block = analysis_block(conn, item)?;
    let block_by_actor = request.actor == BacklogActor::Worker
        && in_analysis_block
        && block_made_by(conn, item, request.actor_task)?;
    let in_grilled_epic = match item.parent {
        Some(parent) if request.actor == BacklogActor::Worker && request.via == MoveVia::Grill => {
            let epic = load(conn, parent)?;
            analysis_block(conn, &epic)? && block_made_by(conn, &epic, request.actor_task)?
        }
        Some(_) | None => false,
    };
    let go_default = match request.actor_task {
        Some(task)
            if block_by_actor
                && request.via == MoveVia::Grill
                && matches!(request.target, Target::Unblock | Target::Done) =>
        {
            !matches!(
                crate::grill::picked(conn, task, item.id)?,
                Some(GrillPick::Park | GrillPick::Drop)
            ) && !crate::grill::park_requested(conn, task, item.id)?
        }
        Some(_) | None => false,
    };
    let pausing = matches!(
        request.target,
        Target::Blocked {
            reason: BlockReason::Paused,
            ..
        }
    );
    let live_children = if pausing && item.kind == ItemKind::Epic {
        live_children(conn, item.id)?
    } else {
        0
    };
    let before_pause = match (&item.draft.status, &request.target) {
        (BacklogStatus::Blocked(block), Target::Unblock) if block.reason == BlockReason::Paused => {
            block_before_pause(conn, item.id)?
        }
        _ => None,
    };
    let step = transition(
        Some(&item.draft.status),
        &request.target,
        request.actor,
        &MoveFacts {
            desk_plan: desk_plan_facts(conn, item, request)?,
            live_children,
            before_pause: before_pause
                .as_ref()
                .map(|(reason, note)| (*reason, note.as_deref())),
            ..facts(
                item,
                request,
                &waiting,
                (
                    children,
                    analyzed,
                    in_analysis_block,
                    block_by_actor,
                    in_grilled_epic,
                    go_default,
                ),
            )
        },
    )
    .map_err(|refusal| {
        let reason = if matches!(refusal, MoveRefusal::Dependencies { .. }) {
            format!(
                "it waits on {}: finish them, or remove the dependencies",
                waiting.describe()
            )
        } else {
            refusal.to_string()
        };
        Box::new(Denied {
            error: StoreError::BacklogRefused {
                id: item.id,
                reason,
            },
            refusal: Some(refusal),
        })
    })?;
    check_stage_cap(conn, item, request)?;
    Ok(step)
}

/// Refuses a move that the stage cap it carries holds back.
fn check_stage_cap(
    conn: &Connection,
    item: &BacklogItem,
    request: &BacklogMove<'_>,
) -> Result<(), StoreError> {
    if let (Some(cap), Target::InProgress) = (request.epic_cap, &request.target)
        && let Some(reason) = crate::epics::stage_cap_refusal(conn, item, cap)?
    {
        return Err(refused(item.id, reason));
    }
    Ok(())
}

/// Writes the fields of `plan` that are set; the others stay.
fn write_plan(tx: &Transaction<'_>, id: i64, plan: &ItemPlan) -> Result<(), StoreError> {
    tx.execute(
            &format!(
                "UPDATE backlog_items SET brief = coalesce(?2, brief), task_kind = coalesce(?3, task_kind),
                                          model = coalesce(?4, model), review = coalesce(?5, review),
                                          merge = coalesce(?6, merge), close = coalesce(?7, close),
                                          effort = coalesce(?8, effort), migration = coalesce(?9, migration),
                                          scene = CASE WHEN ?10 IS NULL THEN scene WHEN trim(?10) = '' THEN NULL ELSE trim(?10) END,
                                          keep = CASE WHEN ?12 IS NULL THEN coalesce(?11, keep) ELSE 1 END,
                                          loop_goal = coalesce(?12, loop_goal),
                                          loop_max_cycles = CASE WHEN ?12 IS NULL THEN loop_max_cycles ELSE ?13 END,
                                          loop_metric = CASE WHEN ?12 IS NULL THEN loop_metric ELSE ?14 END,
                                          updated_at = {NOW}
                 WHERE id = ?1"
            ),
            params![
                id,
                plan.brief,
                plan.task_kind,
                plan.model,
                plan.review,
                plan.merge.map(MergeMode::as_str),
                plan.close.map(CloseMode::as_str),
                plan.effort.map(Effort::as_str),
                plan.migration,
                plan.scene.as_deref().map(str::trim),
                plan.keep,
                plan.loop_spec.as_deref().map(LoopSpec::goal),
                plan.loop_spec.as_deref().and_then(LoopSpec::max_cycles).map(NonZeroU32::get),
                plan.loop_spec.as_deref().and_then(LoopSpec::metric),
            ],
        )?;
    Ok(())
}

/// Clears the loop of item `id`, and the `keep` it set unless `keep` asks to hold on to it; an item with no loop is left alone.
fn end_loop(tx: &Transaction<'_>, id: i64, keep: bool) -> Result<(), StoreError> {
    tx.execute(
        &format!(
            "UPDATE backlog_items SET loop_goal = NULL, loop_max_cycles = NULL, loop_metric = NULL,
                                      keep = CASE WHEN ?2 THEN keep ELSE 0 END, updated_at = {NOW}
             WHERE id = ?1 AND loop_goal IS NOT NULL"
        ),
        params![id, keep],
    )?;
    Ok(())
}

/// Writes an allowed move and its `backlog-moved` event, applying the move's link and date effects ([`ItemMove`]); a move that
/// ends the user's go ([`headwork_core::backlog::MoveKind::ends_go`]) of an item with one clears `go_at` with it and says so
/// with `go_cleared: true` in the event.
pub(crate) fn write_move(
    tx: &Transaction<'_>,
    before: &BacklogItem,
    step: &ItemMove,
    request: &BacklogMove<'_>,
) -> Result<BacklogItem, StoreError> {
    write_move_logged(tx, before, step, request).map(|(item, _)| item)
}

/// The role a task gets on an item it is linked to for the first time: `analyzer` for an analyze move, `respawn` for a
/// respawn or relink, `replan` on an epic's replanned child, `respawn` when another task already worked on the item, else
/// `worker`.
fn item_task_role(
    conn: &Connection,
    item: i64,
    task: TaskId,
    kind: Option<MoveKind>,
) -> Result<&'static str, StoreError> {
    match kind {
        Some(MoveKind::Analyze) => return Ok("analyzer"),
        Some(MoveKind::Respawn | MoveKind::Relink) => return Ok("respawn"),
        _ => {}
    }
    let replan: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM epic_replans WHERE child_id = ?1)",
        params![item],
        |row| row.get(0),
    )?;
    if replan {
        return Ok("replan");
    }
    let worked: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM item_tasks WHERE item_id = ?1 AND task_id <> ?2
                        AND role IN ('worker', 'respawn', 'replan'))",
        params![item, task.0],
        |row| row.get(0),
    )?;
    Ok(if worked { "respawn" } else { "worker" })
}

/// Records that `task` worked on `item`, with the role [`item_task_role`] gives; a task already linked to the item keeps its
/// first role.
pub(crate) fn link_item_task(
    conn: &Connection,
    item: i64,
    task: TaskId,
    kind: Option<MoveKind>,
) -> Result<(), StoreError> {
    let role = item_task_role(conn, item, task, kind)?;
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO item_tasks (item_id, task_id, role, linked_at) VALUES (?1, ?2, ?3, {NOW})"
        ),
        params![item, task.0, role],
    )?;
    Ok(())
}

/// As [`write_move`], returning also the id of the move's own `backlog-moved` event.
pub(crate) fn write_move_logged(
    tx: &Transaction<'_>,
    before: &BacklogItem,
    step: &ItemMove,
    request: &BacklogMove<'_>,
) -> Result<(BacklogItem, i64), StoreError> {
    let id = before.id;
    let old_task = before.task.as_ref().map(|task| task.id);
    let task = match step.link {
        LinkEffect::Keep => old_task,
        LinkEffect::Clear => None,
        LinkEffect::Set => request.link.map(|task| task.0),
    };
    let (done_on, done_note) = match step.dates {
        DateEffect::Keep => (before.draft.done_on.clone(), before.draft.done_note.clone()),
        DateEffect::Stamp => (Some(today(tx)?), request.reason.map(str::to_owned)),
        DateEffect::Clear => (None, None),
        DateEffect::Renote => (
            before.draft.done_on.clone(),
            request
                .reason
                .map(str::to_owned)
                .or_else(|| before.draft.done_note.clone()),
        ),
    };
    let (reason, note, before_block) = block_columns(&step.to);
    tx.execute(
        &format!(
            "UPDATE backlog_items SET status = ?2, blocked_reason = ?3, blocked_note = ?4, status_before_block = ?5,
                                      task_id = ?6, done_on = ?7, done_note = ?8, updated_at = {NOW}
             WHERE id = ?1"
        ),
        params![
            id,
            step.to.kind().as_str(),
            reason,
            note,
            before_block,
            task,
            done_on.as_ref().map(BacklogDate::as_str),
            done_note,
        ],
    )?;
    if let Some(task) = task {
        link_item_task(tx, id, TaskId(task), Some(step.kind))?;
    }
    if (before.draft.status.kind() == ItemStatus::Done) != (step.to.kind() == ItemStatus::Done) {
        tx.execute(
            "UPDATE backlog_deps SET installed_at = NULL, merge_commit = NULL, checked_for = NULL, read_failed_at = NULL,
             read_error = NULL WHERE depends_on_id = ?1",
            params![id],
        )?;
    }
    let go_cleared = before.go_at.is_some() && step.kind.ends_go();
    if go_cleared {
        tx.execute(
            "UPDATE backlog_items SET go_at = NULL WHERE id = ?1",
            params![id],
        )?;
    }
    let mut data = serde_json::json!({
        "item": id,
        "from": step.from,
        "to": step.to.kind(),
        "actor": request.actor,
        "reason": request.reason.or_else(|| step.to.block().and_then(|block| block.note.as_deref())),
        "kind": step.kind,
        "blocked_reason": step.to.block().map(|block| block.reason),
        "task": task.or(old_task),
    });
    if go_cleared && let Some(fields) = data.as_object_mut() {
        fields.insert("go_cleared".to_owned(), serde_json::Value::Bool(true));
    }
    let (pausing, unpausing) = mark_pause(&mut data, before, step);
    insert_event(
        tx,
        request.by,
        task.or(old_task).map(TaskId).or(request.actor_task),
        None,
        EVENT_BACKLOG_MOVED,
        &data,
    )?;
    let event = tx.last_insert_rowid();
    if before.kind == ItemKind::Epic && pausing {
        pause_children(tx, id, request)?;
    } else if before.kind == ItemKind::Epic && unpausing {
        unpause_children(tx, id, request)?;
    }
    for dependant in dependants(tx, id)? {
        settle_dependency_block(tx, dependant, request.by)?;
    }
    for child in children(tx, id)? {
        for dependant in dependants(tx, child)? {
            settle_dependency_block(tx, dependant, request.by)?;
        }
    }
    settle_dependency_block(tx, id, request.by)?;
    Ok((load(tx, id)?, event))
}

/// Marks the `backlog-moved` event `data` of a pause or an unpause with `pause: true`, and a pause of a blocked item with
/// the block it lays over (`from_blocked_reason`, `from_blocked_note`), which the unpause puts back. Says whether the move
/// pauses and whether it unpauses.
fn mark_pause(data: &mut serde_json::Value, before: &BacklogItem, step: &ItemMove) -> (bool, bool) {
    let is_paused = |status: &BacklogStatus| {
        status
            .block()
            .is_some_and(|block| block.reason == BlockReason::Paused)
    };
    let pausing = is_paused(&step.to);
    let unpausing = is_paused(&before.draft.status);
    if (pausing || unpausing)
        && let Some(fields) = data.as_object_mut()
    {
        fields.insert("pause".to_owned(), serde_json::Value::Bool(true));
        if pausing && let Some(block) = before.draft.status.block() {
            fields.insert(
                "from_blocked_reason".to_owned(),
                serde_json::json!(block.reason),
            );
            fields.insert(
                "from_blocked_note".to_owned(),
                serde_json::json!(block.note),
            );
        }
    }
    (pausing, unpausing)
}

/// Pauses every open child of the epic `epic` not already paused, by the epic pause's actor, with the note
/// [`paused_with_epic`]. The epic's pause was refused while a live task worked on a child, so each child's pause passes;
/// one that does not fails the whole move.
fn pause_children(
    tx: &Transaction<'_>,
    epic: i64,
    request: &BacklogMove<'_>,
) -> Result<(), StoreError> {
    let note = paused_with_epic(epic);
    for child in children(tx, epic)? {
        let item = load(tx, child)?;
        let already = item
            .draft
            .status
            .block()
            .is_some_and(|block| block.reason == BlockReason::Paused);
        if !item.draft.status.is_open() || already {
            continue;
        }
        let pause = BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Paused,
                note: Some(note.clone()),
            },
            request.actor,
            request.by,
            request.has_project,
        );
        let step = check(tx, &item, &pause)?;
        write_move(tx, &item, &step, &pause)?;
    }
    Ok(())
}

/// Resumes the children the pause of epic `epic` paused (their block is `paused` with the note [`paused_with_epic`]); a
/// child paused on its own stays paused.
fn unpause_children(
    tx: &Transaction<'_>,
    epic: i64,
    request: &BacklogMove<'_>,
) -> Result<(), StoreError> {
    let note = paused_with_epic(epic);
    for child in children(tx, epic)? {
        let item = load(tx, child)?;
        let with_epic = item.draft.status.block().is_some_and(|block| {
            block.reason == BlockReason::Paused && block.note.as_deref() == Some(note.as_str())
        });
        if !with_epic {
            continue;
        }
        let resume = BacklogMove::new(
            Target::Unblock,
            request.actor,
            request.by,
            request.has_project,
        );
        let step = check(tx, &item, &resume)?;
        write_move(tx, &item, &step, &resume)?;
    }
    Ok(())
}

/// Moves a dependant as headwork, in the transaction of the move that caused it; a refusal is logged as
/// `backlog-move-refused` and never fails the move.
fn cascade_move(
    tx: &Transaction<'_>,
    id: i64,
    target: Target,
    by: Actor,
) -> Result<(), StoreError> {
    let item = load(tx, id)?;
    let request = BacklogMove::new(target, BacklogActor::Headwork, by, true);
    match check(tx, &item, &request) {
        Ok(step) => write_move(tx, &item, &step, &request).map(drop),
        Err(error) => insert_event(
            tx,
            by,
            None,
            None,
            EVENT_BACKLOG_MOVE_REFUSED,
            &serde_json::json!({ "item": id, "reason": error.to_string() }),
        ),
    }
}

/// Makes the block of an item match its dependencies, as headwork, in the transaction that changed them: an item in the
/// backlog, or blocked for `depends` or `dep_cancelled`, is blocked `dep_cancelled` while a dependency is cancelled, else
/// blocked `depends` while one is not done, else it goes back to the status it had. Items in progress, done, cancelled or
/// blocked for another reason are left alone. Called after every move of an item (for its dependants and itself), after
/// a dependency is added or removed.
fn settle_dependency_block(tx: &Transaction<'_>, id: i64, by: Actor) -> Result<(), StoreError> {
    let status = load(tx, id)?.draft.status;
    dependency_block(&status, &waiting_dependencies(tx, id)?)
        .map_or(Ok(()), |target| cascade_move(tx, id, target, by))
}

fn dep_event(
    tx: &Transaction<'_>,
    by: Actor,
    task: Option<TaskId>,
    kind: &str,
    item: i64,
    dep: i64,
) -> Result<(), StoreError> {
    insert_event(
        tx,
        by,
        task,
        None,
        kind,
        &serde_json::json!({ "item": item, "depends_on": dep }),
    )
}

const fn refused(id: i64, reason: String) -> StoreError {
    StoreError::BacklogRefused { id, reason }
}

/// Records the user's go on item `id` as headwork, so the item runner starts it once it can.
fn record_analysis_go(tx: &Transaction<'_>, id: i64) -> Result<(), StoreError> {
    tx.execute(
        &format!(
            "UPDATE backlog_items SET go_at = coalesce(go_at, {NOW}), updated_at = {NOW} WHERE id = ?1"
        ),
        params![id],
    )?;
    event(tx, Actor::Hook, None, EVENT_BACKLOG_EDITED, &load(tx, id)?)
}

/// Records "`item` depends on `dep`" after the dependency guard, and blocks an item in the backlog for `depends` while the
/// dependency is not done. An item already blocked keeps its block; an edge that exists is left as it is.
pub(crate) fn add_dependency(
    tx: &Transaction<'_>,
    item: i64,
    dep: i64,
    needs: DepNeeds,
    by: Actor,
    task: Option<TaskId>,
) -> Result<(), StoreError> {
    add_dependency_from(tx, (item, Standing::AsStored), dep, needs, by, task)
}

/// Where the dependency guard takes an item to stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// As the store holds it.
    AsStored,
    /// As an item in the backlog: the one whose analysis is finishing, which does not start before its dependencies are
    /// stored.
    Analyzed,
}

/// The dependency guard on "`from` depends on `to`", `from` taken to stand as `standing` says.
fn check_edge(
    conn: &Connection,
    (from, standing): (&BacklogItem, Standing),
    to: &BacklogItem,
) -> Result<(), StoreError> {
    let (status, returns_to) = match standing {
        Standing::AsStored => (
            from.draft.status.kind(),
            from.draft.status.block().map(|block| block.before),
        ),
        Standing::Analyzed => (ItemStatus::Backlog, None),
    };
    check_dependency(
        &edges(conn)?,
        DepNode {
            id: from.id,
            status,
            returns_to,
        },
        DepNode {
            id: to.id,
            status: to.draft.status.kind(),
            returns_to: to.draft.status.block().map(|block| block.before),
        },
    )
    .map_err(|refusal| refused(from.id, refusal.to_string()))
}

fn add_dependency_from(
    tx: &Transaction<'_>,
    (item, standing): (i64, Standing),
    dep: i64,
    needs: DepNeeds,
    by: Actor,
    task: Option<TaskId>,
) -> Result<(), StoreError> {
    let (from, to) = (load(tx, item)?, load(tx, dep)?);
    if from.deps.contains(&dep) {
        let stored: String = tx.query_row(
            "SELECT needs FROM backlog_deps WHERE item_id = ?1 AND depends_on_id = ?2",
            params![item, dep],
            |row| row.get(0),
        )?;
        if stored.parse::<DepNeeds>()? != needs {
            tx.execute(
                "UPDATE backlog_deps SET needs = ?3, installed_at = NULL WHERE item_id = ?1 AND depends_on_id = ?2",
                params![item, dep, needs.as_str()],
            )?;
            dep_event(tx, by, task, EVENT_BACKLOG_DEPENDED, item, dep)?;
            settle_dependency_block(tx, item, by)?;
        }
        return Ok(());
    }
    check_edge(tx, (&from, standing), &to)?;
    tx.execute(
        &format!(
            "INSERT INTO backlog_deps (item_id, depends_on_id, added_by_task, created_at, needs) VALUES (?1, ?2, ?3, {NOW}, ?4)"
        ),
        params![item, dep, task.map(|task| task.0), needs.as_str()],
    )?;
    dep_event(tx, by, task, EVENT_BACKLOG_DEPENDED, item, dep)?;
    settle_dependency_block(tx, item, by)?;
    Ok(())
}

/// Makes the open items that wait on `from` wait on `to` instead, so closing `from` blocks none of them. An edge the
/// dependency guard refuses (a cycle, an item already started, `to` itself) is only removed. An item that waits on `to`
/// already keeps the stronger need of the two.
fn repoint_dependants(
    tx: &Transaction<'_>,
    (from, to): (i64, i64),
    mover: &BacklogMove<'_>,
) -> Result<(), StoreError> {
    let dependants: Vec<(i64, String)> = tx
        .prepare(
            "SELECT d.item_id, d.needs FROM backlog_deps d JOIN backlog_items t ON t.id = d.item_id
             WHERE d.depends_on_id = ?1 AND t.status IN ('backlog', 'in_progress', 'blocked') ORDER BY d.item_id",
        )?
        .query_map(params![from], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (item, needs) in dependants {
        let needs: DepNeeds = needs.parse()?;
        let weaker = needs == DepNeeds::Merged && load(tx, item)?.deps.contains(&to);
        if !weaker
            && let Err(error) = add_dependency(tx, item, to, needs, mover.by, mover.actor_task)
            && !matches!(error, StoreError::BacklogRefused { .. })
        {
            return Err(error);
        }
        remove_dependency(tx, item, from, mover.by, mover.actor_task)?;
    }
    Ok(())
}

/// Removes "`item` depends on `dep`" and settles the dependency block of the item again.
fn remove_dependency(
    tx: &Transaction<'_>,
    item: i64,
    dep: i64,
    by: Actor,
    task: Option<TaskId>,
) -> Result<(), StoreError> {
    load(tx, item)?;
    load(tx, dep)?;
    let removed = tx.execute(
        "DELETE FROM backlog_deps WHERE item_id = ?1 AND depends_on_id = ?2",
        params![item, dep],
    )?;
    if removed == 0 {
        return Err(refused(item, format!("it does not depend on #{dep}")));
    }
    dep_event(tx, by, task, EVENT_BACKLOG_UNDEPENDED, item, dep)?;
    settle_dependency_block(tx, item, by)?;
    Ok(())
}

fn linked_ids(
    tx: &Transaction<'_>,
    task: TaskId,
    status: ItemStatus,
) -> Result<Vec<i64>, StoreError> {
    Ok(tx
        .prepare("SELECT id FROM backlog_items WHERE task_id = ?1 AND status = ?2 ORDER BY id")?
        .query_map(params![task.0, status.as_str()], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// Moves one item for a task's state through the guard as headwork; a refusal is logged as `backlog-move-refused`.
fn headwork_move(
    tx: &Transaction<'_>,
    task: &Task,
    id: i64,
    request: &BacklogMove<'_>,
) -> Result<(), StoreError> {
    let item = load(tx, id)?;
    match check(tx, &item, request) {
        Ok(step) => write_move(tx, &item, &step, request).map(drop),
        Err(error) => insert_event(
            tx,
            request.by,
            Some(task.id),
            None,
            EVENT_BACKLOG_MOVE_REFUSED,
            &serde_json::json!({ "item": id, "reason": error.to_string() }),
        ),
    }
}

/// Applies what a task's new state means for the items linked to it, inside the transition's transaction.
///
/// Every in-progress item follows the task-end table ([`on_task_end`]): a merged task, or a closed one whose item never
/// saw the merge, finishes it (a merged task keeps the link); a dropped or failed one blocks it as `task_lost`. An epic is
/// never finished by its explorer's end: merged or closed, it stays in progress and its link ends. An item whose analyzer
/// ends ([`is_analyzer`]) follows [`on_analyzer_end`] instead: merged or closed, it is blocked for the user's review. The other
/// linked items follow [`on_linked_end`]: back in review, a done item is in progress again; over, a done item loses its
/// link and gets a note naming every merged pull request, and a blocked one loses its link and keeps its block. A move
/// the guard refuses is logged as `backlog-move-refused` and never fails the transition.
pub(crate) fn task_ended(
    tx: &Transaction<'_>,
    task: &Task,
    to: TaskState,
    actor: Actor,
) -> Result<(), StoreError> {
    if to == TaskState::Closing {
        lift_loop_block(tx, task, actor)?;
    }
    let in_progress = linked_ids(tx, task.id, ItemStatus::InProgress)?;
    let done = linked_ids(tx, task.id, ItemStatus::Done)?;
    let blocked = linked_ids(tx, task.id, ItemStatus::Blocked)?;
    if in_progress.is_empty() && done.is_empty() && blocked.is_empty() {
        return Ok(());
    }
    let merged: Vec<String> = tx
        .prepare("SELECT url FROM prs WHERE task_id = ?1 AND state = 'merged' ORDER BY number")?
        .query_map(params![task.id.0], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let name = task.name.to_string();
    let ended = ended_by(tx, task.id, to)?;
    for id in in_progress {
        if task.keep && to == TaskState::Merged {
            continue;
        }
        let kind = load(tx, id)?.kind;
        let effect = if is_analyzer(tx, id, task.id)? {
            on_analyzer_end(to, &name)
        } else {
            on_task_end(to, TaskOutcome::Done, kind, &merged, &name, ended.by)
        };
        let Some(effect) = effect else {
            continue;
        };
        let effect = match (effect, &ended.blocked_summary) {
            (TaskEndEffect::Lost { note }, Some(summary)) => TaskEndEffect::Lost {
                note: format!("{note}: {summary}"),
            },
            (effect, _) => effect,
        };
        let note = match &effect {
            TaskEndEffect::Finish { note } | TaskEndEffect::Release { note } => Some(note.as_str()),
            TaskEndEffect::Lost { .. }
            | TaskEndEffect::Partial { .. }
            | TaskEndEffect::Analyzed { .. } => None,
        };
        let request = BacklogMove {
            actor_task: Some(task.id),
            ..BacklogMove::new(effect.target(), BacklogActor::Headwork, actor, true)
                .with_reason(note)
                .with_via(effect.via())
        };
        headwork_move(tx, task, id, &request)?;
    }
    for (status, ids) in [(ItemStatus::Done, done), (ItemStatus::Blocked, blocked)] {
        match on_linked_end(to, status, &merged, &name) {
            Some(LinkedEnd::Unfinish) => {
                let request =
                    BacklogMove::new(Target::InProgress, BacklogActor::Headwork, actor, true);
                for id in ids {
                    headwork_move(tx, task, id, &request)?;
                }
            }
            Some(LinkedEnd::Unlink { note }) => {
                let request = BacklogMove::new(Target::Unlink, BacklogActor::Headwork, actor, true)
                    .with_reason(note.as_deref());
                for id in ids {
                    headwork_move(tx, task, id, &request)?;
                }
            }
            None => {}
        }
    }
    Ok(())
}

/// Takes a block that the loop of `task`, now closing, put on its item off, so the item ends with the task.
///
/// Nobody is left to act on the answer, and once the task is closed the unblock would send the item back to the backlog. A move
/// the guard refuses leaves the block, and never fails the end.
fn lift_loop_block(tx: &Transaction<'_>, task: &Task, actor: Actor) -> Result<(), StoreError> {
    match crate::loop_cycles::lift_block_of_released(tx, task.id, actor) {
        Err(StoreError::BacklogRefused { .. }) => Ok(()),
        outcome => outcome,
    }
}

/// How a task that reached `to` ended, and the summary a forced close puts in the block note.
struct TaskEnding {
    by: EndedBy,
    blocked_summary: Option<String>,
}

/// Reads the event log inside the transaction: a task that reached `closed` through a `force-close` into `closing` was closed
/// by the user; it counts as having reported done when its newest report said `done` or it stored a `report` output.
fn ended_by(tx: &Transaction<'_>, task: TaskId, to: TaskState) -> Result<TaskEnding, StoreError> {
    let checked = TaskEnding {
        by: EndedBy::Checked,
        blocked_summary: None,
    };
    if to != TaskState::Closed {
        return Ok(checked);
    }
    let trigger: Option<String> = tx
        .query_row(
            "SELECT json_extract(data, '$.trigger') FROM events
             WHERE task_id = ?1 AND type = ?2 AND json_valid(data) AND json_extract(data, '$.to') = 'closing'
             ORDER BY id DESC LIMIT 1",
            params![task.0, EVENT_TRANSITION],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if trigger.as_deref() != Some("force-close") {
        return Ok(checked);
    }
    let report: Option<(Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT json_extract(data, '$.status'), json_extract(data, '$.summary') FROM events
             WHERE task_id = ?1 AND type = ?2 AND json_valid(data) ORDER BY id DESC LIMIT 1",
            params![task.0, EVENT_REPORT],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let stored: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM item_outputs WHERE task_id = ?1 AND kind = 'report')",
        params![task.0],
        |row| row.get(0),
    )?;
    let (status, summary) = report.unzip();
    let status = status.flatten();
    let blocked_summary = if status.as_deref() == Some("blocked") {
        summary
            .flatten()
            .map(|text| text.replace(['\n', '\r', '[', ']'], " "))
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|text| !text.is_empty())
    } else {
        None
    };
    Ok(TaskEnding {
        by: EndedBy::Forced {
            done_reported: status.as_deref() == Some("done") || stored,
        },
        blocked_summary,
    })
}

/// Adds an item of `shape` inside `tx`, as [`Store::add_backlog_item_shaped`] describes, and logs `backlog-added`.
pub(crate) fn add_shaped(
    tx: &Transaction<'_>,
    draft: &BacklogDraft,
    by: Actor,
    mover: BacklogActor,
    task: Option<TaskId>,
    shape: &ItemShape,
) -> Result<BacklogItem, StoreError> {
    if draft.status != BacklogStatus::Backlog {
        return Err(StoreError::BacklogAddRefused(format!(
            "a new item is added to the backlog, not as {}",
            draft.status.kind()
        )));
    }
    transition(None, &Target::Backlog, mover, &MoveFacts::default())
        .map_err(|refusal| StoreError::BacklogAddRefused(refusal.to_string()))?;
    let kind = shape.kind.unwrap_or(ItemKind::Item);
    let parent = shape
        .parent
        .map(|parent| {
            load(tx, parent).map(|row| ParentFacts {
                id: row.id,
                kind: row.kind,
                parent: row.parent,
            })
        })
        .transpose()?;
    check_parent(kind, parent)
        .map_err(|refusal| StoreError::BacklogAddRefused(refusal.to_string()))?;
    let id = insert(tx, draft, kind, shape.parent, &shape.plan)?;
    for dep in &shape.after {
        add_dependency(tx, id, *dep, DepNeeds::Merged, by, task)?;
    }
    for dep in &shape.installed {
        add_dependency(tx, id, *dep, DepNeeds::Installed, by, task)?;
    }
    let item = load(tx, id)?;
    event(tx, by, task, EVENT_BACKLOG_ADDED, &item)?;
    Ok(item)
}

/// Refuses a project change that would leave an item's task in the old project: a new project is refused for an item with a live
/// task (its task keeps the old project).
fn check_project_move(current: &BacklogItem, edit: &BacklogEdit) -> Result<(), StoreError> {
    let id = current.id;
    let project = edit
        .project
        .as_deref()
        .map_or(current.draft.project.as_str(), str::trim);
    let moves = project != current.draft.project;
    if moves && let Some(linked) = current.task.as_ref().filter(|task| task.is_live()) {
        return Err(refused(
            id,
            format!(
                "its task {} runs in project {}: finish or drop the task before moving the item",
                linked.name, current.draft.project
            ),
        ));
    }
    Ok(())
}

/// Moves `current` into epic `parent` (or out of its epic) after the guards, moves the `epic_id` of its task along when that
/// names the epic it leaves (an explorer's; a part's task has none), and logs [`EVENT_BACKLOG_REPARENTED`].
///
/// Refused: an item that would be its own epic or breaks the parent rules.
pub(crate) fn reparent(
    tx: &Transaction<'_>,
    current: &BacklogItem,
    parent: Option<i64>,
    by: Actor,
) -> Result<(), StoreError> {
    let id = current.id;
    if current.parent == parent {
        return Ok(());
    }
    if let Some(epic) = parent {
        if epic == id {
            return Err(refused(id, "an item cannot be its own epic".to_owned()));
        }
        let facts = load(tx, epic).map(|row| ParentFacts {
            id: row.id,
            kind: row.kind,
            parent: row.parent,
        })?;
        check_parent(current.kind, Some(facts))
            .map_err(|refusal| refused(id, refusal.to_string()))?;
    }
    tx.execute(
        &format!("UPDATE backlog_items SET parent_id = ?2, updated_at = {NOW} WHERE id = ?1"),
        params![id, parent],
    )?;
    if let (Some(linked), Some(old_epic)) = (&current.task, current.parent) {
        tx.execute(
            &format!(
                "UPDATE tasks SET epic_id = ?3, updated_at = {NOW} WHERE id = ?1 AND epic_id = ?2"
            ),
            params![linked.id, old_epic, parent],
        )?;
    }
    insert_event(
        tx,
        by,
        None,
        None,
        EVENT_BACKLOG_REPARENTED,
        &serde_json::json!({ "item": id, "from": current.parent, "to": parent }),
    )?;
    Ok(())
}

impl Store {
    /// The done dependencies of item `id` it still waits for because they are not installed yet.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn uninstalled_backlog_dependencies(&self, id: i64) -> Result<Vec<i64>, StoreError> {
        uninstalled_dependencies(&self.conn, id)
    }

    /// Today's date on this machine's clock, the day an item is added or done.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn backlog_today(&self) -> Result<BacklogDate, StoreError> {
        today(&self.conn)
    }

    /// One item.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, or a read error.
    pub fn backlog_item(&self, id: i64) -> Result<BacklogItem, StoreError> {
        load(&self.conn, id)
    }

    /// When the row of item `id` was last written.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read error.
    pub fn backlog_updated_at(&self, id: i64) -> Result<String, StoreError> {
        self.conn
            .query_row(
                "SELECT updated_at FROM backlog_items WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::UnknownBacklogItem(id))
    }

    /// The items linked to a task, in export order, whatever their status.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn backlog_items_of_task(&self, task: TaskId) -> Result<Vec<BacklogItem>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id
             WHERE t.task_id = ?1 ORDER BY t.position, t.id"
        ))?;
        let rows = statement.query_map(params![task.0], RawBacklogItem::read)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?.into_backlog_item(&self.conn)?);
        }
        Ok(items)
    }

    /// Links `part` to every item its lead `lead` works on or worked on, as a worker, so the part's reports and outputs are
    /// stored on those items; returns the ids linked.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn link_part_to_lead_items(
        &self,
        part: TaskId,
        lead: TaskId,
    ) -> Result<Vec<i64>, StoreError> {
        let items = crate::outputs::task_items_in(&self.conn, lead.0)?;
        let mut linked = Vec::new();
        for item in items.live.iter().chain(&items.past) {
            self.conn.execute(
                &format!(
                    "INSERT OR IGNORE INTO item_tasks (item_id, task_id, role, linked_at) VALUES (?1, ?2, 'worker', {NOW})"
                ),
                params![item, part.0],
            )?;
            linked.push(*item);
        }
        Ok(linked)
    }

    /// Records that a task's `done` said it did not finish the work, and blocks each in-progress item linked to it as
    /// `partial` ([`on_task_end`] with [`TaskOutcome::Partial`]); the note is the worker's, cut to one line. An item
    /// already done (its pull request merged first) stays done, and an epic is never blocked by its explorer's outcome.
    /// Logs `task-outcome`; returns the ids blocked.
    ///
    /// # Errors
    ///
    /// Returns a read or write error; a move the guard refuses is logged as `backlog-move-refused` and does not fail.
    pub fn record_partial_outcome(
        &mut self,
        task: &Task,
        session: &str,
        note: Option<&str>,
        actor: Actor,
    ) -> Result<Vec<i64>, StoreError> {
        let tx = self.conn.transaction()?;
        let mut blocked = Vec::new();
        for id in linked_ids(&tx, task.id, ItemStatus::InProgress)? {
            if load(&tx, id)?.kind != ItemKind::Epic {
                blocked.push(id);
            }
        }
        let name = task.name.to_string();
        let effect = on_task_end(
            TaskState::Closed,
            TaskOutcome::Partial,
            ItemKind::Item,
            &[],
            &name,
            EndedBy::Checked,
        );
        if let Some(TaskEndEffect::Partial { note: head }) = effect {
            let said = note
                .map(|note| note.replace(['\n', '\r', '[', ']'], " "))
                .map(|note| note.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|note| !note.is_empty());
            let text = said.map_or_else(|| head.clone(), |said| format!("{head}: {said}"));
            let request = BacklogMove::new(
                TaskEndEffect::Partial { note: text }.target(),
                BacklogActor::Headwork,
                actor,
                true,
            );
            for id in &blocked {
                headwork_move(&tx, task, *id, &request)?;
            }
        }
        insert_event(
            &tx,
            actor,
            Some(task.id),
            Some(session),
            EVENT_TASK_OUTCOME,
            &serde_json::json!({ "outcome": TaskOutcome::Partial.as_str(), "note": note, "items": blocked }),
        )?;
        tx.commit()?;
        Ok(blocked)
    }

    /// The items that match, in export order.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn backlog_items(&self, filter: &BacklogFilter) -> Result<Vec<BacklogItem>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id
             WHERE (?1 IS NULL OR t.project = ?1) AND (?2 IS NULL OR t.owner = ?2) AND (?3 IS NULL OR t.parent_id = ?3)
               AND (?4 = 0 OR t.go_at IS NOT NULL)
             ORDER BY t.position, t.id"
        ))?;
        let rows = statement.query_map(
            params![
                filter.project,
                filter.owner.map(BacklogOwner::as_str),
                filter.epic,
                filter.go
            ],
            RawBacklogItem::read,
        )?;
        let mut items = Vec::new();
        for row in rows {
            let item = row?.into_backlog_item(&self.conn)?;
            if filter.statuses.is_empty() || filter.statuses.contains(&item.draft.status.kind()) {
                items.push(item);
            }
        }
        Ok(items)
    }

    /// Adds an item last and logs `backlog-added`; `actor` moves it as [`BacklogActor::from_actor`] says, never as an
    /// explorer.
    ///
    /// # Errors
    ///
    /// As [`Store::add_backlog_item_for`].
    pub fn add_backlog_item(
        &mut self,
        draft: &BacklogDraft,
        actor: Actor,
    ) -> Result<BacklogItem, StoreError> {
        self.add_backlog_item_for(draft, actor, BacklogActor::from_actor(actor, false), None)
    }

    /// Adds an item last, in the backlog, and logs `backlog-added` by `by` for `task`, the exploration that added it.
    ///
    /// The add passes the status guard as `mover` (`transition(None, backlog, ...)`): a worker is refused, an explorer
    /// adds. The draft's status must be `backlog`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogAddRefused`] when the draft's status is not `backlog` or the guard refuses the add,
    /// [`StoreError::InvalidBacklogItem`] when a field cannot be written to the file, or the SQLite error.
    pub fn add_backlog_item_for(
        &mut self,
        draft: &BacklogDraft,
        by: Actor,
        mover: BacklogActor,
        task: Option<TaskId>,
    ) -> Result<BacklogItem, StoreError> {
        self.add_backlog_item_shaped(draft, by, mover, task, &ItemShape::default())
    }

    /// As [`Store::add_backlog_item_for`], for an item of `shape`: an epic or an item, the epic it belongs to
    /// ([`check_parent`]) and the items it waits for (each through [`check_dependency`], so the item starts blocked for
    /// `depends` while one is not done). Nothing is written when any part is refused.
    ///
    /// # Errors
    ///
    /// As [`Store::add_backlog_item_for`], and [`StoreError::BacklogRefused`] naming a dependency the guards refuse.
    pub fn add_backlog_item_shaped(
        &mut self,
        draft: &BacklogDraft,
        by: Actor,
        mover: BacklogActor,
        task: Option<TaskId>,
        shape: &ItemShape,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self.conn.transaction()?;
        let item = add_shaped(&tx, draft, by, mover, task, shape)?;
        tx.commit()?;
        Ok(item)
    }

    /// Adds a proposal of a lead or a part in one immediate transaction: the agent item (as
    /// [`Store::add_backlog_item_shaped`] adds it, with its title and a note line naming the proposing task and its item)
    /// and the [`EVENT_ITEM_PROPOSED`] event. An item with an open `after` or `installed` dependency is
    /// blocked `depends`, and the analysis runner takes it once they are done; one with none it may take at once. The
    /// proposing task is not linked to it. Everything is logged by `proposal.by` and moved as [`BacklogActor::User`].
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogAddRefused`] when the guard refuses the add, [`StoreError::InvalidBacklogItem`] for
    /// a bad title or field, or a write error; nothing is written then.
    pub fn propose_backlog_item(
        &mut self,
        proposal: &Proposal<'_>,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = proposal.task;
        let whose = proposal
            .lead_item
            .map_or_else(String::new, |id| format!(" (item #{id})"));
        let mut draft = proposal.draft.clone();
        draft
            .notes
            .push(format!("{PROPOSED_BY}{}{whose}", task.name));
        let added = add_shaped(
            &tx,
            &draft,
            proposal.by,
            BacklogActor::User,
            Some(task.id),
            proposal.shape,
        )?;
        if let Some(title) = proposal.title {
            let title = check_title(title).map_err(StoreError::InvalidBacklogItem)?;
            tx.execute(
                &format!("UPDATE backlog_items SET title = ?2, updated_at = {NOW} WHERE id = ?1"),
                params![added.id, title],
            )?;
        }
        insert_event(
            &tx,
            proposal.by,
            Some(task.id),
            None,
            EVENT_ITEM_PROPOSED,
            &serde_json::json!({
                "item": added.id,
                "task": task.name.to_string(),
                "lead_item": proposal.lead_item,
                "project": added.draft.project,
            }),
        )?;
        let item = load(&tx, added.id)?;
        tx.commit()?;
        Ok(item)
    }

    /// The `count` of the newest `backlog-picked` event of `task` and the number of `backlog-added` events it logged
    /// after that event; `(0, 0)` when it has no pick.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn backlog_pick_counts(&self, task: TaskId) -> Result<(u64, u64), StoreError> {
        let picked: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id, data FROM events WHERE task_id = ?1 AND type = ?2 ORDER BY id DESC LIMIT 1",
                params![task.0, EVENT_BACKLOG_PICKED],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((id, data)) = picked else {
            return Ok((0, 0));
        };
        let count = serde_json::from_str::<serde_json::Value>(&data)?
            .get("count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let added: i64 = self.conn.query_row(
            "SELECT count(*) FROM events WHERE task_id = ?1 AND type = ?2 AND id > ?3
               AND COALESCE(json_extract(data, '$.kind'), 'item') != 'epic'",
            params![task.0, EVENT_BACKLOG_ADDED, id],
            |row| row.get(0),
        )?;
        Ok((count, u64::try_from(added).unwrap_or(0)))
    }

    /// Whether `task` has a `backlog-picked` event newer than its newest `proposals-decided` one: the user answered a
    /// `Backlog` ask after the last reply to a proposals round, so that answer wins over the round.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn picked_since_proposals_decided(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = ?2
               AND id > COALESCE((SELECT MAX(id) FROM events WHERE task_id = ?1 AND type = ?3), 0))",
            params![task.0, EVENT_BACKLOG_PICKED, EVENT_PROPOSALS_DECIDED],
            |row| row.get(0),
        )?)
    }

    /// How many events of type `kind` the task logged.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_event_count(&self, task: TaskId, kind: &str) -> Result<u64, StoreError> {
        event_count(&self.conn, task, kind)
    }

    /// The epic `task` added after its newest `backlog-picked` event: the one epic an exploration may create for the items
    /// the user picked. `None` when it added none since that pick.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn explorer_epic(&self, task: TaskId) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT json_extract(data, '$.id') FROM events
                 WHERE task_id = ?1 AND type = ?2 AND json_extract(data, '$.kind') = 'epic'
                   AND id > COALESCE((SELECT MAX(id) FROM events WHERE task_id = ?1 AND type = ?3), 0)
                 ORDER BY id DESC LIMIT 1",
                params![task.0, EVENT_BACKLOG_ADDED, EVENT_BACKLOG_PICKED],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The newest epic `task` added, however many `Backlog` answers came after it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn newest_explorer_epic(&self, task: TaskId) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT json_extract(data, '$.id') FROM events
                 WHERE task_id = ?1 AND type = ?2 AND json_extract(data, '$.kind') = 'epic'
                 ORDER BY id DESC LIMIT 1",
                params![task.0, EVENT_BACKLOG_ADDED],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Moves an item's status through the guard ([`transition`]) and logs `backlog-moved` in the same transaction.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] with the guard's reason when the move is not allowed,
    /// [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn move_backlog_item(
        &mut self,
        id: i64,
        request: &BacklogMove<'_>,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = load(&tx, id)?;
        let step = check(&tx, &before, request)?;
        let item = write_move(&tx, &before, &step, request)?;
        tx.commit()?;
        Ok(item)
    }

    /// Stores the plan the user made with the desk or a console for item `id` and sets the go, in one transaction: the
    /// plan (brief, kind and flags), the move of kind `analysis` that stands in for the analysis (`via desk_plan`, the item
    /// stays in the backlog) and `go_at`. The guard decides ([`MoveVia::DeskPlan`]); nothing is written when it refuses.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] with the guard's reason, or when the plan has no brief,
    /// [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn plan_at_desk(
        &mut self,
        id: i64,
        desk: &DeskPlan<'_>,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = plan_in(&tx, id, desk).map_err(|denied| denied.error)?;
        tx.commit()?;
        Ok(item)
    }

    /// Adds an item and plans it with the go ([`Store::plan_at_desk`]) in one immediate transaction, so no reader sees the
    /// item without its plan. A plan with no brief gets the one a Start now makes from the item (`item_brief`). When the guard
    /// refuses the go for a reason that makes the item an idea (an epic, a user's item, a main-only or unlisted kind, a turn
    /// the user did not type), the transaction is rolled back and the item is added as a plain idea with `shape` as its
    /// plan; the reason is returned with it.
    ///
    /// # Errors
    ///
    /// [`StoreError::BacklogRefused`] when the guard refuses the go for another reason, [`StoreError::InvalidBacklogItem`]
    /// for a bad title, [`StoreError::BacklogAddRefused`] when the add is refused, or a write error; nothing is written then.
    pub fn add_planned_backlog_item(
        &mut self,
        added: &PlannedAdd<'_>,
    ) -> Result<PlannedItem, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut unblocked = added.shape.clone();
        let after = std::mem::take(&mut unblocked.after);
        let installed = std::mem::take(&mut unblocked.installed);
        let item = add_titled(
            &tx,
            &PlannedAdd {
                shape: &unblocked,
                ..*added
            },
        )?;
        let made = ItemPlan {
            brief: Some(item_brief(&ItemBrief {
                id: item.id,
                text: &item.draft.text,
                notes: &item.draft.notes,
                project: &item.draft.project,
                analysis: None,
                analysis_output: None,
            })),
            ..added.desk.plan.clone()
        };
        let desk = &if added.desk.plan.brief.is_some() {
            added.desk
        } else {
            DeskPlan {
                plan: &made,
                ..added.desk
            }
        };
        match plan_in(&tx, item.id, desk) {
            Ok(planned) => {
                for dep in after {
                    add_dependency(&tx, planned.id, dep, DepNeeds::Merged, added.desk.by, None)?;
                }
                for dep in installed {
                    add_dependency(
                        &tx,
                        planned.id,
                        dep,
                        DepNeeds::Installed,
                        added.desk.by,
                        None,
                    )?;
                }
                let item = load(&tx, planned.id)?;
                tx.commit()?;
                Ok(PlannedItem {
                    item,
                    idea_because: None,
                })
            }
            Err(denied)
                if denied.refusal.as_ref().is_some_and(leaves_an_idea)
                    && matches!(denied.error, StoreError::BacklogRefused { .. }) =>
            {
                let StoreError::BacklogRefused { reason, .. } = denied.error else {
                    return Err(denied.error);
                };
                drop(tx);
                let tx = self
                    .conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                let item = add_titled(&tx, added)?;
                tx.commit()?;
                Ok(PlannedItem {
                    item,
                    idea_because: Some(reason),
                })
            }
            Err(denied) => Err(denied.error),
        }
    }

    /// Refuses, writing nothing, each of `deps` the analyzed item `id` cannot wait for: itself, an unknown or cancelled
    /// item, or one that closes a cycle.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] with the dependency guard reason, [`StoreError::UnknownBacklogItem`], or a
    /// read error.
    pub fn check_analysis_dependencies(&self, id: i64, deps: &[i64]) -> Result<(), StoreError> {
        let from = load(&self.conn, id)?;
        for dep in deps {
            let to = load(&self.conn, *dep)?;
            check_edge(&self.conn, (&from, Standing::Analyzed), &to)?;
        }
        Ok(())
    }

    /// Finishes the analysis of item `id` in one transaction, nothing moving when one move is refused
    /// (`docs/backlog.md`, section 15, "The grill"): first the analysis block and the dependencies of `waits_for`, then each
    /// child of the item that [`drop_cancels_child`] takes is cancelled by `cancel_children`, then the follow-up move. A Go
    /// ([`AnalysisGo`]) of an item a dependency holds takes the move `held` instead, once the guard allows `then` too, and
    /// records the go, as it does under a dispatch pause, where it makes no move. Everything it returns is read inside the
    /// transaction.
    ///
    /// # Errors
    ///
    /// As [`Store::move_backlog_item`].
    pub fn finish_analysis(
        &mut self,
        id: i64,
        finish: &AnalysisFinish<'_>,
    ) -> Result<FinishedAnalysis, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = load(&tx, id)?;
        let step = check(&tx, &before, &finish.block)?;
        let mut item = write_move(&tx, &before, &step, &finish.block)?;
        for &(dep, needs) in finish.waits_for {
            add_dependency_from(
                &tx,
                (id, Standing::Analyzed),
                dep,
                needs,
                finish.block.by,
                finish.block.actor_task,
            )?;
        }
        let waiting = waiting_dependencies(&tx, id)?;
        let mut cancelled = Vec::new();
        let mut kept_open = Vec::new();
        if let Some(request) = &finish.cancel_children {
            for child in children(&tx, id)? {
                let before = load(&tx, child)?;
                let live = before.task.as_ref().is_some_and(LinkedTask::is_live);
                if drop_cancels_child(&before.draft.status, live) {
                    let step = check(&tx, &before, request)?;
                    cancelled.push(write_move(&tx, &before, &step, request)?);
                } else if before.draft.status.is_open() {
                    kept_open.push(child);
                }
            }
        }
        if let Some(closing) = finish.closing {
            if let Closing::Duplicate(other) = closing {
                repoint_dependants(&tx, (id, *other), &finish.block)?;
            }
            insert_event(
                &tx,
                finish.block.by,
                finish.block.actor_task,
                None,
                EVENT_ANALYSIS_CLOSED,
                &serde_json::json!({ "item": id, "why": closing.why() }),
            )?;
        }
        let held = finish.go.as_ref().filter(|_| waiting.any());
        let paused = finish.go.as_ref().is_some_and(|go| go.paused);
        if let Some(request) = &finish.then
            && (held.is_some() || !paused)
        {
            let step = check(&tx, &item, request)?;
            match held {
                Some(go) => {
                    let step = check(&tx, &item, &go.held)?;
                    item = write_move(&tx, &item, &step, &go.held)?;
                }
                None => item = write_move(&tx, &item, &step, request)?,
            }
        }
        if held.is_some() || paused {
            record_analysis_go(&tx, id)?;
            item = load(&tx, id)?;
        }
        tx.commit()?;
        Ok(FinishedAnalysis {
            item,
            cancelled,
            kept_open,
            waiting,
        })
    }

    /// Finishes epic `epic` for its explorer (`request`, a move to done by the explorer with `actor_task`), and in the same
    /// transaction every open child linked to that task, the re-plan explorer's own child, to done by headwork with the
    /// note `child_note`: so a finished epic never keeps an open child its explorer's later end could block.
    ///
    /// # Errors
    ///
    /// As [`Store::move_backlog_item`]; nothing moves when one move is refused.
    pub fn finish_epic_with_own_child(
        &mut self,
        epic: i64,
        request: &BacklogMove<'_>,
        child_note: &str,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self.conn.transaction()?;
        if let Some(own) = request.actor_task {
            let own_children: Vec<i64> = tx
                .prepare(
                    "SELECT id FROM backlog_items WHERE parent_id = ?1 AND task_id = ?2
                     AND status IN ('backlog', 'in_progress', 'blocked') ORDER BY id",
                )?
                .query_map(params![epic, own.0], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            let done = BacklogMove {
                actor_task: Some(own),
                ..BacklogMove::new(Target::Done, BacklogActor::Headwork, request.by, true)
                    .with_reason(Some(child_note))
            };
            for id in own_children {
                let child = load(&tx, id)?;
                let step = check(&tx, &child, &done)?;
                write_move(&tx, &child, &step, &done)?;
            }
        }
        let before = load(&tx, epic)?;
        let step = check(&tx, &before, request)?;
        let item = write_move(&tx, &before, &step, request)?;
        tx.commit()?;
        Ok(item)
    }

    /// Makes `item` depend on `dep` and logs `backlog-depended`; an item in the backlog is blocked for `depends` in the same
    /// transaction while `dep` is not done.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] with the dependency guard reason, [`StoreError::UnknownBacklogItem`], or a
    /// write error.
    pub fn add_backlog_dependency(
        &mut self,
        item: i64,
        dep: i64,
        by: Actor,
        task: Option<TaskId>,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self.conn.transaction()?;
        add_dependency(&tx, item, dep, DepNeeds::Merged, by, task)?;
        let item = load(&tx, item)?;
        tx.commit()?;
        Ok(item)
    }

    /// As [`Store::add_backlog_dependency`] for each of `deps`, in one transaction: when one is refused nothing changes.
    ///
    /// # Errors
    ///
    /// As [`Store::add_backlog_dependency`].
    pub fn add_backlog_dependencies(
        &mut self,
        item: i64,
        deps: &[i64],
        by: Actor,
        task: Option<TaskId>,
    ) -> Result<BacklogItem, StoreError> {
        self.add_backlog_dependencies_needing(item, deps, DepNeeds::Merged, by, task)
    }

    /// As [`Store::add_backlog_dependencies`], each edge waiting for `needs`. An edge that exists with another need takes the
    /// new one and loses its install mark.
    ///
    /// # Errors
    ///
    /// As [`Store::add_backlog_dependency`].
    pub fn add_backlog_dependencies_needing(
        &mut self,
        item: i64,
        deps: &[i64],
        needs: DepNeeds,
        by: Actor,
        task: Option<TaskId>,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self.conn.transaction()?;
        for dep in deps {
            add_dependency(&tx, item, *dep, needs, by, task)?;
        }
        let item = load(&tx, item)?;
        tx.commit()?;
        Ok(item)
    }

    /// The done items that an edge waiting for the install holds back, with their project, each once, in ascending order: the
    /// ones whose merge commits [`Store::mark_dependency_installed`] is waiting to be told are installed.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn installs_pending(&self) -> Result<Vec<PendingInstall>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT t.id, t.project, max(d.merge_commit), max(d.checked_for), max(d.read_error),
                        max(d.read_failed_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-10 minutes')), group_concat(d.item_id)
                 FROM backlog_deps d JOIN backlog_items t ON t.id = d.depends_on_id
                 WHERE d.needs = 'installed' AND d.installed_at IS NULL AND t.status = 'done' GROUP BY t.id ORDER BY t.id",
            )?
            .query_map([], |row| {
                let mut waiting: Vec<i64> = row
                    .get::<_, String>(6)?
                    .split(',')
                    .filter_map(|id| id.parse().ok())
                    .collect();
                waiting.sort_unstable();
                Ok(PendingInstall {
                    item: row.get(0)?,
                    project: row.get(1)?,
                    merge_commits: row
                        .get::<_, Option<String>>(2)?
                        .map(|commits| commits.lines().map(str::to_owned).collect())
                        .unwrap_or_default(),
                    checked_for: row.get(3)?,
                    recent_error: row
                        .get::<_, Option<bool>>(5)?
                        .unwrap_or(false)
                        .then(|| row.get::<_, Option<String>>(4))
                        .transpose()?
                        .flatten(),
                    waiting,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The URLs of the merged pull requests in `repo` (compared without regard to case) of the tasks that worked on item
    /// `item` (analyzers and reviewers excluded), by number; one recorded by two tasks is listed once.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn merged_pr_urls(&self, item: i64, repo: &str) -> Result<Vec<String>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT min(p.url) FROM item_tasks t JOIN prs p ON p.task_id = t.task_id
                 WHERE t.item_id = ?1 AND t.role IN ('worker', 'respawn', 'replan') AND p.state = 'merged'
                   AND lower(p.repo) = lower(?2)
                 GROUP BY p.number ORDER BY p.number",
            )?
            .query_map(params![item, repo], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Records what was read for item `dep`: its merge commits when known, and the installed commit they were found not all to
    /// be in, so the tick checks it again only when the installed commit changes.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn note_install_check(
        &mut self,
        dep: i64,
        merge_commits: Option<&[String]>,
        checked_for: Option<&str>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE backlog_deps SET merge_commit = coalesce(?2, merge_commit), checked_for = ?3, read_failed_at = NULL,
             read_error = NULL WHERE depends_on_id = ?1 AND needs = 'installed' AND installed_at IS NULL",
            params![dep, merge_commits.map(|commits| commits.join("\n")), checked_for],
        )?;
        Ok(())
    }

    /// Records that reading the install fact of item `dep` failed with `error`, so the tick tries again only after a pause.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn note_install_failure(&mut self, dep: i64, error: &str) -> Result<(), StoreError> {
        self.conn.execute(
            &format!(
                "UPDATE backlog_deps SET read_failed_at = {NOW}, read_error = ?2
                 WHERE depends_on_id = ?1 AND needs = 'installed' AND installed_at IS NULL"
            ),
            params![dep, error],
        )?;
        Ok(())
    }

    /// Records that the installed headwork contains the merge of item `dep`: its edges waiting for the install are met, and the
    /// dependency block of each dependent is settled in the same transaction. Returns the dependents.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn mark_dependency_installed(
        &mut self,
        dep: i64,
        by: Actor,
    ) -> Result<Vec<i64>, StoreError> {
        let tx = self.conn.transaction()?;
        let dependants: Vec<i64> = tx
            .prepare(
                "SELECT item_id FROM backlog_deps WHERE depends_on_id = ?1 AND needs = 'installed' AND installed_at IS NULL
                 ORDER BY item_id",
            )?
            .query_map(params![dep], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        tx.execute(
            &format!(
                "UPDATE backlog_deps SET installed_at = {NOW} WHERE depends_on_id = ?1 AND needs = 'installed' AND installed_at IS NULL"
            ),
            params![dep],
        )?;
        for dependant in &dependants {
            settle_dependency_block(&tx, *dependant, by)?;
        }
        tx.commit()?;
        Ok(dependants)
    }

    /// Removes the dependency and logs `backlog-undepended`; the dependency block of the item is settled again in the same
    /// transaction: lifted when nothing is left to wait for, else `depends` or `dep_cancelled` for what still waits.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] when `item` does not depend on `dep`, [`StoreError::UnknownBacklogItem`], or
    /// a write error.
    pub fn remove_backlog_dependency(
        &mut self,
        item: i64,
        dep: i64,
        by: Actor,
        task: Option<TaskId>,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self.conn.transaction()?;
        remove_dependency(&tx, item, dep, by, task)?;
        let item = load(&tx, item)?;
        tx.commit()?;
        Ok(item)
    }

    /// Relates two items: adds the note lines of `relation` to each (one a note already holds is left as it is) and logs
    /// `backlog-edited` for each item that changed, in one transaction. Returns both items, `item` first.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] when `item` and `other` are one item,
    /// [`StoreError::UnknownBacklogItem`] when either is missing, or a write error.
    pub fn relate_backlog_items(
        &mut self,
        item: i64,
        other: i64,
        relation: Relation,
        by: Actor,
    ) -> Result<(BacklogItem, BacklogItem), StoreError> {
        if item == other {
            return Err(refused(
                item,
                "an item cannot be related to itself".to_owned(),
            ));
        }
        let tx = self.conn.transaction()?;
        let (first, second) = relation.notes(item, other);
        for (id, line) in [(item, first), (other, second)] {
            let current = load(&tx, id)?;
            let Some(notes) = with_relation_note(&current.draft.notes, &line) else {
                continue;
            };
            tx.execute(
                &format!("UPDATE backlog_items SET notes = ?2, updated_at = {NOW} WHERE id = ?1"),
                params![
                    id,
                    notes.join(
                        "
"
                    )
                ],
            )?;
            event(&tx, by, None, EVENT_BACKLOG_EDITED, &load(&tx, id)?)?;
        }
        let items = (load(&tx, item)?, load(&tx, other)?);
        tx.commit()?;
        Ok(items)
    }

    /// Whether the guard would allow a move, without making it.
    ///
    /// # Errors
    ///
    /// As [`Store::move_backlog_item`], and nothing is written.
    pub fn check_backlog_move(&self, id: i64, request: &BacklogMove<'_>) -> Result<(), StoreError> {
        check(&self.conn, &load(&self.conn, id)?, request).map(drop)
    }

    /// Changes an item and logs `backlog-edited`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, or a write error.
    pub fn edit_backlog_item(
        &mut self,
        id: i64,
        edit: &BacklogEdit,
        actor: Actor,
    ) -> Result<BacklogItem, StoreError> {
        self.edit_backlog_item_for(id, edit, actor, None)
    }

    /// As [`Store::edit_backlog_item`], logged with `task`: the explorer that changed its epic's child.
    ///
    /// # Errors
    ///
    /// As [`Store::edit_backlog_item`].
    pub fn edit_backlog_item_for(
        &mut self,
        id: i64,
        edit: &BacklogEdit,
        actor: Actor,
        task: Option<TaskId>,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self.conn.transaction()?;
        let current = load(&tx, id)?;
        check_project_move(&current, edit)?;
        if let Some(parent) = edit.parent {
            reparent(&tx, &current, parent, actor)?;
        }
        let mut item = current.draft;
        if let Some(text) = &edit.text {
            text.clone_into(&mut item.text);
        }
        if let Some(project) = &edit.project {
            project.trim().clone_into(&mut item.project);
        }
        if let Some(section) = &edit.section {
            item.section.clone_from(section);
        }
        if let Some(owner) = edit.owner {
            item.owner = owner;
        }
        if let Some(date) = &edit.not_before {
            item.not_before.clone_from(date);
        }
        if let Some(date) = &edit.due {
            item.due.clone_from(date);
        }
        if let Some(date) = &edit.added {
            item.added = Some(date.clone());
        }
        if let Some(line) = &edit.append {
            item.notes.push(line.clone());
        }
        item.validate().map_err(StoreError::InvalidBacklogItem)?;
        let notes = (!item.notes.is_empty()).then(|| item.notes.join("\n"));
        tx.execute(
            &format!(
                "UPDATE backlog_items SET text = ?2, project = ?3, section = ?4, owner = ?5, not_before = ?6, due = ?7, notes = ?8,
                                  added = ?9, updated_at = {NOW}
                 WHERE id = ?1"
            ),
            params![
                id,
                item.text,
                item.project,
                item.section,
                item.owner.as_str(),
                item.not_before.as_ref().map(BacklogDate::as_str),
                item.due.as_ref().map(BacklogDate::as_str),
                notes,
                item.added.as_ref().map(BacklogDate::as_str),
            ],
        )?;
        if let Some(title) = &edit.title {
            let title = check_title(title).map_err(StoreError::InvalidBacklogItem)?;
            tx.execute(
                &format!("UPDATE backlog_items SET title = ?2, updated_at = {NOW} WHERE id = ?1"),
                params![id, title],
            )?;
        }
        if edit.plan.loop_spec.is_some() {
            return Err(refused(
                id,
                "an edit names its loop in `loop_change`, not in the plan".to_owned(),
            ));
        }
        write_plan(&tx, id, &edit.plan)?;
        match &edit.loop_change {
            LoopChange::Stay => {}
            LoopChange::Off => end_loop(&tx, id, edit.plan.keep == Some(true))?,
            LoopChange::Set(spec) => {
                let plan = ItemPlan {
                    loop_spec: Some(Box::new(spec.clone())),
                    ..ItemPlan::default()
                };
                write_plan(&tx, id, &plan)?;
            }
        }
        if let Some(go) = edit.go {
            tx.execute(
                &format!(
                    "UPDATE backlog_items SET go_at = CASE WHEN ?2 THEN coalesce(go_at, {NOW}) END, updated_at = {NOW} WHERE id = ?1"
                ),
                params![id, go],
            )?;
        }
        let item = load(&tx, id)?;
        event(&tx, actor, task, EVENT_BACKLOG_EDITED, &item)?;
        tx.commit()?;
        Ok(item)
    }

    /// Puts item `id` right before item `before`, or last when `before` is `None`, in the order the export, the board and
    /// the runners follow (`position`, then id), and logs [`EVENT_BACKLOG_ORDERED`]. The positions of the items it passes
    /// move by one; the others stay.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when `id` or `before` is missing, [`StoreError::BacklogRefused`] when they
    /// are one item, or a write error.
    pub fn order_backlog_item(
        &mut self,
        id: i64,
        before: Option<i64>,
        by: Actor,
    ) -> Result<BacklogItem, StoreError> {
        if before == Some(id) {
            return Err(refused(
                id,
                "an item cannot be put before itself".to_owned(),
            ));
        }
        let tx = self.conn.transaction()?;
        load(&tx, id)?;
        if let Some(before) = before {
            load(&tx, before)?;
        }
        let mut statement =
            tx.prepare("SELECT id, position FROM backlog_items ORDER BY position, id")?;
        let rows =
            statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?;
        let mut order = Vec::new();
        for row in rows {
            order.push(row?);
        }
        drop(statement);
        let at = order.iter().position(|(item, _)| *item == id).unwrap_or(0);
        let (moved, _) = order.remove(at);
        let to = before
            .and_then(|before| order.iter().position(|(item, _)| *item == before))
            .unwrap_or(order.len());
        order.insert(to, (moved, 0));
        for ((item, old), position) in order.iter().zip(1_i64..) {
            if *item == moved || *old != position {
                tx.execute(
                    "UPDATE backlog_items SET position = ?2 WHERE id = ?1",
                    params![item, position],
                )?;
            }
        }
        let item = load(&tx, id)?;
        event(&tx, by, None, EVENT_BACKLOG_ORDERED, &item)?;
        tx.commit()?;
        Ok(item)
    }

    /// The brief, task kind, model, review level, merge mode, close mode, effort, migration flag, scene, `keep` and loop stored
    /// for an item.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, [`StoreError::BadLoopSpec`] or
    /// [`StoreError::OutOfRange`] when the stored loop does not read back, or a read error.
    pub fn backlog_plan(&self, id: i64) -> Result<ItemPlan, StoreError> {
        let (plan, goal, max_cycles, metric) = self
            .conn
            .query_row(
                "SELECT brief, task_kind, model, review, merge, close, effort, migration, scene, keep, loop_goal, loop_max_cycles,
                        loop_metric FROM backlog_items WHERE id = ?1",
                params![id],
                |row| {
                    let plan = ItemPlan {
                        brief: row.get(0)?,
                        task_kind: row.get(1)?,
                        model: row.get(2)?,
                        review: row.get(3)?,
                        merge: parsed_column(row, 4)?,
                        close: parsed_column(row, 5)?,
                        effort: parsed_column(row, 6)?,
                        migration: row.get::<_, bool>(7)?.then_some(true),
                        scene: row.get(8)?,
                        keep: row.get::<_, bool>(9)?.then_some(true),
                        loop_spec: None,
                    };
                    Ok((plan, row.get(10)?, row.get(11)?, row.get(12)?))
                },
            )
            .optional()?
            .ok_or(StoreError::UnknownBacklogItem(id))?;
        Ok(ItemPlan {
            loop_spec: crate::loop_spec::from_columns(goal, max_cycles, metric)?.map(Box::new),
            ..plan
        })
    }

    /// How many times headwork respawned an item.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, or a read error.
    pub fn backlog_respawns(&self, id: i64) -> Result<u32, StoreError> {
        self.conn
            .query_row(
                "SELECT respawns FROM backlog_items WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::UnknownBacklogItem(id))
    }

    /// Counts a respawn of an item as started: adds one to its respawns and logs `backlog-respawned` with the old and the new
    /// task, in one transaction. Returns the new count.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, or a write error.
    pub fn count_respawn(
        &mut self,
        id: i64,
        old_task: Option<TaskId>,
        task: TaskId,
        actor: Actor,
    ) -> Result<u32, StoreError> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE backlog_items SET respawns = respawns + 1 WHERE id = ?1",
            params![id],
        )?;
        if changed == 0 {
            return Err(StoreError::UnknownBacklogItem(id));
        }
        let count: u32 = tx.query_row(
            "SELECT respawns FROM backlog_items WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        link_item_task(&tx, id, task, Some(MoveKind::Respawn))?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_BACKLOG_RESPAWNED,
            &serde_json::json!({ "item": id, "old_task": old_task.map(|old| old.0), "task": task.0 }),
        )?;
        tx.commit()?;
        Ok(count)
    }

    /// The id of the newest event written before `at` (a stored timestamp such as a park's `started_at`), 0 when there is
    /// none; the mark [`Store::items_lost_since`] takes.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn event_mark_before(&self, at: &str) -> Result<i64, StoreError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM events WHERE at < ?1",
            params![at],
            |row| row.get(0),
        )?)
    }

    /// Whether `task` was ever dropped: a `drop` transition to `dropped` is logged, and stays whatever the task became
    /// after (closing, closed).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_was_dropped(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = ?2 AND json_valid(data)
             AND json_extract(data, '$.to') = 'dropped')",
            params![task.0, EVENT_TRANSITION],
            |row| row.get(0),
        )?)
    }

    /// The task item `item`'s newest move into a block names: for an item blocked `task_lost` or `partial`, the task it lost,
    /// whose link the block cleared.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn blocked_task(&self, item: i64) -> Result<Option<TaskId>, StoreError> {
        let sql = format!(
            "SELECT json_extract(e.data, '$.task') FROM events e WHERE e.id = {}",
            newest_block_move("?2")
        );
        let task: Option<i64> = self
            .conn
            .query_row(&sql, params![EVENT_BACKLOG_MOVED, item], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(task.map(TaskId))
    }

    /// The items blocked `task_lost` now whose newest move into a block was logged after event `mark`, with the task each
    /// lost, in id order.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn items_lost_since(&self, mark: i64) -> Result<Vec<LostItem>, StoreError> {
        let newest = newest_block_move("i.id");
        let mut statement = self.conn.prepare(&format!(
            "SELECT i.id, (SELECT json_extract(e.data, '$.task') FROM events e WHERE e.id = {newest}), {newest}
             FROM backlog_items i WHERE i.status = 'blocked' AND i.blocked_reason = 'task_lost' ORDER BY i.id",
        ))?;
        let rows = statement.query_map(params![EVENT_BACKLOG_MOVED], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })?;
        let mut lost = Vec::new();
        for row in rows {
            let (item, old_task, event) = row?;
            if event.is_some_and(|event| event > mark) {
                lost.push(LostItem {
                    item,
                    old_task: old_task.map(TaskId),
                });
            }
        }
        Ok(lost)
    }

    /// The open children of an epic (backlog, in progress, blocked), in export order.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn backlog_open_children(&self, epic: i64) -> Result<Vec<i64>, StoreError> {
        open_children(&self.conn, epic)
    }

    /// The open children of an epic that block `own_task`'s `plan_finish`: every open child but the ones linked to that
    /// task (a re-plan explorer's own child), in export order.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn backlog_open_children_except(
        &self,
        epic: i64,
        own_task: TaskId,
    ) -> Result<Vec<i64>, StoreError> {
        open_children_except(&self.conn, epic, Some(own_task))
    }

    /// Records that `task` was spun up to explore epic `epic` (`docs/backlog.md`, section 12), or to analyze item `epic`
    /// (section 15), and logs `task-epic`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] when `epic` is an epic's child (not an epic, and never analyzed on its own),
    /// [`StoreError::UnknownBacklogItem`] when there is no such item, or a write error.
    pub fn set_task_epic(
        &mut self,
        task: TaskId,
        epic: i64,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        set_epic_in(&tx, task, epic, actor)?;
        tx.commit()?;
        Ok(())
    }

    /// Whether `task` is the analyzer of `item`: a move of kind `analyze` linked it (`docs/backlog.md`, section 15).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn is_analyzer(&self, item: i64, task: TaskId) -> Result<bool, StoreError> {
        is_analyzer(&self.conn, item, task)
    }

    /// The newest task a move of kind `analyze` linked to `item`: its analyzer, running or over.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analyzer_task(&self, item: i64) -> Result<Option<TaskId>, StoreError> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT json_extract(data, '$.task') FROM events WHERE type = ?1 AND json_valid(data)
                 AND json_extract(data, '$.item') = ?2 AND json_extract(data, '$.kind') = ?3
                 AND json_extract(data, '$.task') IS NOT NULL ORDER BY id DESC LIMIT 1",
                params![EVENT_BACKLOG_MOVED, item, kind_word(MoveKind::Analyze)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.map(TaskId))
    }

    /// Whether `item` was ever analyzed (a move of kind `analysis` is logged for it), belongs to an epic, or is the user's
    /// own.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, or a read error.
    pub fn item_analyzed(&self, item: i64) -> Result<bool, StoreError> {
        item_analyzed(&self.conn, &load(&self.conn, item)?)
    }

    /// Whether an analysis of `item` was logged (a move of kind `analysis`), unlike [`Self::item_analyzed`], which also
    /// holds for an epic's child and the user's own item.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analysis_logged(&self, item: i64) -> Result<bool, StoreError> {
        analysis_logged(&self.conn, item)
    }

    /// Whether `item` is blocked now by an analysis: blocked, and the newest `backlog-moved` event into a block is of kind
    /// `analysis`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, or a read error.
    pub fn analysis_blocked(&self, item: i64) -> Result<bool, StoreError> {
        analysis_block(&self.conn, &load(&self.conn, item)?)
    }

    /// When `item` entered its pause block: the time of the newest `backlog-moved` event that blocked it `paused` or
    /// `dep_paused`, `None` when none is logged.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn paused_since(&self, item: i64) -> Result<Option<String>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT at FROM events WHERE id = (SELECT max(id) FROM events WHERE type = ?1 AND json_valid(data)
                 AND json_extract(data, '$.item') = ?2 AND json_extract(data, '$.to') = 'blocked'
                 AND json_extract(data, '$.blocked_reason') IN ('paused', 'dep_paused'))",
            params![EVENT_BACKLOG_MOVED, item],
            |row| row.get(0),
        ).optional()?)
    }

    /// Whether `task` analyzes an item that is still under analysis: an item linked to it is `in_progress` and `task` is
    /// its analyzer ([`Self::is_analyzer`]). The lifecycle guard `analysis-unfinished` refuses its `done` while it holds.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analysis_unfinished(&self, task: TaskId) -> Result<bool, StoreError> {
        let linked: Vec<i64> = self
            .conn
            .prepare("SELECT id FROM backlog_items WHERE task_id = ?1 AND status = ?2 ORDER BY id")?
            .query_map(params![task.0, ItemStatus::InProgress.as_str()], |row| {
                row.get(0)
            })?
            .collect::<Result<_, _>>()?;
        for item in linked {
            if is_analyzer(&self.conn, item, task)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Makes item `id` an epic for its analyzer `actor_task` ([`check_make_epic`]: a plain item with no parent, in
    /// progress, and `actor_task` its analyzer) and logs `backlog-kind`, in one transaction. Never back.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] with the guard's reason, [`StoreError::UnknownBacklogItem`] when there is no
    /// such item, or a read or write error.
    pub fn make_epic(
        &mut self,
        id: i64,
        actor_task: TaskId,
        by: Actor,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self.conn.transaction()?;
        let item = load(&tx, id)?;
        check_make_epic(&MakeEpicFacts {
            kind: item.kind,
            has_parent: item.parent.is_some(),
            status: item.draft.status.kind(),
            actor_is_analyzer: is_analyzer(&tx, id, actor_task)?,
        })
        .map_err(|refusal| refused(id, refusal.to_string()))?;
        tx.execute(
            &format!("UPDATE backlog_items SET kind = ?2, updated_at = {NOW} WHERE id = ?1"),
            params![id, ItemKind::Epic.as_str()],
        )?;
        insert_event(
            &tx,
            by,
            Some(actor_task),
            None,
            EVENT_BACKLOG_KIND,
            &serde_json::json!({
                "item": id,
                "from": ItemKind::Item.as_str(),
                "to": ItemKind::Epic.as_str(),
                "task": actor_task.0,
            }),
        )?;
        let item = load(&tx, id)?;
        tx.commit()?;
        Ok(item)
    }
}

/// Records the item a task explores inside `tx`, as [`Store::set_task_epic`] describes.
pub(crate) fn set_epic_in(
    tx: &Transaction<'_>,
    task: TaskId,
    epic: i64,
    actor: Actor,
) -> Result<(), StoreError> {
    if let Some(parent) = load(tx, epic)?.parent {
        return Err(refused(
            epic,
            format!("it is not an epic: it belongs to epic #{parent}, whose plan it is part of"),
        ));
    }
    tx.execute(
        &format!("UPDATE tasks SET epic_id = ?2, updated_at = {NOW} WHERE id = ?1"),
        params![task.0, epic],
    )?;
    insert_event(
        tx,
        actor,
        Some(task),
        None,
        EVENT_TASK_EPIC,
        &serde_json::json!({ "epic": epic }),
    )
}

fn event_count(conn: &Connection, task: TaskId, kind: &str) -> Result<u64, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM events WHERE task_id = ?1 AND type = ?2",
        params![task.0, kind],
        |row| row.get(0),
    )?;
    u64::try_from(count)
        .map_err(|_| StoreError::BacklogAddRefused(format!("a negative event count {count}")))
}
