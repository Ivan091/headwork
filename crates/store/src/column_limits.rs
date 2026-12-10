//! The WIP limits of the kanban board's columns (`docs/decisions/2026-12-10-column-wip-limits.md`): the table
//! `column_limits`, and the atomic bound the runners' claims check inside their transaction.

use std::num::NonZeroU32;

use headwork_core::Actor;
use headwork_core::wip::ColumnKey;
use rusqlite::{Connection, OptionalExtension, params};

use crate::analyses::fresh_unstarted_claims;
use crate::queries::insert_event;
use crate::{NOW, Store, StoreError};

/// The event of a column limit set or changed (`column`, `max`, `was`).
pub const EVENT_COLUMN_LIMIT_SET: &str = "column-limit-set";

/// The event of a column limit cleared (`column`, `was`).
pub const EVENT_COLUMN_LIMIT_CLEARED: &str = "column-limit-cleared";

/// The event of a manual start that went past a column's limit (`column`, `count`, `limit`, `via`, `item`, `task`).
pub const EVENT_WIP_OVER: &str = "wip-over";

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
/// being spawned), and the analysis claims no analyzer took yet. Epics, which are lanes, are not counted. It never counts
/// fewer cards than the board's In progress column holds, but an epic under analysis.
fn in_progress_bound(conn: &Connection) -> Result<u32, StoreError> {
    let items: i64 = conn.query_row(
        &format!(
            "SELECT count(*) FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id
             WHERE t.status = 'in_progress' AND t.kind <> 'epic'
             AND (k.id IS NULL OR k.state NOT IN ({HELD_STATES}))"
        ),
        [],
        |row| row.get(0),
    )?;
    let claims = fresh_unstarted_claims(conn)?;
    Ok(u32::try_from(items)
        .unwrap_or(u32::MAX)
        .saturating_add(claims))
}

/// Why a runner's claim may not add a card to the In progress column now: the column's limit is reached by the bound of
/// [`in_progress_bound`]. `None` with no limit or with room. Called inside the claim's immediate transaction, so two ticks
/// never both take the last place.
pub(crate) fn in_progress_refusal(conn: &Connection) -> Result<Option<String>, StoreError> {
    let Some(limit) = limit_of(conn, ColumnKey::InProgress)? else {
        return Ok(None);
    };
    let held = in_progress_bound(conn)?;
    Ok((held >= limit)
        .then(|| format!("{held} cards are in progress, the In progress limit is {limit}")))
}

impl Store {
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
