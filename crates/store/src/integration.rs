//! The epic integration branch in the store (`docs/decisions/2026-11-29-epic-integration-branch.md`): each epic's branch
//! with its integration child and its one store migration (`epic_branches`), each part's base (`task_bases`), whether a
//! dependency's code is done, the early claim of a child and the review findings that hold the final merge.

use std::collections::BTreeSet;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogStatus, Block, BlockReason, ChildDep, DepNode,
    GateRun, ItemKind, ItemStatus, LinkedTask, MoveVia, ReturnTo, Target, check_dependency,
    gate_passed,
};
use headwork_core::{Actor, EXPLORE_KIND, TaskState};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::backlog::{
    BacklogMove, EVENT_BACKLOG_MOVED, EVENT_BACKLOG_REPARENTED, ItemPlan, ItemShape,
    add_dependency, add_shaped, check, edges, load, open_children, open_children_except, reparent,
    write_move,
};
use crate::epics::EpicClaim;
use crate::queries::insert_event;
use crate::{NOW, Store, StoreError, TaskId};

/// The event of a part whose base moved to the epic branch because the dependency it started on early is done (`task`,
/// `epic`, `from`, `to`): it is due a rebase onto `origin/<epic branch>`.
pub const EVENT_EPIC_REBASE_DUE: &str = "epic-rebase-due";

/// The event `headwork gate run` logs when it gives its slot back, with the command's `exit`, under the task that ran it.
pub const EVENT_GATE_RELEASED: &str = "gate-released";

/// What [`Store::integrate_epic_now`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegratedNow {
    /// The integration child: the one the epic had, not started, or one added to the epic.
    pub integration: BacklogItem,
    /// Whether `integration` is the epic's own child from before, kept as it was.
    pub reused: bool,
    /// The follow-up epic the open children moved to; `None` when none was open.
    pub follow_up: Option<BacklogItem>,
    /// The children that moved, in order.
    pub moved: Vec<i64>,
}

/// An epic's integration branch (`epic_branches`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpicBranch {
    /// The epic.
    pub epic: i64,
    /// Its project.
    pub project: String,
    /// The branch, `epic-<id>-<words>`.
    pub branch: String,
    /// The integration child, once added.
    pub integration_item: Option<i64>,
    /// The child that holds the epic's one store migration, once one adds it.
    pub migration_item: Option<i64>,
    /// When it was recorded, UTC.
    pub created_at: String,
}

/// A part's base (`task_bases`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskBase {
    /// The part's task.
    pub task: TaskId,
    /// Its epic.
    pub epic: i64,
    /// The branch it starts from and its pull request is reviewed against: the epic branch, or the branch of the
    /// dependency it started on early.
    pub base_branch: String,
    /// The dependency it started on early while its base is that dependency's branch; `None` once the base is the epic
    /// branch.
    pub dep_item: Option<i64>,
    /// Whether its branch adds a store migration against its base.
    pub adds_migration: bool,
    /// The base the last rebase notice named.
    pub notified_base: Option<String>,
    /// When it was recorded, UTC.
    pub created_at: String,
}

/// A live part of an integration epic, as the tick's `epics` stage reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationPart {
    /// The part's task.
    pub task: TaskId,
    /// `<project>-<slug>`.
    pub name: String,
    /// Its epic.
    pub epic: i64,
    /// Its base branch.
    pub base_branch: String,
    /// The dependency it started on early, while it still bases on it.
    pub dep_item: Option<i64>,
    /// That dependency's status.
    pub dep_status: Option<ItemStatus>,
    /// Whether its branch adds a store migration against its base.
    pub adds_migration: bool,
    /// The base the last rebase notice named.
    pub notified_base: Option<String>,
    /// Its worktree folder, while one is recorded.
    pub worktree: Option<String>,
    /// Its worktree's branch.
    pub branch: Option<String>,
}

const EPIC_BRANCH_COLUMNS: &str =
    "epic_id, project, branch, integration_item, migration_item, created_at";

const TASK_BASE_COLUMNS: &str =
    "task_id, epic_id, base_branch, dep_item, adds_migration, notified_base, created_at";

fn epic_branch_row(row: &Row<'_>) -> rusqlite::Result<EpicBranch> {
    Ok(EpicBranch {
        epic: row.get(0)?,
        project: row.get(1)?,
        branch: row.get(2)?,
        integration_item: row.get(3)?,
        migration_item: row.get(4)?,
        created_at: row.get(5)?,
    })
}

fn task_base_row(row: &Row<'_>) -> rusqlite::Result<TaskBase> {
    Ok(TaskBase {
        task: TaskId(row.get(0)?),
        epic: row.get(1)?,
        base_branch: row.get(2)?,
        dep_item: row.get(3)?,
        adds_migration: row.get(4)?,
        notified_base: row.get(5)?,
        created_at: row.get(6)?,
    })
}

pub(crate) fn read_epic_branch(
    conn: &Connection,
    epic: i64,
) -> Result<Option<EpicBranch>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {EPIC_BRANCH_COLUMNS} FROM epic_branches WHERE epic_id = ?1"),
            params![epic],
            epic_branch_row,
        )
        .optional()?)
}

