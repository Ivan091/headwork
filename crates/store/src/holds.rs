//! Start holds in the store (`docs/decisions/2026-12-07-start-holds.md`): the facts a task carries (`tasks.migration`,
//! `tasks.scene`), the facts of the live tasks, and the hold a start or a planned item meets.

use headwork_core::backlog::{HoldCandidate, HoldFacts, StartHold, TaskHolds, start_hold};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{Store, StoreError, TaskId};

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
    Ok(start_hold(
        &HoldCandidate::from(&candidate),
        &live_hold_facts(conn)?,
    ))
}

impl Store {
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
        let candidate = HoldCandidate {
            task: None,
            parent: None,
            project: project.to_owned(),
            holds: holds.clone(),
            integration_epic,
        };
        Ok(start_hold(&candidate, &live_hold_facts(&self.conn)?))
    }

    /// Stores the planned touches of `item`; an empty list clears them.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn set_item_touches(&mut self, item: i64, touches: &[String]) -> Result<(), StoreError> {
        let stored = (!touches.is_empty()).then(|| serde_json::json!(touches).to_string());
        self.conn.execute(
            "UPDATE backlog_items SET touches = ?2 WHERE id = ?1",
            params![item, stored],
        )?;
        Ok(())
    }

    /// The planned touches of `item`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn item_touches(&self, item: i64) -> Result<Vec<String>, StoreError> {
        let stored: Option<String> = self
            .conn
            .query_row(
                "SELECT touches FROM backlog_items WHERE id = ?1",
                params![item],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(stored
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    /// The planned touches of each live task of `project` that works on an item other than `except`, as
    /// `(<project>-<slug>, touches)`, for the shadow would-hold. A task that is queued or over, or whose item plans none, is
    /// left out.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_touches(
        &self,
        project: &str,
        except: i64,
    ) -> Result<Vec<(String, Vec<String>)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT DISTINCT t.project || '-' || t.slug, i.touches
             FROM tasks t
             JOIN item_tasks l ON l.task_id = t.id AND l.role IN ('worker', 'respawn', 'replan')
             JOIN backlog_items i ON i.id = l.item_id
             WHERE t.project = ?1 AND i.id <> ?2 AND i.touches IS NOT NULL
               AND t.state NOT IN ('queued', 'closed', 'dropped', 'failed')",
        )?;
        let rows = statement.query_map(params![project, except], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut live = Vec::new();
        for row in rows {
            let (name, text) = row?;
            if let Ok(touches) = serde_json::from_str::<Vec<String>>(&text) {
                live.push((name, touches));
            }
        }
        Ok(live)
    }

    /// Logs [`EVENT_ITEM_HELD`] as a shadow would-hold (`"shadow": true`): `item` plans touches that overlap those of the live
    /// task `holder`. Nothing is refused. Skipped when the newest such event of the item says the same.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn log_item_would_hold(
        &mut self,
        actor: headwork_core::Actor,
        item: i64,
        holder: &str,
        mine: &str,
        theirs: &str,
    ) -> Result<bool, StoreError> {
        let data = serde_json::json!({
            "item": item,
            "holder": holder,
            "shadow": true,
            "hold": format!("would hold: task {holder} touches {theirs}, this item touches {mine}"),
        });
        let last: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM events WHERE type = ?1 AND json_extract(data, '$.item') = ?2
                   AND json_extract(data, '$.shadow') = 1 ORDER BY id DESC LIMIT 1",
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
                "SELECT data FROM events WHERE type = ?1 AND json_extract(data, '$.item') = ?2
               AND coalesce(json_extract(data, '$.shadow'), 0) = 0 ORDER BY id DESC LIMIT 1",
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
