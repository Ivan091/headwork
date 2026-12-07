//! What the night runner reads and writes (`docs/decisions/2026-11-29-night-list.md`): the switch, the local hour, the
//! flagged items that may start, their claim, the claims never linked and how many are running.

use headwork_core::Actor;
use headwork_core::backlog::{BacklogActor, BacklogItem, ItemStatus, Target};
use headwork_core::night::NightSwitch;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

use crate::backlog::{
    BacklogMove, COLUMNS, EVENT_BACKLOG_MOVED, RawBacklogItem, analysis_block, check,
    item_analyzed, load, write_move,
};
use crate::{NOW, Store, StoreError};

/// The rows of `backlog_items t` the night runner may start: flagged, top-level, an agent's, in `backlog` or blocked
/// `decision`, and past their `not_before`.
const CANDIDATE: &str = "t.night_ok = 1 AND t.parent_id IS NULL AND t.owner = 'agent'
    AND (t.status = 'backlog' OR (t.status = 'blocked' AND t.blocked_reason = 'decision'))
    AND (t.not_before IS NULL OR t.not_before <= date('now', 'localtime'))";

/// The event of a night pass, or a store write inside it, that failed (`error`); the pass goes on where it can.
pub const EVENT_NIGHT_ERROR: &str = "night-error";

/// The event of a night pass that went through without an error after a failing one.
pub const EVENT_NIGHT_OK: &str = "night-ok";

/// The `reason` of the `backlog-moved` event of a night claim: what tells the night runner's claims from other moves
/// headwork makes into `in_progress` (an epic runner's claim, a spawn's link).
pub const NIGHT_CLAIM_REASON: &str = "night claim";

/// What a night claim found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NightClaim {
    /// The item moved to in progress as headwork with no task; the caller spawns a plain item's task and links it.
    Claimed(Box<BacklogItem>),
    /// The item is not to start now, and why: another pump took it, the user changed it, the limit is reached.
    Skipped(String),
}

fn running(conn: &Connection) -> Result<u32, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM backlog_items WHERE night_ok = 1 AND status = 'in_progress'",
        [],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// The switch while it holds: its word and the UTC time it holds until.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NightState {
    /// The held state.
    pub mode: NightSwitch,
    /// When the switch lapses, UTC.
    pub until: String,
}

impl Store {
    /// Whether the night runner already logged `error` since its last error-free pass, so it is not logged again.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn night_error_logged(&self, error: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1 AND json_extract(data, '$.error') = ?3
             AND id > coalesce((SELECT max(id) FROM events WHERE type = ?2), 0))",
            params![EVENT_NIGHT_ERROR, EVENT_NIGHT_OK, error],
            |row| row.get(0),
        )?)
    }

    /// The error of the newest night status event when that is an [`EVENT_NIGHT_ERROR`] (not followed by an
    /// [`EVENT_NIGHT_OK`]): the night runner is failing.
    ///
    /// # Errors
    ///
    /// Returns a read error, or the JSON error of a bad event.
    pub fn night_failing(&self) -> Result<Option<String>, StoreError> {
        let latest: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT type, data FROM events WHERE type IN (?1, ?2) ORDER BY id DESC LIMIT 1",
                params![EVENT_NIGHT_ERROR, EVENT_NIGHT_OK],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((_, data)) = latest.filter(|(kind, _)| kind == EVENT_NIGHT_ERROR) else {
            return Ok(None);
        };
        let data: serde_json::Value = serde_json::from_str(&data)?;
        Ok(Some(
            data.get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ))
    }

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

    /// The flagged items the night runner may start, in the backlog's order (`position`, then id): top-level, an
    /// agent's, in `backlog` or blocked `decision`,
    /// and past their `not_before`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn night_candidates(&self) -> Result<Vec<BacklogItem>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id
             WHERE {CANDIDATE} ORDER BY t.position, t.id"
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
        running(&self.conn)
    }

    /// Claims flagged item `id` for a night start: in one immediate transaction it reads the item again and moves it to
    /// in progress with no task, as headwork through the status guard, from the backlog or, for an item blocked by its
    /// analysis, by approving it (an unblock). It skips, changing nothing, unless the item is still a candidate (flagged,
    /// top-level, an agent's, past its `not_before`), analyzed, in the backlog or blocked by its analysis, and fewer than
    /// `max_running` (0: no limit) flagged items are in progress. A second pump then finds it in progress and skips it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn claim_night_item(
        &mut self,
        id: i64,
        max_running: u32,
        by: Actor,
    ) -> Result<NightClaim, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = load(&tx, id)?;
        let candidate: bool = tx.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM backlog_items t WHERE t.id = ?1 AND {CANDIDATE})"
            ),
            params![id],
            |row| row.get(0),
        )?;
        if !candidate {
            return Ok(NightClaim::Skipped(format!(
                "#{id} is {}, not a flagged item ready to start",
                item.draft.status.kind()
            )));
        }
        if !item_analyzed(&tx, &item)? {
            return Ok(NightClaim::Skipped(format!("#{id} was never analyzed")));
        }
        let review = item.draft.status.kind() == ItemStatus::Blocked;
        if review && !analysis_block(&tx, &item)? {
            return Ok(NightClaim::Skipped(format!(
                "#{id} is blocked, not by its analysis"
            )));
        }
        let now = running(&tx)?;
        if max_running != 0 && now >= max_running {
            return Ok(NightClaim::Skipped(format!(
                "{now} flagged items are in progress, max_running {max_running}"
            )));
        }
        let target = if review {
            Target::Unblock
        } else {
            Target::InProgress
        };
        let request = BacklogMove::new(target, BacklogActor::Headwork, by, true)
            .with_reason(Some(NIGHT_CLAIM_REASON));
        let step = match check(&tx, &item, &request) {
            Ok(step) => step,
            Err(StoreError::BacklogRefused { reason, .. }) => {
                return Ok(NightClaim::Skipped(format!("#{id}: {reason}")));
            }
            Err(error) => return Err(error),
        };
        let claimed = write_move(&tx, &item, &step, &request)?;
        tx.commit()?;
        Ok(NightClaim::Claimed(Box::new(claimed)))
    }

    /// The plain items the night runner claimed more than `grace_s` seconds ago that are still in progress with no task:
    /// top-level, not an epic, and the newest move of each into `in_progress` was headwork's night claim (reason
    /// [`NIGHT_CLAIM_REASON`]). The flag does not matter, so a claim whose flag the user cleared is still settled; an item a
    /// user moved there by hand, or that a later link or move took over, is not one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn stale_night_claims(&self, grace_s: u32) -> Result<Vec<i64>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT t.id FROM backlog_items t
                 JOIN events e ON e.id = (
                     SELECT max(id) FROM events WHERE type = ?1 AND json_extract(data, '$.item') = t.id
                     AND json_extract(data, '$.to') = 'in_progress')
                 WHERE t.parent_id IS NULL AND t.kind <> 'epic'
                 AND t.status = 'in_progress' AND t.task_id IS NULL
                 AND json_extract(e.data, '$.actor') = 'headwork'
                 AND json_extract(e.data, '$.reason') = ?3
                 AND e.at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?2 || ' seconds')
                 ORDER BY t.id",
            )?
            .query_map(params![EVENT_BACKLOG_MOVED, grace_s, NIGHT_CLAIM_REASON], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }
}
