//! The WIP limits of the kanban board's columns (`docs/decisions/2026-12-10-column-wip-limits.md`): the table
//! `column_limits`, and the atomic bound the runners' claims check inside their transaction.

use std::num::NonZeroU32;

use headwork_core::Actor;
use headwork_core::wip::ColumnKey;
use rusqlite::{Connection, OptionalExtension, params};

use headwork_core::backlog::MoveKind;

use crate::backlog::{EVENT_BACKLOG_MOVED, kind_word};
use crate::queries::{insert_event, task_waits_sql};
use crate::{NOW, Store, StoreError};

/// The event of a column limit set or changed (`column`, `max`, `was`).
pub const EVENT_COLUMN_LIMIT_SET: &str = "column-limit-set";

/// The event of a column limit cleared (`column`, `was`).
pub const EVENT_COLUMN_LIMIT_CLEARED: &str = "column-limit-cleared";

/// The event of a manual start that went past a column's limit (`column`, `count`, `limit`, `via`, `item`, `task`).
pub const EVENT_WIP_OVER: &str = "wip-over";

/// The event of a runner that skipped a ready candidate because In progress or Needs you is at its limit, once for each
/// stretch the column stays full (`column`, `count`, `limit`, `runner`, `item`).
pub const EVENT_WIP_FULL: &str = "wip-full";

/// The cards a task in these states does not hold In progress: the board puts them On hold.
const HELD_STATES: &str = "'parked', 'interrupted', 'failed', 'dropped', 'closed'";

fn limit_of(conn: &Connection, column: ColumnKey) -> Result<Option<u32>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT max FROM column_limits WHERE column_key = ?1",
            params![column.key()],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .map(|max| u32::try_from(max).unwrap_or(u32::MAX)))
}

/// What the In progress column holds, as far as one transaction can tell: the plain items in progress whose task is not
/// parked, interrupted, failed, dropped or closed (an item in progress with no task counts: it is a claim whose task is
/// being spawned), leaving out the cards that do not hold a place: items under analysis (the board puts them in Analyze,
/// and `[dispatch] max_analyzers` limits them), standing sessions (the board puts them in Standing, and `[standing] max`
/// limits them) and tasks that only wait on the user (`queries::task_waits_sql`). Fresh
/// analysis claims no analyzer took yet are left out too: the board shows their items in the backlog. Epics, which are
/// lanes, are not counted. It counts what the board's In progress column counts as active, but an epic under analysis.
fn in_progress_bound(conn: &Connection) -> Result<u32, StoreError> {
    in_progress_bound_of(conn, None)
}

/// [`in_progress_bound`] for one project when `project` is given.
fn in_progress_bound_of(conn: &Connection, project: Option<&str>) -> Result<u32, StoreError> {
    let items: i64 = conn.query_row(
        &format!(
            "SELECT count(*) FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id
             WHERE t.status = 'in_progress' AND t.kind <> 'epic' AND (?3 IS NULL OR t.project = ?3)
             AND (k.id IS NULL OR (k.state NOT IN ({HELD_STATES}) AND k.keep = 0 AND NOT {waits}
                  AND NOT EXISTS (SELECT 1 FROM events m WHERE m.type = ?1 AND json_valid(m.data)
                                  AND json_extract(m.data, '$.item') = t.id
                                  AND json_extract(m.data, '$.kind') = ?2
                                  AND json_extract(m.data, '$.task') = k.id)))",
            waits = task_waits_sql("k"),
        ),
        params![EVENT_BACKLOG_MOVED, kind_word(MoveKind::Analyze), project],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(items).unwrap_or(u32::MAX))
}

/// Logs [`EVENT_WIP_FULL`] unless the column's stretch of being full already has one; returns whether it logged.
pub(crate) fn record_wip_full(
    conn: &Connection,
    by: Actor,
    full: &WipFull<'_>,
) -> Result<bool, StoreError> {
    let inserted = conn.execute(
        &format!("INSERT OR IGNORE INTO wip_full (column_key, since) VALUES (?1, {NOW})"),
        params![full.column.key()],
    )?;
    if inserted == 0 {
        return Ok(false);
    }
    insert_event(
        conn,
        by,
        None,
        None,
        EVENT_WIP_FULL,
        &serde_json::json!({
            "column": full.column.key(),
            "count": full.count,
            "limit": full.limit,
            "runner": full.runner,
            "item": full.item,
        }),
    )?;
    Ok(true)
}

/// A runner that found a column at its limit: what [`EVENT_WIP_FULL`] records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WipFull<'a> {
    /// The full column: In progress or Needs you.
    pub column: ColumnKey,
    /// What it holds against its limit.
    pub count: usize,
    /// Its limit.
    pub limit: u32,
    /// The runner that skipped a candidate: `item`, `epic` or `analysis`.
    pub runner: &'a str,
    /// The candidate it skipped.
    pub item: Option<i64>,
}

