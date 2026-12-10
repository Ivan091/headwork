//! The dispatch pause (`docs/decisions/2026-12-10-dispatch-pause.md`): a stored switch on the `machine` row that stops
//! new top-level work from starting and stopped work from coming back, and the user's one-task override.

use headwork_core::{Actor, DispatchGate};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::queries::insert_event;
use crate::{NOW, Store, StoreError, TaskId};

/// The event logged when dispatch is paused, or its note changes.
pub const EVENT_DISPATCH_PAUSED: &str = "dispatch-paused";
/// The event logged when dispatch resumes.
pub const EVENT_DISPATCH_RESUMED: &str = "dispatch-resumed";
/// The event logged when the user starts one task despite the pause.
pub const EVENT_DISPATCH_OVERRIDE: &str = "dispatch-override";

/// Whether dispatch may start new work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Dispatch {
    /// New work starts as usual.
    Running,
    /// New top-level work waits, and stopped work stays stopped.
    Paused {
        /// When it was paused, RFC 3339 UTC.
        since: String,
        /// Who paused it.
        by: String,
        /// Why, when the user said.
        note: Option<String>,
    },
}

impl Dispatch {
    /// Whether dispatch is running.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    /// The one line the displays and refusals show: `dispatch paused since <time> by <who>: <note>`.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        match self {
            Self::Running => None,
            Self::Paused { since, by, note } => Some(match note {
                Some(note) => format!("dispatch paused since {since} by {by}: {note}"),
                None => format!("dispatch paused since {since} by {by}"),
            }),
        }
    }

    /// The refusal text of a user start: names the pause and the way out.
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        match self {
            Self::Running => None,
            Self::Paused { since, by, note } => Some(match note {
                Some(note) => {
                    format!(
                        "dispatch is paused (since {since}, by {by}: {note}); headwork dispatch resume"
                    )
                }
                None => {
                    format!("dispatch is paused (since {since}, by {by}); headwork dispatch resume")
                }
            }),
        }
    }
}

/// What a pause or a resume did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchChange {
    /// The switch moved.
    Changed,
    /// Dispatch was paused already; its note was updated.
    NoteUpdated,
    /// Nothing to do: a resume of a running dispatch.
    Unchanged,
}

pub(crate) fn dispatch_in(conn: &Connection) -> Result<Dispatch, StoreError> {
    let row: (Option<String>, Option<String>, Option<String>) = conn.query_row(
        "SELECT dispatch_paused_at, dispatch_paused_by, dispatch_pause_note FROM machine WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(match row {
        (Some(since), by, note) => Dispatch::Paused {
            since,
            by: by.unwrap_or_else(|| "user".to_owned()),
            note,
        },
        (None, ..) => Dispatch::Running,
    })
}

/// The gate for a queued task: open while running; under a pause, overridden when the user started this task despite
/// it, a part when its parent is a live task, and paused otherwise.
pub(crate) fn gate_in(conn: &Connection, id: TaskId) -> Result<DispatchGate, StoreError> {
    if dispatch_in(conn)?.is_running() {
        return Ok(DispatchGate::Open);
    }
    let row: Option<(bool, Option<i64>)> = conn
        .query_row(
            "SELECT dispatch_override, parent_id FROM tasks WHERE id = ?1",
            params![id.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((overridden, parent)) = row else {
        return Ok(DispatchGate::Paused);
    };
    if overridden {
        return Ok(DispatchGate::Overridden);
    }
    Ok(match parent {
        Some(parent) if is_live(conn, TaskId(parent))? => DispatchGate::PausedButPart,
        Some(_) | None => DispatchGate::Paused,
    })
}

/// The gate for a task about to be created.
pub(crate) fn gate_for_new(
    conn: &Connection,
    parent: Option<TaskId>,
    despite_pause: bool,
) -> Result<DispatchGate, StoreError> {
    if dispatch_in(conn)?.is_running() {
        return Ok(DispatchGate::Open);
    }
    if despite_pause {
        return Ok(DispatchGate::Overridden);
    }
    Ok(match parent {
        Some(parent) if is_live(conn, parent)? => DispatchGate::PausedButPart,
        Some(_) | None => DispatchGate::Paused,
    })
}

fn is_live(conn: &Connection, id: TaskId) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM tasks WHERE id = ?1 AND state NOT IN ('closed', 'dropped', 'failed'))",
        params![id.0],
        |row| row.get(0),
    )?)
}

