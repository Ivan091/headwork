//! What the analysis runner reads and writes (`docs/backlog.md`, section 17a): the ideas never worked on that may get an
//! analyzer, how many analyzers live, and the claim that keeps two pumps from starting more than the cap.

use headwork_core::Actor;
use headwork_core::backlog::BacklogItem;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::backlog::{COLUMNS, EVENT_BACKLOG_MOVED, RawBacklogItem, load};
use crate::queries::insert_event;
use crate::{Store, StoreError};

/// The event of an analysis runner claim (`item`), written before the analyzer's spawn.
///
/// It holds a slot of `[dispatch] max_analyzers` until the spawn links the analyzer, or for [`CLAIM_HOLD_S`] seconds when
/// it never does.
pub const EVENT_ANALYSIS_CLAIMED: &str = "analysis-claimed";

/// The event of an analysis runner claim given back (`item`): another analyzer took the slot before the item's own started.
pub const EVENT_ANALYSIS_CLAIM_RELEASED: &str = "analysis-claim-released";

/// The event of an analysis runner pass, or a start inside it, that failed (`error`); the pass goes on where it can.
pub const EVENT_ANALYSIS_RUNNER_ERROR: &str = "analysis-runner-error";

/// The event of an analysis runner pass that went through without an error after a failing one.
pub const EVENT_ANALYSIS_RUNNER_OK: &str = "analysis-runner-ok";

/// The event of an analyzer start that failed after its claim (`item`, `error`, `launched`: whether its task existed and failed at
/// launch, which holds the other ideas of the project back).
///
/// It releases the claim's slot at once and keeps the item out of the runner's ideas for [`RETRY_AFTER_S`] seconds, so the
/// other ideas get their turn.
pub const EVENT_ANALYSIS_START_FAILED: &str = "analysis-start-failed";

/// How long a claim no analyzer took still holds its slot: a spawn takes seconds, so an older one was cut off.
pub const CLAIM_HOLD_S: u32 = 600;

/// How long an idea whose analyzer failed to start waits before the runner tries it again.
pub const RETRY_AFTER_S: u32 = 3600;

/// The rows of `backlog_items t` that are ideas the analysis runner may take: top-level, an agent's, in `backlog` (so not
/// paused, blocked or waiting on a dependency), past their `not_before`, every dependency done, and never worked on: no
/// move ever linked a task to it (an analyzer, a Start now, a spawn) and no analysis of it was ever logged. A grill Park
/// therefore never brings an idea back: the analysis it ends is logged. An idea whose start failed within
/// [`RETRY_AFTER_S`] seconds waits, and so does every idea of a project whose analyzer failed at launch that lately, until an
/// analyzer of the project starts: a worktree command that is broken would take them all.
const CANDIDATE: &str = "t.parent_id IS NULL AND t.owner = 'agent' AND t.status = 'backlog'
    AND (t.not_before IS NULL OR t.not_before <= date('now', 'localtime'))
    AND NOT EXISTS (SELECT 1 FROM backlog_deps d JOIN backlog_items o ON o.id = d.depends_on_id
                    WHERE d.item_id = t.id AND o.status <> 'done')
    AND NOT EXISTS (SELECT 1 FROM events e WHERE e.type = ?1 AND json_valid(e.data)
                    AND json_extract(e.data, '$.item') = t.id
                    AND (json_extract(e.data, '$.task') IS NOT NULL OR json_extract(e.data, '$.kind') = 'analysis'))
    AND NOT EXISTS (SELECT 1 FROM events f WHERE f.type = ?2
                    AND json_extract(f.data, '$.item') = t.id
                    AND f.at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?3 || ' seconds'))
    AND NOT EXISTS (SELECT 1 FROM events f JOIN backlog_items l ON l.id = json_extract(f.data, '$.item')
                    WHERE f.type = ?2 AND l.project = t.project AND json_extract(f.data, '$.launched')
                    AND f.at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?3 || ' seconds')
                    AND NOT EXISTS (SELECT 1 FROM events e JOIN tasks k ON k.id = json_extract(e.data, '$.task')
                                    WHERE e.type = ?1 AND e.id > f.id AND json_extract(e.data, '$.kind') = 'analyze'
                                    AND k.project = l.project AND k.state <> 'failed'))";

/// What an analysis claim found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisClaim {
    /// The slot is held for the item; the caller spawns its analyzer.
    Claimed,
    /// No analyzer is to start for the item now, and why: it is no longer an idea, the cap is reached.
    Skipped(String),
}