/// Why a runner's claim may not add a card to the In progress column now: the column's limit is reached by the bound of
/// [`in_progress_bound`]. `None` with no limit or with room. Called inside the claim's immediate transaction, so two ticks
/// never both take the last place. A refusal logs [`EVENT_WIP_FULL`] (once for the stretch) in that transaction, so the
/// caller commits it before it returns the refusal.
///
/// `per_project` (0: none) also bounds the cards the item's own project holds In progress, so a project's long task
/// never makes another project wait; that refusal logs nothing, the total limit above it stays the machine cap.
pub(crate) fn in_progress_refusal(
    conn: &Connection,
    by: Actor,
    runner: &str,
    item: i64,
    per_project: u32,
) -> Result<Option<String>, StoreError> {
    if per_project > 0 {
        let project: String = conn.query_row(
            "SELECT project FROM backlog_items WHERE id = ?1",
            params![item],
            |row| row.get(0),
        )?;
        let held = in_progress_bound_of(conn, Some(&project))?;
        if held >= per_project {
            return Ok(Some(format!(
                "{held} cards of {project} are in progress, the per-project limit is {per_project}"
            )));
        }
    }
    let Some(limit) = limit_of(conn, ColumnKey::InProgress)? else {
        return Ok(None);
    };
    let held = in_progress_bound(conn)?;
    if held < limit {
        return Ok(None);
    }
    record_wip_full(
        conn,
        by,
        &WipFull {
            column: ColumnKey::InProgress,
            count: usize::try_from(held).unwrap_or(usize::MAX),
            limit,
            runner,
            item: Some(item),
        },
    )?;
    Ok(Some(format!(
        "{held} cards are in progress, the In progress limit is {limit}"
    )))
}

impl Store {
    /// The count the runners' claims check against the In progress limit: In progress cards that hold a place, as the claims count them.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn in_progress_held(&self) -> Result<u32, StoreError> {
        in_progress_bound(&self.conn)
    }

    /// The cards each project holds In progress as the claims count them, by project; a project holding none is left out.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn in_progress_held_by_project(&self) -> Result<Vec<(String, u32)>, StoreError> {
        let projects = self
            .conn
            .prepare("SELECT DISTINCT project FROM backlog_items WHERE status = 'in_progress' ORDER BY project")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut held = Vec::new();
        for project in projects {
            let count = in_progress_bound_of(&self.conn, Some(&project))?;
            if count > 0 {
                held.push((project, count));
            }
        }
        Ok(held)
    }

    /// Logs [`EVENT_WIP_FULL`] for `full` as `by` unless the column's stretch of being full has one already; returns whether
    /// it logged.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn note_wip_full(&mut self, by: Actor, full: &WipFull<'_>) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let logged = record_wip_full(&tx, by, full)?;
        tx.commit()?;
        Ok(logged)
    }

    /// Ends the stretch of `column` being full, so its next one logs [`EVENT_WIP_FULL`] again.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn note_wip_room(&mut self, column: ColumnKey) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM wip_full WHERE column_key = ?1",
            params![column.key()],
        )?;
        Ok(())
    }

    /// The limits set on the columns, in board order.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn column_limits(&self) -> Result<Vec<(ColumnKey, NonZeroU32)>, StoreError> {
        let mut limits = Vec::new();
        for column in ColumnKey::ALL {
            if let Some(max) = limit_of(&self.conn, column)?.and_then(NonZeroU32::new) {
                limits.push((column, max));
            }
        }
        Ok(limits)
    }

    /// Sets the limit of `column` to `max`, logging [`EVENT_COLUMN_LIMIT_SET`] as `by`.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn set_column_limit(
        &mut self,
        column: ColumnKey,
        max: NonZeroU32,
        by: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let was = limit_of(&tx, column)?;
        tx.execute(
            &format!(
                "INSERT INTO column_limits (column_key, max, updated) VALUES (?1, ?2, {NOW})
                 ON CONFLICT (column_key) DO UPDATE SET max = excluded.max, updated = excluded.updated"
            ),
            params![column.key(), max.get()],
        )?;
        insert_event(
            &tx,
            by,
            None,
            None,
            EVENT_COLUMN_LIMIT_SET,
            &serde_json::json!({ "column": column.key(), "max": max.get(), "was": was }),
        )?;
        Ok(tx.commit()?)
    }

    /// Removes the limit of `column`, logging [`EVENT_COLUMN_LIMIT_CLEARED`] as `by`; returns whether there was one.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn clear_column_limit(&mut self, column: ColumnKey, by: Actor) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let Some(was) = limit_of(&tx, column)? else {
            return Ok(false);
        };
        tx.execute(
            "DELETE FROM column_limits WHERE column_key = ?1",
            params![column.key()],
        )?;
        insert_event(
            &tx,
            by,
            None,
            None,
            EVENT_COLUMN_LIMIT_CLEARED,
            &serde_json::json!({ "column": column.key(), "was": was }),
        )?;
        tx.commit()?;
        Ok(true)
    }
}
