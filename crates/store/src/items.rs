//! What the item runner reads and writes (`docs/backlog.md`, section 17): the items with the user's go that may start,
//! their claim, the claims never linked and how many are running.

use headwork_core::Actor;
use headwork_core::backlog::{BacklogActor, BacklogItem, ItemKind, ItemStatus, Target};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::backlog::{
    BacklogMove, COLUMNS, EVENT_BACKLOG_MOVED, RawBacklogItem, analysis_block, check,
    item_analyzed, load, write_move,
};
use crate::{Store, StoreError};

/// The rows of `backlog_items t` the item runner may start: with the user's go, top-level, an agent's, in `backlog` or
/// blocked `decision`, and past their `not_before`.
const CANDIDATE: &str = "t.go_at IS NOT NULL AND t.parent_id IS NULL AND t.owner = 'agent'
    AND (t.status = 'backlog' OR (t.status = 'blocked' AND t.blocked_reason = 'decision'))
    AND (t.not_before IS NULL OR t.not_before <= date('now', 'localtime'))";

/// The event of an item runner pass, or a store write inside it, that failed (`error`); the pass goes on where it can.
pub const EVENT_ITEM_RUNNER_ERROR: &str = "item-runner-error";

/// The event of an item runner pass that went through without an error after a failing one.
pub const EVENT_ITEM_RUNNER_OK: &str = "item-runner-ok";

/// The `reason` of the `backlog-moved` event of an item claim: what tells the item runner's claims from other moves
/// headwork makes into `in_progress` (an epic runner's claim, a spawn's link).
pub const ITEM_CLAIM_REASON: &str = "item claim";

/// The reason the night runner's claims carried before the item runner replaced it; a stale one is still settled.
const OLD_CLAIM_REASON: &str = "night claim";

/// What an item claim found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemClaim {
    /// The item moved to in progress as headwork with no task; the caller spawns a plain item's task and links it.
    Claimed(Box<BacklogItem>),
    /// The item is not to start now, and why: another pump took it, the user changed it, the limit is reached.
    Skipped(String),
}

impl Store {
    /// Whether the item runner already logged `error` since its last error-free pass, so it is not logged again.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn item_runner_error_logged(&self, error: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1 AND json_extract(data, '$.error') = ?3
             AND id > coalesce((SELECT max(id) FROM events WHERE type = ?2), 0))",
            params![EVENT_ITEM_RUNNER_ERROR, EVENT_ITEM_RUNNER_OK, error],
            |row| row.get(0),
        )?)
    }

    /// The error of the newest item runner status event when that is an [`EVENT_ITEM_RUNNER_ERROR`] (not followed by an
    /// [`EVENT_ITEM_RUNNER_OK`]): the item runner is failing.
    ///
    /// # Errors
    ///
    /// Returns a read error, or the JSON error of a bad event.
    pub fn item_runner_failing(&self) -> Result<Option<String>, StoreError> {
        let latest: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT type, data FROM events WHERE type IN (?1, ?2) ORDER BY id DESC LIMIT 1",
                params![EVENT_ITEM_RUNNER_ERROR, EVENT_ITEM_RUNNER_OK],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((_, data)) = latest.filter(|(kind, _)| kind == EVENT_ITEM_RUNNER_ERROR) else {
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

    /// The items with the user's go the item runner may start, in the backlog's order (`position`, then id): top-level,
    /// an agent's, in `backlog` or blocked `decision`, and past their `not_before`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn go_candidates(&self) -> Result<Vec<BacklogItem>, StoreError> {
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

    /// Claims item `id` for a start by the item runner: in one immediate transaction it reads the item again and moves it to
    /// in progress with no task, as headwork through the status guard, from the backlog or, for an item blocked by its
    /// analysis, by approving it (an unblock). It skips, changing nothing but the `wip-full` log of a full column, unless
    /// the item is still a candidate (with the go, top-level, an agent's, past its `not_before`), analyzed, in the backlog or
    /// blocked by its analysis, and, for a plain item,
    /// the In progress column has room (the bound of the column limit, read inside the transaction). A second pump then finds
    /// it in progress and skips it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn claim_item(&mut self, id: i64, by: Actor) -> Result<ItemClaim, StoreError> {
        self.claim_item_within(id, by, 0)
    }

    /// [`Store::claim_item`] that also skips when the item's project already holds `per_project` In progress cards (0: no
    /// per-project limit).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn claim_item_within(
        &mut self,
        id: i64,
        by: Actor,
        per_project: u32,
    ) -> Result<ItemClaim, StoreError> {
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
            return Ok(ItemClaim::Skipped(format!(
                "#{id} is {}, not an item with the go ready to start",
                item.draft.status.kind()
            )));
        }
        if !item_analyzed(&tx, &item)? {
            return Ok(ItemClaim::Skipped(format!("#{id} was never analyzed")));
        }
        let review = item.draft.status.kind() == ItemStatus::Blocked;
        if review && !analysis_block(&tx, &item)? {
            return Ok(ItemClaim::Skipped(format!(
                "#{id} is blocked, not by its analysis"
            )));
        }
        if item.kind != ItemKind::Epic
            && let Some(why) =
                crate::column_limits::in_progress_refusal(&tx, by, "item", id, per_project)?
        {
            tx.commit()?;
            return Ok(ItemClaim::Skipped(why));
        }
        let target = if review {
            Target::Unblock
        } else {
            Target::InProgress
        };
        let request = BacklogMove::new(target, BacklogActor::Headwork, by, true)
            .with_reason(Some(ITEM_CLAIM_REASON));
        let step = match check(&tx, &item, &request) {
            Ok(step) => step,
            Err(StoreError::BacklogRefused { reason, .. }) => {
                return Ok(ItemClaim::Skipped(format!("#{id}: {reason}")));
            }
            Err(error) => return Err(error),
        };
        let claimed = write_move(&tx, &item, &step, &request)?;
        tx.commit()?;
        Ok(ItemClaim::Claimed(Box::new(claimed)))
    }

    /// The plain items the item runner claimed more than `grace_s` seconds ago that are still in progress with no task:
    /// top-level, not an epic, and the newest move of each into `in_progress` was headwork's item claim (reason
    /// [`ITEM_CLAIM_REASON`], or the night runner's old one). The go does not matter, so a claim whose go the user took back
    /// is still settled; an item a user moved there by hand, or that a later link or move took over, is not one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn stale_item_claims(&self, grace_s: u32) -> Result<Vec<i64>, StoreError> {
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
                 AND json_extract(e.data, '$.reason') IN (?3, ?4)
                 AND e.at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?2 || ' seconds')
                 ORDER BY t.id",
            )?
            .query_map(params![EVENT_BACKLOG_MOVED, grace_s, ITEM_CLAIM_REASON, OLD_CLAIM_REASON], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }
}
