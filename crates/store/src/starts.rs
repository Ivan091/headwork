//! Creating a task together with the link to its backlog item, in one transaction
//! (`docs/decisions/2026-12-26-starts-survive-a-busy-machine.md`).

use headwork_core::backlog::{BacklogActor, BacklogDraft, Target};
use headwork_core::{Actor, Config};
use rusqlite::{Transaction, TransactionBehavior};

use crate::backlog::{BacklogMove, ItemShape, add_shaped, check, load, set_epic_in, write_move};
use crate::queries::{NewTask, create_in, load_task};
use crate::records::{Task, TaskId};
use crate::{Store, StoreError};

/// The backlog item a new task works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskItem<'a> {
    /// None: a lead's part, whose lead holds the item.
    None,
    /// An item of the backlog, started by a move to in progress; the new task becomes its link.
    Start {
        /// The item.
        id: i64,
        /// The move, without a link.
        start: BacklogMove<'a>,
    },
    /// An item of its own, added and started by headwork.
    Own(&'a BacklogDraft),
}

/// A task to create with what it is for.
#[derive(Debug, Clone)]
pub struct TaskStart<'a> {
    /// The task.
    pub task: &'a NewTask,
    /// Its backlog item.
    pub item: TaskItem<'a>,
    /// The item an explorer or analyzer is for, recorded on the task ([`Store::set_task_epic`]).
    pub explores: Option<i64>,
}

impl Store {
    /// Creates a task in `queued` ([`Store::create_task`]) and starts its backlog item, linked to it, in one immediate
    /// transaction. The move is checked first, so of two that start one item the second creates nothing and its refusal names the
    /// task that already works on it.
    ///
    /// `prepare` runs once everything is allowed and written, right before the commit, and an error of it undoes all: what the
    /// task needs on disk is there before any other process can see the task.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BacklogRefused`] when the move is refused, as [`Store::create_task`] does, or the error of
    /// `prepare`.
    pub fn create_task_on<E: From<StoreError>>(
        &mut self,
        config: &Config,
        start: &TaskStart<'_>,
        actor: Actor,
        prepare: impl FnOnce() -> Result<(), E>,
    ) -> Result<Task, E> {
        let despite_pause = self.despite_pause;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(StoreError::from)?;
        let id = create_on(&tx, config, start, actor, despite_pause)?;
        prepare()?;
        tx.commit().map_err(StoreError::from)?;
        Ok(load_task(&self.conn, id)?)
    }
}

fn create_on(
    tx: &Transaction<'_>,
    config: &Config,
    start: &TaskStart<'_>,
    actor: Actor,
    despite_pause: bool,
) -> Result<TaskId, StoreError> {
    let allowed = match &start.item {
        TaskItem::Start { id, start } => {
            let before = load(tx, *id)?;
            let step = check(tx, &before, start)?;
            Some((before, step, start))
        }
        TaskItem::None | TaskItem::Own(_) => None,
    };
    let task = create_in(tx, config, start.task, actor, despite_pause)?;
    if let Some(item) = start.explores {
        set_epic_in(tx, task, item, actor)?;
    }
    if let Some((before, step, start)) = allowed {
        let linked = BacklogMove {
            link: Some(task),
            ..start.clone()
        };
        write_move(tx, &before, &step, &linked)?;
    }
    if let TaskItem::Own(draft) = &start.item {
        let item = add_shaped(
            tx,
            draft,
            actor,
            BacklogActor::Headwork,
            Some(task),
            &ItemShape::default(),
        )?;
        let linked = BacklogMove {
            link: Some(task),
            ..BacklogMove::new(Target::InProgress, BacklogActor::Headwork, actor, true)
        };
        let step = check(tx, &item, &linked)?;
        write_move(tx, &item, &step, &linked)?;
    }
    Ok(task)
}