fn read_task_base(conn: &Connection, task: TaskId) -> Result<Option<TaskBase>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {TASK_BASE_COLUMNS} FROM task_bases WHERE task_id = ?1"),
            params![task.0],
            task_base_row,
        )
        .optional()?)
}

/// The branch of dependency `dep` when its code is done and the item is not: in progress, its live linked task in review
/// with an open pull request recorded, and its gate runs passed (`headwork_core::backlog::gate_passed`). The branch
/// is the task's newest worktree that is not removed.
pub(crate) fn code_done_branch(
    conn: &Connection,
    dep: &BacklogItem,
) -> Result<Option<String>, StoreError> {
    if dep.draft.status != BacklogStatus::InProgress {
        return Ok(None);
    }
    let Some(task) = dep
        .task
        .as_ref()
        .filter(|task| task.is_live() && task.state == TaskState::InReview)
    else {
        return Ok(None);
    };
    let open_pr: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM prs WHERE task_id = ?1 AND state = 'open')",
        params![task.id],
        |row| row.get(0),
    )?;
    if !open_pr {
        return Ok(None);
    }
    let runs: Vec<GateRun> = conn
        .prepare(
            "SELECT json_extract(data, '$.command'), json_extract(data, '$.exit') FROM events
             WHERE task_id = ?1 AND type = ?2 ORDER BY id",
        )?
        .query_map(params![task.id, EVENT_GATE_RELEASED], |row| {
            Ok(GateRun {
                command: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                exit: row.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    if !gate_passed(&runs) {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT branch FROM worktrees WHERE task_id = ?1 AND state <> 'removed' ORDER BY id DESC LIMIT 1",
            params![task.id],
            |row| row.get(0),
        )
        .optional()?)
}

/// Whether the code of `dep` is on the default branch once it is done: it is not a child of an epic that has an integration
/// branch and is not done itself, whose parts reach the default branch with the epic's integration child only.
fn on_default_branch(conn: &Connection, dep: &BacklogItem) -> Result<bool, StoreError> {
    let Some(epic) = dep.parent else {
        return Ok(true);
    };
    if read_epic_branch(conn, epic)?.is_none() {
        return Ok(true);
    }
    Ok(load(conn, epic)?.draft.status == BacklogStatus::Done)
}

/// Whether the code of the done item `dep` can never reach the default branch: it is a child of an epic that has an
/// integration branch and was cancelled, so the integration child never merges it. A dependant treats it as cancelled.
pub(crate) fn lost_with_its_epic(conn: &Connection, dep: &BacklogItem) -> Result<bool, StoreError> {
    if dep.draft.status != BacklogStatus::Done {
        return Ok(false);
    }
    let Some(epic) = dep.parent else {
        return Ok(false);
    };
    if read_epic_branch(conn, epic)?.is_none() {
        return Ok(false);
    }
    Ok(load(conn, epic)?.draft.status == BacklogStatus::Cancelled)
}

/// The dependencies of `item`, each with whether it is done and its code-done branch.
pub(crate) fn child_deps(
    conn: &Connection,
    item: &BacklogItem,
) -> Result<Vec<ChildDep>, StoreError> {
    item.deps
        .iter()
        .map(|&id| {
            let dep = load(conn, id)?;
            let done = dep.draft.status == BacklogStatus::Done;
            Ok(ChildDep {
                item: id,
                done,
                in_epic: item.parent.is_some() && dep.parent == item.parent,
                on_default: on_default_branch(conn, &dep)?,
                code_done: if done {
                    None
                } else {
                    code_done_branch(conn, &dep)?
                },
            })
        })
        .collect()
}

fn require_branch(conn: &Connection, epic: i64) -> Result<EpicBranch, StoreError> {
    read_epic_branch(conn, epic)?.ok_or(StoreError::NoEpicBranch(epic))
}

impl Store {
    /// Whether a child of epic `epic` that is not `explore` was ever started in it: a task is linked to it now, or was
    /// linked to it since it joined the epic (a [`EVENT_BACKLOG_MOVED`] event of the child that names a task, newer than
    /// its last [`EVENT_BACKLOG_REPARENTED`]), so a child that was cancelled or lost its task since still counts; a
    /// user-owned child marked done with no task does not, nor a child whose task ran while it was in another epic.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn epic_started_part(&self, epic: i64) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM backlog_items child WHERE child.parent_id = ?1
               AND COALESCE(child.task_kind, '') != ?2
               AND (child.task_id IS NOT NULL
                    OR EXISTS (SELECT 1 FROM events WHERE type = ?3
                               AND json_extract(data, '$.item') = child.id
                               AND json_extract(data, '$.task') IS NOT NULL
                               AND id > COALESCE((SELECT max(id) FROM events WHERE type = ?4
                                                  AND json_extract(data, '$.item') = child.id), 0))))",
            params![epic, EXPLORE_KIND, EVENT_BACKLOG_MOVED, EVENT_BACKLOG_REPARENTED],
            |row| row.get(0),
        )?)
    }

    /// Whether epic `epic` opted in to an integration branch (`backlog_items.integration`). A non-epic reads `false`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn epic_integration(&self, epic: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT integration FROM backlog_items WHERE id = ?1 AND kind = ?2",
                params![epic, ItemKind::Epic.as_str()],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Sets whether epic `epic` runs on an integration branch. The mode is fixed at the first part start: a change is
    /// refused once the epic has a branch or a started part, and for an item that is not an epic. Setting the value the
    /// epic already has is not a change.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, [`StoreError::BacklogRefused`] with the
    /// guard's reason, or a read or write error.
    pub fn set_epic_integration(&mut self, epic: i64, on: bool) -> Result<(), StoreError> {
        let kind: Option<String> = self
            .conn
            .query_row(
                "SELECT kind FROM backlog_items WHERE id = ?1",
                params![epic],
                |row| row.get(0),
            )
            .optional()?;
        let Some(kind) = kind else {
            return Err(StoreError::UnknownBacklogItem(epic));
        };
        let refuse = |reason: &str| StoreError::BacklogRefused {
            id: epic,
            reason: reason.to_owned(),
        };
        if kind != ItemKind::Epic.as_str() {
            return Err(refuse(
                "only an epic has an integration branch setting; this item is not an epic",
            ));
        }
        if self.epic_integration(epic)? == on {
            return Ok(());
        }
        if read_epic_branch(&self.conn, epic)?.is_some() {
            return Err(refuse(
                "the epic already has its integration branch: the mode is fixed at the first part start",
            ));
        }
        if self.epic_started_part(epic)? {
            return Err(refuse(
                "a part of the epic already started: the mode is fixed at the first part start",
            ));
        }
        self.conn.execute(
            &format!("UPDATE backlog_items SET integration = ?2, updated_at = {NOW} WHERE id = ?1"),
            params![epic, on],
        )?;
        Ok(())
    }

    /// Epic `epic`'s integration branch, when one is recorded.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn epic_branch(&self, epic: i64) -> Result<Option<EpicBranch>, StoreError> {
        read_epic_branch(&self.conn, epic)
    }

    /// Records `branch` as epic `epic`'s integration branch in `project`, and returns the row; when the epic has one
    /// already, that row is returned unchanged.
    ///
    /// # Errors
    ///
    /// Returns a write error, such as a branch another epic already records.
    pub fn record_epic_branch(
        &mut self,
        epic: i64,
        project: &str,
        branch: &str,
    ) -> Result<EpicBranch, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(found) = read_epic_branch(&tx, epic)? {
            return Ok(found);
        }
        tx.execute(
            &format!("INSERT INTO epic_branches (epic_id, project, branch, created_at) VALUES (?1, ?2, ?3, {NOW})"),
            params![epic, project, branch],
        )?;
        let row = require_branch(&tx, epic)?;
        tx.commit()?;
        Ok(row)
    }

    /// Records `item` as epic `epic`'s integration child.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NoEpicBranch`] when the epic has no branch, or a write error.
    pub fn set_integration_item(&mut self, epic: i64, item: i64) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE epic_branches SET integration_item = ?2 WHERE epic_id = ?1",
            params![epic, item],
        )?;
        if changed == 0 {
            return Err(StoreError::NoEpicBranch(epic));
        }
        Ok(())
    }

    /// Gives epic `epic`'s one store migration to child `item` unless a child holds it already, and returns the holder:
    /// `item` when it took it or held it, else the other child.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NoEpicBranch`] when the epic has no branch, or a write error.
    pub fn claim_epic_migration(&mut self, epic: i64, item: i64) -> Result<i64, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE epic_branches SET migration_item = ?2 WHERE epic_id = ?1 AND migration_item IS NULL",
            params![epic, item],
        )?;
        let holder = require_branch(&tx, epic)?.migration_item.unwrap_or(item);
        tx.commit()?;
        Ok(holder)
    }

    /// Whether task `task` is the one linked to an epic's integration child.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn is_integration_task(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM epic_branches e JOIN backlog_items b ON b.id = e.integration_item
                            WHERE b.task_id = ?1)",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// The epics whose migration slot a done item or one blocked `partial` holds, with the epic branch to read: the
    /// `(epic, branch, project)` rows
    /// [`Store::release_epic_migrations`] needs a verdict on.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn done_migration_holders(&self) -> Result<Vec<(i64, String, String)>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT e.epic_id, e.branch, e.project FROM epic_branches e
                 JOIN backlog_items b ON b.id = e.migration_item
                 WHERE b.status = 'done' OR (b.status = 'blocked' AND b.blocked_reason = 'partial') ORDER BY e.epic_id",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_, _>>()?)
    }

    /// Frees the epic migration slot of every epic whose holder no longer needs it, and returns the `(epic, holder)` pairs
    /// freed: the holder item is cancelled, or blocked `task_lost` with no live task, or it is done or blocked `partial` (its
    /// migration may have merged into the epic branch) and its epic is in `branch_clear` (the epic branch itself adds no
    /// migration against the default branch, so none is in flight). A holder that is not done keeps the slot while it runs,
    /// even when its branch adds nothing at the moment, and a done or partial holder keeps it until its migration is gone
    /// from the epic branch's diff.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn release_epic_migrations(
        &mut self,
        branch_clear: &BTreeSet<i64>,
    ) -> Result<Vec<(i64, i64)>, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let held: Vec<(i64, i64)> = tx
            .prepare(
                "SELECT epic_id, migration_item FROM epic_branches WHERE migration_item IS NOT NULL ORDER BY epic_id",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut freed = Vec::new();
        for (epic, holder) in held {
            let item = load(&tx, holder)?;
            let merged_may_be_on_branch = item
                .draft
                .status
                .block()
                .is_some_and(|block| block.reason == BlockReason::Partial);
            let lost = item
                .draft
                .status
                .block()
                .is_some_and(|block| block.reason == BlockReason::TaskLost)
                && !item.task.as_ref().is_some_and(LinkedTask::is_live);
            let release = match item.draft.status.kind() {
                ItemStatus::Cancelled => true,
                ItemStatus::Done => branch_clear.contains(&epic),
                ItemStatus::Blocked if merged_may_be_on_branch => branch_clear.contains(&epic),
                ItemStatus::Backlog | ItemStatus::InProgress | ItemStatus::Blocked => lost,
            };
            if release {
                tx.execute(
                    "UPDATE epic_branches SET migration_item = NULL WHERE epic_id = ?1",
                    params![epic],
                )?;
                freed.push((epic, holder));
            }
        }
        tx.commit()?;
        Ok(freed)
    }

    /// Task `task`'s base, when it is a part of an integration epic.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_base(&self, task: TaskId) -> Result<Option<TaskBase>, StoreError> {
        read_task_base(&self.conn, task)
    }

    /// Records task `task` as a part of epic `epic` starting from `base_branch`; `dep_item` is the dependency it starts on
    /// early, whose branch `base_branch` then is. A row the task has already is replaced, its migration flag and notice
    /// cleared.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_task_base(
        &mut self,
        task: TaskId,
        epic: i64,
        base_branch: &str,
        dep_item: Option<i64>,
    ) -> Result<TaskBase, StoreError> {
        self.conn.execute(
            &format!(
                "INSERT INTO task_bases (task_id, epic_id, base_branch, dep_item, created_at) VALUES (?1, ?2, ?3, ?4, {NOW})
                 ON CONFLICT(task_id) DO UPDATE SET epic_id = excluded.epic_id, base_branch = excluded.base_branch,
                     dep_item = excluded.dep_item, adds_migration = 0, notified_base = NULL"
            ),
            params![task.0, epic, base_branch, dep_item],
        )?;
        read_task_base(&self.conn, task)?.ok_or(StoreError::NoTaskBase(task.0))
    }

    /// Moves task `task`'s base to its epic's branch and ends its early start (`dep_item` cleared), logging
    /// [`EVENT_EPIC_REBASE_DUE`] with the old and new base, in one immediate transaction. Returns whether anything changed:
    /// a base already on the epic branch stays as it is.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NoTaskBase`] for a task with no base, [`StoreError::NoEpicBranch`] when its epic has no
    /// branch, or a write error.
    pub fn move_base_to_epic(&mut self, task: TaskId, by: Actor) -> Result<bool, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let base = read_task_base(&tx, task)?.ok_or(StoreError::NoTaskBase(task.0))?;
        let epic = require_branch(&tx, base.epic)?;
        if base.base_branch == epic.branch && base.dep_item.is_none() {
            return Ok(false);
        }
        tx.execute(
            "UPDATE task_bases SET base_branch = ?2, dep_item = NULL WHERE task_id = ?1",
            params![task.0, epic.branch],
        )?;
        insert_event(
            &tx,
            by,
            Some(task),
            None,
            EVENT_EPIC_REBASE_DUE,
            &serde_json::json!({
                "task": task.0,
                "epic": base.epic,
                "from": base.base_branch,
                "to": epic.branch,
            }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Records whether task `task`'s branch adds a store migration against its base.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NoTaskBase`] for a task with no base, or a write error.
    pub fn set_adds_migration(&mut self, task: TaskId, adds: bool) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE task_bases SET adds_migration = ?2 WHERE task_id = ?1",
            params![task.0, adds],
        )?;
        if changed == 0 {
            return Err(StoreError::NoTaskBase(task.0));
        }
        Ok(())
    }

    /// Records that task `task` was told to rebase onto `base`, so the notice is sent once per base.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NoTaskBase`] for a task with no base, or a write error.
    pub fn mark_rebase_notified(&mut self, task: TaskId, base: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE task_bases SET notified_base = ?2 WHERE task_id = ?1",
            params![task.0, base],
        )?;
        if changed == 0 {
            return Err(StoreError::NoTaskBase(task.0));
        }
        Ok(())
    }

    /// How many important review findings are unresolved (`open`, `fix-rejected` or `asked`) over every task of epic
    /// `epic`: each task linked to a child of it now or by an earlier move, and each task recorded as its part.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn epic_tasks_open_important_findings(&self, epic: i64) -> Result<usize, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM review_findings f JOIN reviews r ON r.id = f.review_id
             WHERE f.severity = 'important' AND f.resolution IN ('open', 'fix-rejected', 'asked', 'user-kept', 'reviewer-kept')
             AND r.task_id IN (
                 SELECT task_id FROM backlog_items WHERE parent_id = ?1 AND task_id IS NOT NULL
                 UNION
                 SELECT json_extract(data, '$.task') FROM events WHERE type = ?2
                     AND json_extract(data, '$.task') IS NOT NULL
                     AND json_extract(data, '$.item') IN (SELECT id FROM backlog_items WHERE parent_id = ?1)
                 UNION
                 SELECT task_id FROM task_bases WHERE epic_id = ?1)",
            params![epic, EVENT_BACKLOG_MOVED],
            |row| row.get(0),
        )?;
        usize::try_from(count).map_err(|_| StoreError::OutOfRange(count))
    }

    /// Every live task with a base recorded, with its dependency's status and its worktree: what the tick's `epics` stage
    /// moves bases, sends rebase notices and records migrations from.
    ///
    /// # Errors
    ///
    /// Returns a read error, or [`StoreError::UnknownWord`] for a stored status that does not parse.
    pub fn live_parts_of_integration_epics(&self) -> Result<Vec<IntegrationPart>, StoreError> {
        type Raw = (
            i64,
            String,
            String,
            i64,
            String,
            Option<i64>,
            Option<String>,
            bool,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<Raw> = self
            .conn
            .prepare(
                "SELECT b.task_id, t.project, t.slug, b.epic_id, b.base_branch, b.dep_item, d.status, b.adds_migration,
                        b.notified_base, w.path, w.branch
                 FROM task_bases b
                 JOIN tasks t ON t.id = b.task_id
                 LEFT JOIN backlog_items d ON d.id = b.dep_item
                 LEFT JOIN worktrees w ON w.id = (
                     SELECT max(id) FROM worktrees WHERE task_id = b.task_id AND state <> 'removed')
                 WHERE t.state NOT IN ('closed', 'dropped', 'failed')
                 ORDER BY b.task_id",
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
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(
                |(
                    task,
                    project,
                    slug,
                    epic,
                    base_branch,
                    dep_item,
                    dep_status,
                    adds_migration,
                    notified_base,
                    worktree,
                    branch,
                )| {
                    Ok(IntegrationPart {
                        task: TaskId(task),
                        name: format!("{project}-{slug}"),
                        epic,
                        base_branch,
                        dep_item,
                        dep_status: dep_status.map(|word| word.parse()).transpose()?,
                        adds_migration,
                        notified_base,
                        worktree,
                        branch,
                    })
                },
            )
            .collect()
    }

    /// Claims child `child` for an early start on dependency `dep_item`
    /// (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 4).
    ///
    /// In one immediate transaction it reads everything again and moves the child from blocked (`depends`, from the
    /// backlog) to in progress with no task, as headwork through [`MoveVia::EarlyStart`]. It skips, changing nothing,
    /// unless the epic is in progress, no explore child of it is, fewer than `max_parallel` (0: no limit) non-explore
    /// children are, the child is neither `explore` nor the integration child, it is still blocked `depends`, and every
    /// dependency of it is done but `dep_item`, which is still code-done.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn claim_epic_child_early(
        &mut self,
        child: i64,
        dep_item: i64,
        max_parallel: u32,
        by: Actor,
    ) -> Result<EpicClaim, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = load(&tx, child)?;
        let Some(epic) = item.parent else {
            return Ok(EpicClaim::Skipped(format!(
                "#{child} is not a child of an epic"
            )));
        };
        let waits_on_deps = matches!(
            item.draft.status,
            BacklogStatus::Blocked(Block {
                reason: BlockReason::Depends,
                before: ReturnTo::Backlog,
                ..
            })
        );
        if !waits_on_deps {
            return Ok(EpicClaim::Skipped(format!(
                "#{child} is {}, not blocked on its dependencies",
                item.draft.status.kind()
            )));
        }
        let parent = load(&tx, epic)?;
        if parent.kind != ItemKind::Epic || parent.draft.status != BacklogStatus::InProgress {
            return Ok(EpicClaim::Skipped(format!(
                "epic #{epic} is not in progress"
            )));
        }
        if read_epic_branch(&tx, epic)?.and_then(|row| row.integration_item) == Some(child) {
            return Ok(EpicClaim::Skipped(format!(
                "#{child} is the integration child: it never starts early"
            )));
        }
        if crate::epics::is_explore_item(&tx, child)? {
            return Ok(EpicClaim::Skipped(format!(
                "#{child} explores: it never starts early"
            )));
        }
        let (explore_running, others_running) =
            crate::epics::children_in(&tx, epic, "in_progress")?;
        if explore_running > 0 {
            return Ok(EpicClaim::Skipped(format!(
                "an explore child of epic #{epic} is in progress: it holds the epic"
            )));
        }
        if crate::epics::cap_reached(others_running, max_parallel) {
            return Ok(EpicClaim::Skipped(format!(
                "epic #{epic} has {others_running} children in progress, max_parallel {max_parallel}"
            )));
        }
        if let Some(why) = crate::column_limits::in_progress_refusal(&tx)? {
            return Ok(EpicClaim::Skipped(why));
        }
        let deps = child_deps(&tx, &item)?;
        let others_done = deps.iter().all(|dep| dep.done || dep.item == dep_item);
        let on_code_done = deps
            .iter()
            .any(|dep| dep.item == dep_item && !dep.done && dep.code_done.is_some());
        if !others_done || !on_code_done {
            return Ok(EpicClaim::Skipped(format!(
                "#{child} may no longer start early on #{dep_item}"
            )));
        }
        let request = BacklogMove::new(Target::InProgress, BacklogActor::Headwork, by, true)
            .with_via(MoveVia::EarlyStart);
        let step = match check(&tx, &item, &request) {
            Ok(step) => step,
            Err(StoreError::BacklogRefused { reason, .. }) => {
                return Ok(EpicClaim::Skipped(format!("#{child}: {reason}")));
            }
            Err(error) => return Err(error),
        };
        let claimed = write_move(&tx, &item, &step, &request)?;
        tx.commit()?;
        Ok(EpicClaim::Claimed(Box::new(claimed)))
    }

    /// Adds the integration child of epic `epic` (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 8, and
    /// `docs/decisions/2026-11-30-integration-child-from-the-start.md`) in one immediate transaction: a child described by
    /// `draft` and `plan`, depending on every open child of the epic except the explorer's own, recorded as the epic's
    /// integration child. With an `explorer` task, every open child linked to it moves to done by headwork with `own_note`;
    /// with none (the epic's branch was just created) nothing finishes.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NoEpicBranch`] when the epic has no branch, [`StoreError::BacklogAddRefused`] when the epic is
    /// not in progress or already has a live integration child, or a read or write error; nothing changes then.
    pub fn add_integration_child(
        &mut self,
        epic: i64,
        explorer: Option<TaskId>,
        (draft, plan): (&BacklogDraft, ItemPlan),
        own_note: &str,
        by: Actor,
    ) -> Result<BacklogItem, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let parent = load(&tx, epic)?;
        if parent.draft.status != BacklogStatus::InProgress {
            return Err(StoreError::BacklogAddRefused(format!(
                "epic #{epic} is {}, not in progress",
                parent.draft.status.kind()
            )));
        }
        let branch = require_branch(&tx, epic)?;
        if let Some(existing) = branch.integration_item {
            let status = load(&tx, existing)?.draft.status;
            if status != BacklogStatus::Cancelled {
                return Err(StoreError::BacklogAddRefused(format!(
                    "epic #{epic} has its integration child #{existing} already ({})",
                    status.kind()
                )));
            }
        }
        let after = open_children_except(&tx, epic, explorer)?;
        let shape = ItemShape {
            kind: None,
            parent: Some(epic),
            after,
            plan,
        };
        let child = add_shaped(&tx, draft, by, BacklogActor::Headwork, None, &shape)?;
        if let Some(explorer) = explorer {
            let own = open_children_of_task(&tx, epic, explorer)?;
            finish_children(&tx, &own, explorer, own_note, by)?;
        }
        tx.execute(
            "UPDATE epic_branches SET integration_item = ?2 WHERE epic_id = ?1",
            params![epic, child.id],
        )?;
        tx.commit()?;
        Ok(child)
    }

    /// Ships epic `epic` now (`docs/backlog.md`, section 16): in one immediate transaction the open children move to a
    /// new follow-up epic described by `follow_up` (in progress, same project; parent re-linked, dependencies kept), every
    /// item that depends on the epic depends on the follow-up epic too (so it waits for the rest, not only the first part),
    /// and the integration child described by `integration` is added and recorded, so it depends on no open child and
    /// merges the children done so far. An integration child the epic has already, open and not started (in the backlog,
    /// or blocked for its dependencies, with no task), is kept instead: it stays where it is, the children that move drop
    /// out of its dependencies, and [`IntegratedNow::reused`] says so. A cancelled one is replaced. The follow-up epic is
    /// `None` when no child is open.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NoEpicBranch`] when the epic has no branch, [`StoreError::BacklogAddRefused`] when the epic is
    /// not in progress, an explorer of it is live, its integration child has started or is done, no child that is not
    /// `explore` is done yet, a child is in progress (it runs on the epic branch and cannot move: wait for it or cancel it),
    /// an open child still has its task linked (it started on the epic branch: finish or cancel it), or an open child
    /// holds the epic's store migration, or the refusal of moving a child; nothing changes then.
    pub fn integrate_epic_now(
        &mut self,
        epic: i64,
        (integration, plan): (&BacklogDraft, ItemPlan),
        follow_up: &BacklogDraft,
        by: Actor,
    ) -> Result<IntegratedNow, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let parent = load(&tx, epic)?;
        let refuse = |why: String| Err(StoreError::BacklogAddRefused(why));
        if parent.kind != ItemKind::Epic || parent.draft.status != BacklogStatus::InProgress {
            return refuse(format!("#{epic} is not an epic in progress"));
        }
        let branch = require_branch(&tx, epic)?;
        let mut kept = None;
        if let Some(existing) = branch.integration_item {
            let item = load(&tx, existing)?;
            let status = &item.draft.status;
            let unstarted = item.task.is_none()
                && matches!(
                    status,
                    BacklogStatus::Backlog
                        | BacklogStatus::Blocked(Block {
                            reason: BlockReason::Depends,
                            ..
                        })
                );
            if unstarted {
                kept = Some(existing);
            } else if *status != BacklogStatus::Cancelled {
                return refuse(format!(
                    "epic #{epic} has its integration child #{existing} already ({}): it started or is done",
                    status.kind()
                ));
            }
        }
        if crate::epics::explorer_live(&tx, &parent)? {
            return refuse(format!("an explorer of epic #{epic} is live: wait for it"));
        }
        let children: Vec<i64> = open_children(&tx, epic)?
            .into_iter()
            .filter(|id| Some(*id) != kept)
            .collect();
        if let Some(why) = unmovable(&tx, epic, &children, branch.migration_item)? {
            return refuse(why);
        }
        let done: i64 = tx.query_row(
            "SELECT count(*) FROM backlog_items WHERE parent_id = ?1 AND status = 'done'
             AND COALESCE(task_kind, '') != ?2",
            params![epic, EXPLORE_KIND],
            |row| row.get(0),
        )?;
        if done == 0 {
            return refuse(format!("epic #{epic} has no finished stage to ship yet"));
        }
        let follow = if children.is_empty() {
            None
        } else {
            let shape = ItemShape {
                kind: Some(ItemKind::Epic),
                parent: None,
                after: Vec::new(),
                plan: ItemPlan::default(),
            };
            let created = add_shaped(&tx, follow_up, by, BacklogActor::Headwork, None, &shape)?;
            for id in &children {
                reparent(&tx, &load(&tx, *id)?, Some(created.id), by)?;
            }
            let request = BacklogMove::new(Target::InProgress, BacklogActor::Headwork, by, true);
            let current = load(&tx, created.id)?;
            let step = check(&tx, &current, &request)?;
            write_move(&tx, &current, &step, &request)?;
            for dependant in dependants_of(&tx, epic)? {
                depend_if_accepted(&tx, dependant, created.id, by)?;
            }
            Some(load(&tx, created.id)?)
        };
        let child = if let Some(id) = kept {
            load(&tx, id)?
        } else {
            let shape = ItemShape {
                kind: None,
                parent: Some(epic),
                after: Vec::new(),
                plan,
            };
            let child = add_shaped(&tx, integration, by, BacklogActor::Headwork, None, &shape)?;
            tx.execute(
                "UPDATE epic_branches SET integration_item = ?2 WHERE epic_id = ?1",
                params![epic, child.id],
            )?;
            child
        };
        tx.commit()?;
        Ok(IntegratedNow {
            reused: kept.is_some(),
            integration: child,
            follow_up: follow,
            moved: children,
        })
    }

    /// The live tasks that work on epic `epic`'s branch `branch`: one whose worktree's branch is `branch`, or one with a base
    /// recorded for the epic. Live is [`LinkedTask::is_live`] without the tasks already merged or closing, which integrate
    /// nothing any more. The epic's integration child's own tasks, now or before (the item's task, or the task of a move of
    /// the item), are left out: an interrupted or lost task of the integrator does not stop its restart. Each is named
    /// `<project>-<slug>`, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_tasks_on_epic(&self, epic: i64, branch: &str) -> Result<Vec<String>, StoreError> {
        let integration = read_epic_branch(&self.conn, epic)?.and_then(|row| row.integration_item);
        let mut statement = self.conn.prepare(
            "SELECT t.id, t.project, t.slug, t.state FROM tasks t
             WHERE (EXISTS (SELECT 1 FROM task_bases b WHERE b.task_id = t.id AND b.epic_id = ?1)
                    OR EXISTS (SELECT 1 FROM worktrees w WHERE w.branch = ?2 AND w.id = (
                        SELECT max(id) FROM worktrees WHERE task_id = t.id AND helper = 0 AND state <> 'removed')))
               AND NOT EXISTS (SELECT 1 FROM backlog_items i WHERE i.id = ?3 AND i.task_id = t.id)
               AND NOT EXISTS (SELECT 1 FROM events e WHERE e.type = ?4 AND json_extract(e.data, '$.item') = ?3
                               AND json_extract(e.data, '$.task') = t.id)
             ORDER BY t.id",
        )?;
        let rows = statement.query_map(
            params![epic, branch, integration, EVENT_BACKLOG_MOVED],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    format!("{}-{}", row.get::<_, String>(1)?, row.get::<_, String>(2)?),
                    row.get::<_, String>(3)?,
                ))
            },
        )?;
        let mut live = Vec::new();
        for row in rows {
            let (id, name, state) = row?;
            let state = state
                .parse::<TaskState>()
                .map_err(|source| StoreError::BadRow {
                    row: format!("task {id}"),
                    source,
                })?;
            let task = LinkedTask {
                id,
                name: name.clone(),
                state,
            };
            if task.is_live() && !matches!(state, TaskState::Merged | TaskState::Closing) {
                live.push(name);
            }
        }
        Ok(live)
    }

    /// The integration child of epic `epic` while it is open (in the backlog, blocked or in progress), else `None`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn open_integration_child(&self, epic: i64) -> Result<Option<BacklogItem>, StoreError> {
        let Some(id) = read_epic_branch(&self.conn, epic)?.and_then(|row| row.integration_item)
        else {
            return Ok(None);
        };
        let item = load(&self.conn, id)?;
        Ok(matches!(
            item.draft.status.kind(),
            ItemStatus::Backlog | ItemStatus::Blocked | ItemStatus::InProgress
        )
        .then_some(item))
    }

    /// Finishes the open children of epic `epic` that are linked to the explorer task `explorer` (done by headwork with
    /// `own_note`), and nothing else: the explorer's end on an epic whose integration child exists already.
    ///
    /// # Errors
    ///
    /// Returns a read or write error; nothing changes then.
    pub fn finish_explorer_children(
        &mut self,
        epic: i64,
        explorer: TaskId,
        own_note: &str,
        by: Actor,
    ) -> Result<(), StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let own = open_children_of_task(&tx, epic, explorer)?;
        finish_children(&tx, &own, explorer, own_note, by)?;
        tx.commit()?;
        Ok(())
    }
}

