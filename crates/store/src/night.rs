//! What the night runner reads and writes (`docs/decisions/2026-11-29-night-list.md`): the switch, the local hour, the
//! flagged items that may start and how many are running.

use headwork_core::backlog::BacklogItem;
use headwork_core::night::NightSwitch;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::backlog::{COLUMNS, RawBacklogItem};
use crate::{NOW, Store, StoreError};

/// The switch while it holds: its word and the UTC time it holds until.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NightState {
    /// The held state.
    pub mode: NightSwitch,
    /// When the switch lapses, UTC.
    pub until: String,
}

impl Store {
    /// The night switch while its `until` is in the future; none once it lapsed or when it was never set.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn night_switch(&self) -> Result<Option<NightState>, StoreError> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                &format!("SELECT mode, until FROM night_switch WHERE id = 1 AND until > {NOW}"),
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(mode, until)| {
            NightSwitch::parse(&mode).map(|mode| NightState { mode, until })
        }))
    }

    /// Holds night `mode` until the next `until_hour` on the local clock: today at that hour when the local hour is before
    /// it, else tomorrow. Returns the state set.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn set_night_switch(
        &self,
        mode: NightSwitch,
        until_hour: u8,
    ) -> Result<NightState, StoreError> {
        let until: String = self.conn.query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ',
                    date('now', 'localtime', CASE WHEN CAST(strftime('%H', 'now', 'localtime') AS INTEGER) < ?1
                                                  THEN '+0 day' ELSE '+1 day' END)
                    || ' ' || printf('%02d:00:00', ?1), 'utc')",
            params![until_hour],
            |row| row.get(0),
        )?;
        self.conn.execute(
            &format!(
                "INSERT INTO night_switch (id, mode, until, set_at) VALUES (1, ?1, ?2, {NOW})
                 ON CONFLICT(id) DO UPDATE SET mode = ?1, until = ?2, set_at = {NOW}"
            ),
            params![mode.as_str(), until],
        )?;
        Ok(NightState { mode, until })
    }

    /// The local clock's hour, 0 to 23.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn local_hour(&self) -> Result<u8, StoreError> {
        let hour: i64 = self.conn.query_row(
            "SELECT CAST(strftime('%H', 'now', 'localtime') AS INTEGER)",
            [],
            |row| row.get(0),
        )?;
        Ok(u8::try_from(hour).unwrap_or(0))
    }

    /// The flagged items the night runner may start, in id order: top-level, an agent's, in `backlog` or blocked `decision`,
    /// and past their `not_before`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn night_candidates(&self) -> Result<Vec<BacklogItem>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id
             WHERE t.night_ok = 1 AND t.parent_id IS NULL AND t.owner = 'agent'
               AND (t.status = 'backlog' OR (t.status = 'blocked' AND t.blocked_reason = 'decision'))
               AND (t.not_before IS NULL OR t.not_before <= date('now', 'localtime'))
             ORDER BY t.id"
        ))?;
        let rows = statement.query_map([], RawBacklogItem::read)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?.into_backlog_item(&self.conn)?);
        }
        Ok(items)
    }

    /// How many flagged items are `in_progress`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn night_running(&self) -> Result<u32, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM backlog_items WHERE night_ok = 1 AND status = 'in_progress'",
            [],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }
}
