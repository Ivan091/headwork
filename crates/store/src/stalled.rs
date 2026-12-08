//! Items that wait for the user although their runner is running (`docs/backlog.md`, section 13): an epic child the runner
//! skipped ([`EVENT_CHILD_SKIPPED`]) and an item a live task has held for a long time ([`EVENT_ITEM_HELD`]).
//!
//! Both come from events logged once, so the tick reads them here each pass and keeps a standing finding while the item
//! still has no task.

use rusqlite::params;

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

impl Store {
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