/// The analyzers that hold a slot: tasks not over that a move of kind `analyze` linked to an item, whoever started them,
/// plus claims younger than [`CLAIM_HOLD_S`] whose item no analyze move and no failed start followed; a claim of the item
/// `except` is left out.
fn holding(conn: &Connection, except: Option<i64>) -> Result<u32, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT
           (SELECT count(DISTINCT k.id) FROM events e JOIN tasks k ON k.id = json_extract(e.data, '$.task')
            WHERE e.type = ?1 AND json_valid(e.data) AND json_extract(e.data, '$.kind') = 'analyze'
            AND k.state NOT IN ('closed', 'dropped', 'failed'))
         + (SELECT count(*) FROM events c WHERE c.type = ?2
            AND c.at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?3 || ' seconds')
            AND json_extract(c.data, '$.item') IS NOT ?5
            AND NOT EXISTS (SELECT 1 FROM events e WHERE e.type = ?1 AND e.id > c.id AND json_valid(e.data)
                            AND json_extract(e.data, '$.item') = json_extract(c.data, '$.item')
                            AND json_extract(e.data, '$.kind') = 'analyze')
            AND NOT EXISTS (SELECT 1 FROM events f WHERE f.type IN (?4, ?6) AND f.id > c.id
                            AND json_extract(f.data, '$.item') = json_extract(c.data, '$.item')))",
        params![
            EVENT_BACKLOG_MOVED,
            EVENT_ANALYSIS_CLAIMED,
            CLAIM_HOLD_S,
            EVENT_ANALYSIS_START_FAILED,
            except,
            EVENT_ANALYSIS_CLAIM_RELEASED
        ],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Refuses an analyzer of item `id` while `max` others hold a slot. Its own claim does not count, so the runner that holds it is
/// stopped only by an analyzer that took the slot after the claim.
pub(crate) fn check_cap(conn: &Connection, id: i64, max: u32) -> Result<(), StoreError> {
    let others = holding(conn, Some(id))?;
    if others >= max {
        return Err(StoreError::AnalyzersFull { id, others, max });
    }
    Ok(())
}

fn is_candidate(conn: &Connection, id: i64) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM backlog_items t WHERE t.id = ?4 AND {CANDIDATE})"),
        params![
            EVENT_BACKLOG_MOVED,
            EVENT_ANALYSIS_START_FAILED,
            RETRY_AFTER_S,
            id
        ],
        |row| row.get(0),
    )?)
}

fn claimed_lately(conn: &Connection, id: i64) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM events c WHERE c.type = ?1 AND json_extract(c.data, '$.item') = ?2
         AND c.at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?3 || ' seconds')
         AND NOT EXISTS (SELECT 1 FROM events r WHERE r.type = ?4 AND r.id > c.id
                         AND json_extract(r.data, '$.item') = ?2))",
        params![
            EVENT_ANALYSIS_CLAIMED,
            id,
            CLAIM_HOLD_S,
            EVENT_ANALYSIS_CLAIM_RELEASED
        ],
        |row| row.get(0),
    )?)
}