impl Store {
    /// Whether dispatch is running or paused.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn dispatch(&self) -> Result<Dispatch, StoreError> {
        dispatch_in(&self.conn)
    }

    /// Pauses dispatch. Pausing a paused dispatch keeps `since` and updates the note. Logs [`EVENT_DISPATCH_PAUSED`].
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn pause_dispatch(
        &mut self,
        note: Option<&str>,
        actor: Actor,
    ) -> Result<DispatchChange, StoreError> {
        let tx = self.conn.transaction()?;
        let was = dispatch_in(&tx)?;
        let note = note.map(str::trim).filter(|note| !note.is_empty());
        let change = if was.is_running() {
            tx.execute(
                &format!(
                    "UPDATE machine SET dispatch_paused_at = {NOW}, dispatch_paused_by = ?1, dispatch_pause_note = ?2,
                         updated_at = {NOW} WHERE id = 1"
                ),
                params![actor.as_str(), note],
            )?;
            DispatchChange::Changed
        } else {
            tx.execute(
                &format!(
                    "UPDATE machine SET dispatch_pause_note = ?1, updated_at = {NOW} WHERE id = 1"
                ),
                params![note],
            )?;
            DispatchChange::NoteUpdated
        };
        insert_event(
            &tx,
            actor,
            None,
            None,
            EVENT_DISPATCH_PAUSED,
            &serde_json::json!({ "note": note, "renewed": change == DispatchChange::NoteUpdated }),
        )?;
        tx.commit()?;
        Ok(change)
    }

    /// Resumes dispatch and clears the one-task overrides. A no-op when it is running. Logs [`EVENT_DISPATCH_RESUMED`].
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn resume_dispatch(&mut self, actor: Actor) -> Result<DispatchChange, StoreError> {
        let tx = self.conn.transaction()?;
        let Dispatch::Paused { since, .. } = dispatch_in(&tx)? else {
            return Ok(DispatchChange::Unchanged);
        };
        tx.execute(
            &format!(
                "UPDATE machine SET dispatch_paused_at = NULL, dispatch_paused_by = NULL, dispatch_pause_note = NULL,
                     updated_at = {NOW} WHERE id = 1"
            ),
            [],
        )?;
        tx.execute(
            "UPDATE tasks SET dispatch_override = 0 WHERE dispatch_override <> 0",
            [],
        )?;
        insert_event(
            &tx,
            actor,
            None,
            None,
            EVENT_DISPATCH_RESUMED,
            &serde_json::json!({ "since": since }),
        )?;
        tx.commit()?;
        Ok(DispatchChange::Changed)
    }

    /// Marks a task as started despite the pause and logs [`EVENT_DISPATCH_OVERRIDE`]; the queue pump then lets it
    /// start. Does nothing while dispatch is running.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn override_dispatch(&mut self, task: TaskId, actor: Actor) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        override_in(&tx, task, actor)?;
        tx.commit()?;
        Ok(())
    }

    /// The tasks waiting in the queue and the go-marked items waiting in the backlog, which a pause holds back.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn dispatch_waiting(&self) -> Result<DispatchWaiting, StoreError> {
        let queued: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE state = 'queued'",
            [],
            |row| row.get(0),
        )?;
        let go_marked: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM backlog_items WHERE go_at IS NOT NULL AND status = 'backlog'",
            [],
            |row| row.get(0),
        )?;
        Ok(DispatchWaiting { queued, go_marked })
    }
}

/// What a pause holds back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DispatchWaiting {
    /// Queued tasks.
    pub queued: i64,
    /// Go-marked items still in the backlog.
    pub go_marked: i64,
}

pub(crate) fn override_in(conn: &Connection, task: TaskId, actor: Actor) -> Result<(), StoreError> {
    if dispatch_in(conn)?.is_running() {
        return Ok(());
    }
    conn.execute(
        "UPDATE tasks SET dispatch_override = 1 WHERE id = ?1",
        params![task.0],
    )?;
    insert_event(
        conn,
        actor,
        Some(task),
        None,
        EVENT_DISPATCH_OVERRIDE,
        &serde_json::json!({}),
    )
}

impl Store {
    /// Lets the tasks this handle creates start despite a dispatch pause, and stores each as the task's override. The
    /// user's `--despite-pause` sets it on the handle one command uses; nothing else does.
    pub const fn allow_despite_pause(&mut self) {
        self.despite_pause = true;
    }

    /// Whether this handle creates tasks despite a dispatch pause.
    #[must_use]
    pub const fn despite_pause(&self) -> bool {
        self.despite_pause
    }
}

impl Store {
    /// Seconds dispatch has been paused, none while it runs.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn dispatch_paused_s(&self) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT CAST((julianday('now') - julianday(dispatch_paused_at)) * 86400 AS INTEGER) FROM machine WHERE id = 1",
            [],
            |row| row.get(0),
        )?)
    }
}