/// Why the open `children` of epic `epic` cannot move to a follow-up epic, or `None` when they all can: a child in progress
/// (it runs on the epic branch), a blocked child whose task is still linked (it started on the epic branch), or the
/// holder of the epic's store `migration`.
fn unmovable(
    tx: &Transaction<'_>,
    epic: i64,
    children: &[i64],
    migration: Option<i64>,
) -> Result<Option<String>, StoreError> {
    let mut running = Vec::new();
    let mut started = Vec::new();
    for id in children {
        let child = load(tx, *id)?;
        if child.draft.status == BacklogStatus::InProgress {
            running.push(format!("#{id}"));
        } else if let Some(task) = &child.task {
            started.push(format!("#{id} ({})", task.name));
        }
    }
    if !running.is_empty() {
        return Ok(Some(format!(
            "epic #{epic} has stages in progress ({}): they run on its branch and cannot move; wait for them to merge",
            running.join(", ")
        )));
    }
    if !started.is_empty() {
        return Ok(Some(format!(
            "epic #{epic} has blocked stages that started on its branch ({}): they cannot move to a follow-up epic; \
             finish or cancel them first",
            started.join(", ")
        )));
    }
    if let Some(holder) = migration.filter(|holder| children.contains(holder)) {
        return Ok(Some(format!(
            "#{holder} holds the store migration of epic #{epic}: it ships with this epic and cannot move to a \
             follow-up epic; finish or cancel it first"
        )));
    }
    Ok(None)
}