impl Store {
    /// The ideas the analysis runner may take, in the backlog's order (`position`, then id): top-level, an agent's, in
    /// `backlog`, past their `not_before`, every dependency done, never worked on (no task ever linked, no analysis ever
    /// logged), and not waiting out a failed start. Whether headwork runs the item's project is the caller's to check.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analysis_candidates(&self) -> Result<Vec<BacklogItem>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id
             WHERE {CANDIDATE} ORDER BY t.position, t.id"
        ))?;
        let rows = statement.query_map(
            params![
                EVENT_BACKLOG_MOVED,
                EVENT_ANALYSIS_START_FAILED,
                RETRY_AFTER_S
            ],
            RawBacklogItem::read,
        )?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?.into_backlog_item(&self.conn)?);
        }
        Ok(items)
    }

    /// How many analyzers hold a slot of `[dispatch] max_analyzers`: live analyzers, whoever started them, and fresh claims
    /// no analyzer took yet.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analyzers_holding(&self) -> Result<u32, StoreError> {
        holding(&self.conn, None)
    }

    /// Claims a slot for the analyzer of item `id`: in one immediate transaction it reads the item again and logs
    /// [`EVENT_ANALYSIS_CLAIMED`] as `by`. It skips, writing nothing, unless the item is still an idea the runner may take,
    /// no fresh claim holds it already, and fewer than `max` (0: none at all) analyzers hold a slot. A second pump then
    /// counts the claim and stops at the cap.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn claim_analysis(
        &mut self,
        id: i64,
        max: u32,
        by: Actor,
    ) -> Result<AnalysisClaim, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = load(&tx, id)?;
        if !is_candidate(&tx, id)? {
            return Ok(AnalysisClaim::Skipped(format!(
                "#{id} is {}, not an idea never worked on",
                item.draft.status.kind()
            )));
        }
        if claimed_lately(&tx, id)? {
            return Ok(AnalysisClaim::Skipped(format!("#{id} is claimed already")));
        }
        let now = holding(&tx, None)?;
        if now >= max {
            return Ok(AnalysisClaim::Skipped(format!(
                "{now} analyzers hold a slot, max_analyzers {max}"
            )));
        }
        if let Some(why) = crate::column_limits::in_progress_refusal(&tx, by, "analysis", id, 0)? {
            tx.commit()?;
            return Ok(AnalysisClaim::Skipped(why));
        }
        insert_event(
            &tx,
            by,
            None,
            None,
            EVENT_ANALYSIS_CLAIMED,
            &serde_json::json!({ "item": id }),
        )?;
        tx.commit()?;
        Ok(AnalysisClaim::Claimed)
    }

    /// Gives the claim of item `id` back ([`EVENT_ANALYSIS_CLAIM_RELEASED`]): its slot is free, and the item may be claimed again.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn release_analysis_claim(&self, id: i64, by: Actor) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            by,
            None,
            None,
            EVENT_ANALYSIS_CLAIM_RELEASED,
            &serde_json::json!({ "item": id }),
        )
    }

    /// Records that the analyzer start of claimed item `id` failed with `error` ([`EVENT_ANALYSIS_START_FAILED`]): the claim's
    /// slot is free at once and the item waits [`RETRY_AFTER_S`] seconds.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn analysis_start_failed(
        &self,
        id: i64,
        error: &str,
        launched: bool,
        by: Actor,
    ) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            by,
            None,
            None,
            EVENT_ANALYSIS_START_FAILED,
            &serde_json::json!({ "item": id, "error": error, "launched": launched }),
        )
    }

    /// Whether a failed start is waited out: an [`EVENT_ANALYSIS_START_FAILED`] younger than [`RETRY_AFTER_S`] whose item is still
    /// in `backlog`, or whose task failed at launch, with no analyzer started since for the item or, after a failed launch, for
    /// its project. While one waits, a pass cannot tell the runner works again.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analysis_retry_waiting(&self) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events f JOIN backlog_items t ON t.id = json_extract(f.data, '$.item')
             WHERE f.type = ?1 AND (t.status = 'backlog' OR json_extract(f.data, '$.launched'))
             AND f.at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?2 || ' seconds')
             AND NOT EXISTS (SELECT 1 FROM events e JOIN tasks k ON k.id = json_extract(e.data, '$.task')
                             WHERE e.type = ?3 AND e.id > f.id AND json_extract(e.data, '$.kind') = 'analyze'
                             AND (json_extract(e.data, '$.item') = t.id
                                  OR (json_extract(f.data, '$.launched') AND k.project = t.project))
                             AND k.state <> 'failed'))",
            params![EVENT_ANALYSIS_START_FAILED, RETRY_AFTER_S, EVENT_BACKLOG_MOVED],
            |row| row.get(0),
        )?)
    }

    /// Whether the analysis runner already logged `error` since its last error-free pass, so it is not logged again.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analysis_runner_error_logged(&self, error: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1 AND json_extract(data, '$.error') = ?3
             AND id > coalesce((SELECT max(id) FROM events WHERE type = ?2), 0))",
            params![EVENT_ANALYSIS_RUNNER_ERROR, EVENT_ANALYSIS_RUNNER_OK, error],
            |row| row.get(0),
        )?)
    }

    /// Whether the newest analysis runner status event is an [`EVENT_ANALYSIS_RUNNER_ERROR`]: the runner is failing.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analysis_runner_failing(&self) -> Result<bool, StoreError> {
        let latest: Option<String> = self
            .conn
            .query_row(
                "SELECT type FROM events WHERE type IN (?1, ?2) ORDER BY id DESC LIMIT 1",
                params![EVENT_ANALYSIS_RUNNER_ERROR, EVENT_ANALYSIS_RUNNER_OK],
                |row| row.get(0),
            )
            .optional()?;
        Ok(latest.as_deref() == Some(EVENT_ANALYSIS_RUNNER_ERROR))
    }
}
