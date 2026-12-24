//! Items that wait for the user although nothing says so (`docs/backlog.md`, section 13): an epic child the runner
//! skipped ([`EVENT_CHILD_SKIPPED`]), an item a live task has held for a long time ([`EVENT_ITEM_HELD`]) and an item in
//! progress that no task works on.
//!
//! The tick reads them here each pass and keeps a standing finding while the item still has no task.

use rusqlite::params;

use crate::backlog::EVENT_BACKLOG_MOVED;
use crate::holds::EVENT_ITEM_HELD;
use crate::{Store, StoreError};

/// The event of a ready child the epic runner may not start.
pub const EVENT_CHILD_SKIPPED: &str = "epic-child-skipped";

/// An open item with no task of its own that waits on something other than its dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalledItem {
    /// The item.
    pub item: i64,
    /// The epic the item is a child of, for a skipped child.
    pub epic: Option<i64>,
    /// Why the runner left it, from the event.
    pub reason: String,
}

const OPEN_WITHOUT_TASK: &str = "i.status IN ('backlog', 'in_progress')
    AND NOT EXISTS (SELECT 1 FROM item_tasks k JOIN tasks t ON t.id = k.task_id
                    WHERE k.item_id = i.id AND k.role IN ('worker', 'respawn')
                      AND t.state NOT IN ('closed', 'dropped', 'failed'))";

/// An item in progress with no live task and no open pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrandedItem {
    /// The item.
    pub item: i64,
    /// Seconds since the newest of its last move and its linked task's last change.
    pub idle_s: u64,
}

impl Store {
    /// The plain items of an agent left `in_progress` for more than `min_idle_s` seconds with no live task and no open
    /// pull request of any task they had.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn stranded_items(&self, min_idle_s: u32) -> Result<Vec<StrandedItem>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, idle FROM (
                 SELECT i.id AS id,
                        CAST(strftime('%s', 'now') AS INTEGER) - max(
                            CAST(strftime('%s', coalesce(
                                (SELECT at FROM events WHERE type = ?1 AND json_extract(data, '$.item') = i.id
                                 ORDER BY id DESC LIMIT 1), i.updated_at)) AS INTEGER),
                            CAST(strftime('%s', coalesce(t.updated_at, i.created_at)) AS INTEGER)) AS idle
                 FROM backlog_items i LEFT JOIN tasks t ON t.id = i.task_id
                 WHERE i.status = 'in_progress' AND i.kind = 'item' AND i.owner = 'agent'
                   AND (t.id IS NULL OR t.state IN ('closed', 'dropped', 'failed'))
                   AND NOT EXISTS (SELECT 1 FROM prs p WHERE p.state = 'open' AND (p.task_id = i.task_id
                                   OR p.task_id IN (SELECT task_id FROM item_tasks WHERE item_id = i.id)))
             ) WHERE idle > ?2 ORDER BY id",
        )?;
        let rows = statement.query_map(params![EVENT_BACKLOG_MOVED, min_idle_s], |row| {
            Ok(StrandedItem {
                item: row.get(0)?,
                idle_s: u64::try_from(row.get::<_, i64>(1)?).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The children of epics in progress that the runner skipped and that are still open with no live task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn skipped_epic_children(&self) -> Result<Vec<StalledItem>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT i.id, i.parent_id, coalesce(json_extract(e.data, '$.reason'), '')
             FROM backlog_items i
             JOIN backlog_items p ON p.id = i.parent_id AND p.status = 'in_progress'
             JOIN events e ON e.id = (SELECT max(id) FROM events
                                      WHERE type = ?1 AND json_extract(data, '$.item') = i.id)
             WHERE {OPEN_WITHOUT_TASK} ORDER BY i.id"
        ))?;
        let rows = statement.query_map(params![EVENT_CHILD_SKIPPED], |row| {
            Ok(StalledItem {
                item: row.get(0)?,
                epic: row.get(1)?,
                reason: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The open items with no live task whose newest real hold ([`EVENT_ITEM_HELD`], not a shadow one) is older than
    /// `hours`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn long_held_items(&self, hours: u32) -> Result<Vec<StalledItem>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT i.id, i.parent_id, coalesce(json_extract(e.data, '$.hold'), '')
             FROM backlog_items i
             JOIN events e ON e.id = (SELECT max(id) FROM events
                                      WHERE type = ?1 AND json_extract(data, '$.item') = i.id
                                        AND coalesce(json_extract(data, '$.shadow'), 0) = 0)
             WHERE {OPEN_WITHOUT_TASK}
               AND CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', e.at) AS INTEGER) >= ?2
             ORDER BY i.id"
        ))?;
        let rows =
            statement.query_map(params![EVENT_ITEM_HELD, i64::from(hours) * 3600], |row| {
                Ok(StalledItem {
                    item: row.get(0)?,
                    epic: row.get(1)?,
                    reason: row.get(2)?,
                })
            })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
