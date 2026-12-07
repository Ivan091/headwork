//! Start holds in the store (`docs/decisions/2026-12-07-start-holds.md`): the facts a task carries (`tasks.migration`,
//! `tasks.scene`), the facts of the live tasks, and the hold a start or a planned item meets.

use headwork_core::backlog::{HoldFacts, StartHold, TaskHolds, start_hold};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{NOW, Store, StoreError, TaskId};

/// The event the runners log, once per item and holder, when a planned item is held by a live task.
pub const EVENT_ITEM_HELD: &str = "item-held";

const FACT_COLUMNS: &str = "t.id, t.parent_id, t.project, t.slug, t.migration, t.scene,
                (SELECT b.epic_id FROM task_bases b WHERE b.task_id = t.id)";

fn facts_row(row: &Row<'_>) -> rusqlite::Result<HoldFacts> {
    let project: String = row.get(2)?;
    let slug: String = row.get(3)?;
    let scene: Option<String> = row.get(5)?;
    Ok(HoldFacts {
        id: row.get(0)?,
        parent: row.get(1)?,
        name: format!("{project}-{slug}"),
        project,
        holds: TaskHolds::new(row.get(4)?, scene.as_deref()),
        integration_epic: row.get(6)?,
    })
}

/// The facts of every task that is neither queued nor over, the tasks a start can be held by.
pub(crate) fn live_hold_facts(conn: &Connection) -> Result<Vec<HoldFacts>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT {FACT_COLUMNS} FROM tasks t WHERE t.state NOT IN ('queued', 'closed', 'dropped', 'failed')"
    ))?;
    let rows = statement.query_map([], facts_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn task_hold_facts(conn: &Connection, id: TaskId) -> Result<HoldFacts, StoreError> {
    conn.query_row(
        &format!("SELECT {FACT_COLUMNS} FROM tasks t WHERE t.id = ?1"),
        params![id.0],
        facts_row,
    )
    .optional()?
    .ok_or(StoreError::UnknownTask(id.0))
}

/// The hold that keeps task `id` from starting, if any.
pub(crate) fn hold_of_task(conn: &Connection, id: TaskId) -> Result<Option<StartHold>, StoreError> {
    let candidate = task_hold_facts(conn, id)?;
    if !candidate.holds.migration && candidate.holds.scene.is_none() {
        return Ok(None);
    }
    Ok(start_hold(&candidate, &live_hold_facts(conn)?))
}

impl Store {
    /// Records what task `id` plans that can collide with another task: a store migration, a me-sim scene.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownTask`] when there is no such task, or a write error.
    pub fn set_task_holds(&mut self, id: TaskId, holds: &TaskHolds) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            &format!(
                "UPDATE tasks SET migration = ?2, scene = ?3, updated_at = {NOW} WHERE id = ?1"
            ),
            params![id.0, holds.migration, holds.scene],
        )?;
        if changed == 0 {
            return Err(StoreError::UnknownTask(id.0));
        }
        Ok(())
    }

    /// The hold a planned item would meet if its task started now: `project`, what it plans, and the epic it is a child of
    /// while that epic runs on an integration branch (`None` for an item outside one). `None` when nothing holds it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn item_hold(
        &self,
        project: &str,
        holds: &TaskHolds,
        integration_epic: Option<i64>,
    ) -> Result<Option<StartHold>, StoreError> {
        if !holds.migration && holds.scene.is_none() {
            return Ok(None);
        }
        let candidate = HoldFacts {
            id: 0,
            parent: None,
            name: String::new(),
            project: project.to_owned(),
            holds: holds.clone(),
            integration_epic,
        };
        Ok(start_hold(&candidate, &live_hold_facts(&self.conn)?))
    }

    /// Whether `epic` runs on an integration branch.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn epic_has_branch(&self, epic: i64) -> Result<bool, StoreError> {
        Ok(crate::integration::read_epic_branch(&self.conn, epic)?.is_some())
    }

    /// Logs [`EVENT_ITEM_HELD`] for `item` held by `hold`, unless the newest such event of the item says the same.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn log_item_held(
        &mut self,
        actor: headwork_core::Actor,
        item: i64,
        hold: &StartHold,
    ) -> Result<bool, StoreError> {
        let data =
            serde_json::json!({ "item": item, "holder": hold.holder, "hold": hold.to_string() });
        let last: Option<String> = self
            .conn
            .query_row(
            "SELECT data FROM events WHERE type = ?1 AND json_extract(data, '$.item') = ?2 ORDER BY id DESC LIMIT 1",
            params![EVENT_ITEM_HELD, item],
            |row| row.get(0),
            )
            .optional()?;
        let same = last
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|last| last == data);
        if same {
            return Ok(false);
        }
        crate::queries::insert_event(&self.conn, actor, None, None, EVENT_ITEM_HELD, &data)?;
        Ok(true)
    }
}