/// Makes `child`, just added to epic `epic`, a dependency of the epic's integration child when the dependency guard accepts
/// it: the integration child waits in the backlog, or is blocked and returns to the backlog, so it is blocked for `depends`
/// again. Otherwise (in progress, blocked from in progress such as a lost task, a cycle) nothing is added: the open-children
/// case of the merge hold holds its merge. It never fails for a refusal of the guard.
pub(crate) fn hold_integration_child_for(
    tx: &Transaction<'_>,
    epic: i64,
    child: i64,
    by: Actor,
) -> Result<(), StoreError> {
    let Some(integration) = read_epic_branch(tx, epic)?.and_then(|row| row.integration_item) else {
        return Ok(());
    };
    if integration == child {
        return Ok(());
    }
    depend_if_accepted(tx, integration, child, by).map(drop)
}

/// Makes `item` depend on `dep` when the dependency guard accepts it, and says whether it does; a refusal of the guard
/// (an item in progress or done, a cycle) adds nothing and never fails.
fn depend_if_accepted(
    tx: &Transaction<'_>,
    item: i64,
    dep: i64,
    by: Actor,
) -> Result<bool, StoreError> {
    let (from, to) = (load(tx, item)?, load(tx, dep)?);
    let accepted = check_dependency(
        &edges(tx)?,
        DepNode {
            id: item,
            status: from.draft.status.kind(),
            returns_to: from.draft.status.block().map(|block| block.before),
        },
        DepNode {
            id: dep,
            status: to.draft.status.kind(),
            returns_to: to.draft.status.block().map(|block| block.before),
        },
    )
    .is_ok();
    if accepted {
        add_dependency(tx, item, dep, by, None)?;
    }
    Ok(accepted)
}

fn dependants_of(conn: &Connection, id: i64) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare("SELECT item_id FROM backlog_deps WHERE depends_on_id = ?1 ORDER BY item_id")?
        .query_map(params![id], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn open_children_of_task(
    conn: &Connection,
    epic: i64,
    task: TaskId,
) -> Result<Vec<i64>, StoreError> {
    Ok(conn
        .prepare(
            "SELECT id FROM backlog_items WHERE parent_id = ?1 AND task_id = ?2
             AND status IN ('backlog', 'in_progress', 'blocked') ORDER BY id",
        )?
        .query_map(params![epic, task.0], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn finish_children(
    conn: &Transaction<'_>,
    children: &[i64],
    explorer: TaskId,
    own_note: &str,
    by: Actor,
) -> Result<(), StoreError> {
    let done = BacklogMove {
        actor_task: Some(explorer),
        ..BacklogMove::new(Target::Done, BacklogActor::Headwork, by, true)
            .with_reason(Some(own_note))
    };
    for &id in children {
        let item = load(conn, id)?;
        let step = check(conn, &item, &done)?;
        write_move(conn, &item, &step, &done)?;
    }
    Ok(())
}
