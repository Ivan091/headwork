//! Reviews, their node runs and their findings (`docs/review-flows.md`, section 7).
//!
//! Every state change goes through [`headwork_core::review::apply`]; the store counts the facts its guards read from the
//! findings, and the caller adds the ones only the flow can tell (the round complete, another round due).

use std::collections::BTreeSet;

use headwork_core::backlog::OutputKind;
use headwork_core::review::{
    Instance, Level, NodeId, Progress, ReviewFacts, ReviewRefusal, ReviewTrigger,
};
use headwork_core::usage::short_count;
use headwork_core::{
    Actor, FindingVerdict, NodeState, Resolution, ReviewOutcome, ReviewState, Severity,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;

use crate::outputs::{NewOutput, add_output_in, task_items_in};
use crate::queries::insert_event;
use crate::records::TaskId;
use crate::review_yield::{note_yield_end_in, note_yield_reopened_in, note_yield_start_in};
use crate::{NOW, Store, StoreError};

/// The event a new review logs.
pub const EVENT_REVIEW_REQUESTED: &str = "review-requested";

/// The event a review logs when its reviewer part is replaced.
pub const EVENT_REVIEW_RESPAWNED: &str = "review-respawned";

/// The event logged on the implementing lead once its review's reviewer part has left the queue, with the seconds it
/// waited there.
pub const EVENT_REVIEW_QUEUED: &str = "review-queued";

/// The event type of one change of a finding's resolution.
pub const EVENT_REVIEW_FINDING: &str = "review-finding";

/// Who moved a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingBy {
    /// The implementing lead, answering a delivered finding.
    Lead,
    /// The reviewer lead, ruling on a fix or a dispute.
    Reviewer,
    /// The watchdog tick, settling what nobody answered.
    Tick,
    /// The user.
    User,
}

impl FindingBy {
    /// The word stored in the event.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lead => "lead",
            Self::Reviewer => "reviewer",
            Self::Tick => "tick",
            Self::User => "user",
        }
    }
}

/// One `review-finding` event, read back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FindingEvent {
    /// The finding.
    pub finding: i64,
    /// The review round the change happened in.
    pub round: u8,
    /// The resolution before, none on first delivery.
    pub from: Option<String>,
    /// The resolution after.
    pub to: String,
    /// The note given with the change.
    pub note: Option<String>,
    /// Who moved it.
    pub by: String,
    /// When.
    pub at: String,
}

/// A review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewRow {
    /// The row id.
    pub id: i64,
    /// The implementing lead's task.
    pub task_id: TaskId,
    /// The reviewer lead's part, once started.
    pub part_id: Option<TaskId>,
    /// The flow's name.
    pub flow: String,
    /// The level.
    pub level: Level,
    /// The user's focus; empty when none.
    pub focus: String,
    /// The commit the diff starts at.
    pub base_sha: Option<String>,
    /// The commit under review.
    pub head_sha: Option<String>,
    /// The head the current round's nodes review: pinned at start, moved to `head_sha` when a new round starts.
    pub reviewed_sha: Option<String>,
    /// The head the previous round reviewed, where a later round's diff starts; `None` in round 1, and in a later
    /// round of a review started before migration 0029 (that round reviews the whole branch).
    pub round_base_sha: Option<String>,
    /// Whether the implementing lead's `HEAD` had moved past `head_sha` when this round was delivered; the next round
    /// starting resets it.
    pub late_commits: bool,
    /// How many times the reviewer part was replaced after it died or stalled.
    pub respawns: u32,
    /// The round, from 1.
    pub round: u8,
    /// Where it is.
    pub state: ReviewState,
    /// When the user asked for it.
    pub requested_at: String,
    /// When it finished or was cancelled.
    pub finished_at: Option<String>,
}

/// A finding a node returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FindingRow {
    /// The row id, the number the implementing lead answers by.
    pub id: i64,
    /// The review.
    pub review_id: i64,
    /// The round it came from.
    pub round: u8,
    /// The node that reported it.
    pub node: String,
    /// The file, if it names one.
    pub file: Option<String>,
    /// The line, if it names one.
    pub line: Option<u32>,
    /// How much it weighs.
    pub severity: Severity,
    /// What is wrong.
    pub summary: String,
    /// The concrete failing scenario.
    pub scenario: String,
    /// What the verify stage concluded, if it ran.
    pub verdict: Option<FindingVerdict>,
    /// Where it stands with the implementing lead, once delivered.
    pub resolution: Option<Resolution>,
    /// The lead's or reviewer's note on the resolution.
    pub note: Option<String>,
    /// The reviewer lead already argued back once on its dispute.
    pub argued: bool,
}

/// A finding to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFinding<'a> {
    /// The file.
    pub file: Option<&'a str>,
    /// The line.
    pub line: Option<u32>,
    /// How much it weighs.
    pub severity: Severity,
    /// What is wrong.
    pub summary: &'a str,
    /// The failing scenario.
    pub scenario: &'a str,
}

/// How many findings wait on whom.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct FindingCounts {
    /// Open, fix rejected, or kept by the user: the implementing lead's turn.
    pub awaiting_lead: u32,
    /// Fixed or disputed with no verdict yet: the reviewer lead's turn.
    pub awaiting_verdict: u32,
    /// Put to the user, unanswered.
    pub asked: u32,
    /// Fixed this round (a fix accepted or still awaiting its verdict).
    pub fixed: u32,
    /// Of those, the important ones: only they make another round due.
    pub fixed_important: u32,
}

impl FindingCounts {
    /// The guard facts these counts give, with the two only the flow can tell.
    #[must_use]
    pub const fn facts(self, round_complete: bool, round_due: bool) -> ReviewFacts {
        ReviewFacts {
            round_complete,
            awaiting_lead: self.awaiting_lead,
            awaiting_verdict: self.awaiting_verdict,
            asked: self.asked,
            round_due,
        }
    }
}

/// An open review in one line's worth of numbers, for `board` and `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewSummary {
    /// The review.
    pub id: i64,
    /// The flow.
    pub flow: String,
    /// The level.
    pub level: Level,
    /// The round.
    pub round: u8,
    /// Where it is.
    pub state: ReviewState,
    /// Node instances of the round that are over, done or failed.
    pub nodes_over: u32,
    /// Node instances of the round that run.
    pub nodes_running: u32,
    /// Findings so far, over every round up to the current one.
    pub findings: u32,
    /// The fresh tokens the reviewer lead and its subagents spent: input, cache writes and output, cache reads left
    /// out.
    pub tokens: u64,
}

impl std::fmt::Display for ReviewSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "review {} {}, level {}, round {}: {}, {} node(s) over, {} running, {} finding(s) · {} tokens",
            self.id,
            self.flow,
            self.level,
            self.round,
            self.state,
            self.nodes_over,
            self.nodes_running,
            self.findings,
            short_count(self.tokens)
        )
    }
}

/// Why a review was not recorded or moved.
#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The task already has an open review.
    #[error("review {id} of this task is still {state}; finish it before asking for another")]
    Running {
        /// The open review.
        id: i64,
        /// Its state.
        state: ReviewState,
    },
    /// No review with this id.
    #[error("no review with id {0}")]
    Unknown(i64),
    /// The state machine refused.
    #[error("review {id}: {refusal}")]
    Refused {
        /// The review.
        id: i64,
        /// Why.
        #[source]
        refusal: ReviewRefusal,
    },
}

impl From<rusqlite::Error> for ReviewError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(StoreError::Sqlite(error))
    }
}

const REVIEW_COLUMNS: &str = "id, task_id, part_id, flow, level, focus, base_sha, head_sha, round, state, requested_at, finished_at, \
     reviewed_sha, round_base_sha, late_commits, respawns";

type RawReview = (
    i64,
    i64,
    Option<i64>,
    String,
    i64,
    String,
    [Option<String>; 4],
    i64,
    String,
    String,
    Option<String>,
    bool,
    i64,
);

fn read_review(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawReview> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        [row.get(6)?, row.get(7)?, row.get(12)?, row.get(13)?],
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get::<_, i64>(14)? != 0,
        row.get(15)?,
    ))
}

fn small(value: i64) -> Result<u8, StoreError> {
    u8::try_from(value).map_err(|_| StoreError::OutOfRange(value))
}

fn into_review(raw: RawReview) -> Result<ReviewRow, StoreError> {
    let (
        id,
        task,
        part,
        flow,
        level,
        focus,
        [base_sha, head_sha, reviewed_sha, round_base_sha],
        round,
        state,
        requested_at,
        finished_at,
        late_commits,
        respawns,
    ) = raw;
    Ok(ReviewRow {
        id,
        task_id: TaskId(task),
        part_id: part.map(TaskId),
        flow,
        level: Level::from_number(small(level)?).ok_or(StoreError::OutOfRange(level))?,
        focus,
        base_sha,
        head_sha,
        reviewed_sha,
        round_base_sha,
        late_commits,
        respawns: u32::try_from(respawns).map_err(|_| StoreError::OutOfRange(respawns))?,
        round: small(round)?,
        state: state.parse()?,
        requested_at,
        finished_at,
    })
}

const FINDING_COLUMNS: &str = "id, review_id, round, node, file, line, severity, summary, scenario, verdict, resolution, note, argued";

type RawFinding = (
    i64,
    i64,
    i64,
    String,
    Option<String>,
    Option<i64>,
    String,
    String,
    String,
    (Option<String>, Option<String>),
    Option<String>,
    bool,
);

fn read_finding(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawFinding> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        (row.get(9)?, row.get(10)?),
        row.get(11)?,
        row.get(12)?,
    ))
}

fn into_finding(raw: RawFinding) -> Result<FindingRow, StoreError> {
    let (
        id,
        review_id,
        round,
        node,
        file,
        line,
        severity,
        summary,
        scenario,
        (verdict, resolution),
        remark,
        argued,
    ) = raw;
    Ok(FindingRow {
        id,
        review_id,
        round: small(round)?,
        node,
        file,
        line: line
            .map(|n| u32::try_from(n).map_err(|_| StoreError::OutOfRange(n)))
            .transpose()?,
        severity: severity.parse()?,
        summary,
        scenario,
        verdict: verdict.map(|word| word.parse()).transpose()?,
        resolution: resolution.map(|word| word.parse()).transpose()?,
        note: remark,
        argued,
    })
}

pub(crate) fn note_review_queued_in(
    conn: &Connection,
    id: i64,
    actor: Actor,
) -> Result<(), StoreError> {
    let Some(review) = review_in(conn, id)? else {
        return Ok(());
    };
    let Some(part) = review.part_id else {
        return Ok(());
    };
    let left_queue: Option<bool> = conn
        .query_row(
            "SELECT state != 'queued' FROM tasks WHERE id = ?1",
            params![part.0],
            |row| row.get(0),
        )
        .optional()?;
    if left_queue != Some(true) {
        return Ok(());
    }
    let logged: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = ?2 AND json_extract(data, '$.part') = ?3)",
        params![review.task_id.0, EVENT_REVIEW_QUEUED, part.0],
        |row| row.get(0),
    )?;
    if logged {
        return Ok(());
    }
    let queued_s: i64 = conn.query_row(
        "SELECT COALESCE((
             SELECT MAX(0, CAST(ROUND((julianday(MIN(e.at)) - julianday(t.queued_at)) * 86400) AS INTEGER))
             FROM events e
             WHERE e.task_id = t.id AND e.type = 'transition' AND json_extract(e.data, '$.to') = 'spawning'
         ), 0)
         FROM tasks t WHERE t.id = ?1",
        params![part.0],
        |row| row.get(0),
    )?;
    insert_event(
        conn,
        actor,
        Some(review.task_id),
        None,
        EVENT_REVIEW_QUEUED,
        &serde_json::json!({ "review": id, "part": part.0, "queued_s": queued_s }),
    )
}

pub(crate) fn open_review_of_part_in(
    conn: &Connection,
    part: TaskId,
) -> Result<Option<ReviewRow>, StoreError> {
    let raw = conn
        .query_row(
            &format!(
                "SELECT {REVIEW_COLUMNS} FROM reviews WHERE part_id = ?1
                 AND state NOT IN ('done', 'cancelled', 'failed') ORDER BY id DESC LIMIT 1"
            ),
            params![part.0],
            read_review,
        )
        .optional()?;
    raw.map(into_review).transpose()
}

fn review_in(conn: &Connection, id: i64) -> Result<Option<ReviewRow>, StoreError> {
    conn.query_row(
        &format!("SELECT {REVIEW_COLUMNS} FROM reviews WHERE id = ?1"),
        params![id],
        read_review,
    )
    .optional()?
    .map(into_review)
    .transpose()
}

fn open_review_in(conn: &Connection, task: TaskId) -> Result<Option<ReviewRow>, StoreError> {
    conn.query_row(
        &format!(
            "SELECT {REVIEW_COLUMNS} FROM reviews WHERE (task_id = ?1 OR part_id = ?1) \
             AND state NOT IN ('done', 'cancelled', 'failed') ORDER BY id DESC LIMIT 1"
        ),
        params![task.0],
        read_review,
    )
    .optional()?
    .map(into_review)
    .transpose()
}

/// The findings that make another round due and earn their node a rerun in it: important, delivered and fixed (the fix
/// accepted or still awaiting its verdict). One definition for [`FindingCounts::fixed_important`] and
/// [`Store::fixed_important_nodes`], so the two never drift.
const FIXED_IMPORTANT: &str = "resolution IN ('fixed', 'fix-accepted') AND severity = 'important'";

fn count_of(conn: &Connection, review: &ReviewRow, sql: &str) -> Result<u32, StoreError> {
    let n: i64 = conn.query_row(sql, params![review.id, review.round], |row| row.get(0))?;
    u32::try_from(n).map_err(|_| StoreError::OutOfRange(n))
}

fn counts_in(conn: &Connection, review: &ReviewRow) -> Result<FindingCounts, StoreError> {
    let count = |sql: &str| count_of(conn, review, sql);
    Ok(FindingCounts {
        awaiting_lead: count(
            "SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND round <= ?2 \
             AND resolution IN ('open', 'fix-rejected', 'user-kept', 'reviewer-kept')",
        )?,
        awaiting_verdict: count(
            "SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND round <= ?2 \
             AND resolution IN ('fixed', 'disputed')",
        )?,
        asked: count(
            "SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND round <= ?2 AND resolution = 'asked'",
        )?,
        fixed: count(
            "SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND round = ?2 \
             AND resolution IN ('fixed', 'fix-accepted')",
        )?,
        fixed_important: count(&format!(
            "SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND round = ?2 AND {FIXED_IMPORTANT}"
        ))?,
    })
}

/// The fresh tokens (input, cache writes, output) of usage rows, per response and summed by day, whose task matches
/// `which`, a condition on `task_id` with one parameter.
fn fresh_tokens_in(conn: &Connection, which: &str, key: i64) -> Result<u64, StoreError> {
    let sum: i64 = conn.query_row(
        &format!(
            "SELECT COALESCE(SUM(input + cache_write_5m + cache_write_1h + output), 0) FROM (
                 SELECT task_id, input, cache_write_5m, cache_write_1h, output FROM usage
                 UNION ALL
                 SELECT task_id, input, cache_write_5m, cache_write_1h, output FROM usage_daily
             ) WHERE {which}"
        ),
        params![key],
        |row| row.get(0),
    )?;
    u64::try_from(sum).map_err(|_| StoreError::OutOfRange(sum))
}

fn node_state_in(
    tx: &Transaction<'_>,
    review: &ReviewRow,
    instance: &Instance,
) -> Result<Option<NodeState>, StoreError> {
    tx.query_row(
        "SELECT state FROM review_nodes WHERE review_id = ?1 AND round = ?2 AND node = ?3 AND item = ?4",
        params![review.id, review.round, instance.node.as_str(), instance.item],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|word| word.parse().map_err(StoreError::from))
    .transpose()
}

impl Store {
    /// Records a review the user asked for, in state `requested`, with its event.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Running`] when the task already has an open review, or a store error.
    pub fn request_review(
        &mut self,
        task: TaskId,
        flow: &str,
        level: Level,
        focus: &str,
        actor: Actor,
    ) -> Result<ReviewRow, ReviewError> {
        let tx = self.conn.transaction()?;
        if let Some(open) = open_review_in(&tx, task)? {
            return Err(ReviewError::Running {
                id: open.id,
                state: open.state,
            });
        }
        tx.execute(
            &format!(
                "INSERT INTO reviews (task_id, flow, level, focus, state, requested_at) \
                 VALUES (?1, ?2, ?3, ?4, 'requested', {NOW})"
            ),
            params![task.0, flow, level.number(), focus],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "UPDATE tasks SET review_plan = NULL WHERE id = ?1",
            params![task.0],
        )?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_REVIEW_REQUESTED,
            &serde_json::json!({ "review": id, "flow": flow, "level": level.number(), "focus": focus }),
        )?;
        let row = review_in(&tx, id)?.ok_or(ReviewError::Unknown(id))?;
        tx.commit()?;
        Ok(row)
    }

    /// A review by id.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn review(&self, id: i64) -> Result<Option<ReviewRow>, StoreError> {
        review_in(&self.conn, id)
    }

    /// The open review of a task, found from the implementing lead's task or the reviewer lead's part.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn open_review(&self, task: TaskId) -> Result<Option<ReviewRow>, StoreError> {
        open_review_in(&self.conn, task)
    }

    /// The open review a task leads, summed up for `board` and `status`; `None` when it leads none.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn review_summary(&self, task: TaskId) -> Result<Option<ReviewSummary>, StoreError> {
        let Some(review) =
            open_review_in(&self.conn, task)?.filter(|review| review.task_id == task)
        else {
            return Ok(None);
        };
        let count = |sql: &str| count_of(&self.conn, &review, sql);
        Ok(Some(ReviewSummary {
            id: review.id,
            flow: review.flow.clone(),
            level: review.level,
            round: review.round,
            state: review.state,
            nodes_over: count(
                "SELECT COUNT(*) FROM review_nodes WHERE review_id = ?1 AND round = ?2 AND state IN ('done', 'failed')",
            )?,
            nodes_running: count(
                "SELECT COUNT(*) FROM review_nodes WHERE review_id = ?1 AND round = ?2 AND state = 'running'",
            )?,
            findings: count(
                "SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND round <= ?2",
            )?,
            tokens: match review.part_id {
                Some(part) => fresh_tokens_in(&self.conn, "task_id = ?1", part.0)?,
                None => 0,
            },
        }))
    }

    /// The fresh tokens (input, cache writes, output) every review of a task spent: its reviewer leads' and their
    /// subagents'.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn review_tokens(&self, task: TaskId) -> Result<u64, StoreError> {
        fresh_tokens_in(
            &self.conn,
            "task_id IN (SELECT part_id FROM reviews WHERE task_id = ?1 AND part_id IS NOT NULL)",
            task.0,
        )
    }

    /// How many findings every review of a task delivered so far: those with a resolution.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn delivered_findings(&self, task: TaskId) -> Result<u32, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM review_findings f JOIN reviews r ON r.id = f.review_id \
             WHERE r.task_id = ?1 AND f.resolution IS NOT NULL",
            params![task.0],
            |row| row.get(0),
        )?;
        u32::try_from(n).map_err(|_| StoreError::OutOfRange(n))
    }

    /// Every review of a task, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn reviews_of(&self, task: TaskId) -> Result<Vec<ReviewRow>, StoreError> {
        let raws = self
            .conn
            .prepare(&format!(
                "SELECT {REVIEW_COLUMNS} FROM reviews WHERE task_id = ?1 ORDER BY id"
            ))?
            .query_map(params![task.0], read_review)?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter().map(into_review).collect()
    }

    /// Records the part that runs the review and the commits it covers. With `part` (the start) the head is also the
    /// one round 1 reviews (`reviewed_sha`); without it (a resolve) only `head_sha` moves, and the next round takes it.
    /// `actor` is recorded on the `review-queued` event the call may log.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Unknown`] or a store error.
    pub fn set_review_target(
        &mut self,
        id: i64,
        part: Option<TaskId>,
        base_sha: &str,
        head_sha: &str,
        actor: Actor,
    ) -> Result<ReviewRow, ReviewError> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE reviews SET part_id = COALESCE(?2, part_id), base_sha = ?3, head_sha = ?4, \
             reviewed_sha = CASE WHEN ?2 IS NULL THEN reviewed_sha ELSE ?4 END WHERE id = ?1",
            params![id, part.map(|task| task.0), base_sha, head_sha],
        )?;
        if changed == 0 {
            return Err(ReviewError::Unknown(id));
        }
        note_review_queued_in(&tx, id, actor)?;
        let row = review_in(&tx, id)?.ok_or(ReviewError::Unknown(id))?;
        tx.commit()?;
        Ok(row)
    }

    /// Logs `review-queued` on the implementing lead once the review's reviewer part has left `queued`, with the
    /// seconds the part waited between its creation (`queued_at`) and its first move to `spawning` (0 when it never queued). Logs
    /// nothing when the review has no part, the part still queues, or the part's figure is already logged.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Unknown`] or a store error.
    pub fn note_review_queued(&mut self, id: i64, actor: Actor) -> Result<(), ReviewError> {
        review_in(&self.conn, id)?.ok_or(ReviewError::Unknown(id))?;
        note_review_queued_in(&self.conn, id, actor)?;
        Ok(())
    }

    /// The open review whose reviewer part is `part`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn open_review_of_part(&self, part: TaskId) -> Result<Option<ReviewRow>, StoreError> {
        open_review_of_part_in(&self.conn, part)
    }

    /// The nodes that had an important finding fixed in one round of a review, by the definition
    /// [`FindingCounts::fixed_important`] counts.
    ///
    /// # Errors
    ///
    /// Returns a read error, or a stored node name this build does not accept.
    pub fn fixed_important_nodes(
        &self,
        review: i64,
        round: u8,
    ) -> Result<BTreeSet<NodeId>, StoreError> {
        let names = self
            .conn
            .prepare(&format!(
                "SELECT DISTINCT node FROM review_findings WHERE review_id = ?1 AND round = ?2 AND {FIXED_IMPORTANT}"
            ))?
            .query_map(params![review, round], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        names
            .iter()
            .map(|name| NodeId::new(name).map_err(StoreError::from))
            .collect()
    }

    /// Records whether commits landed in the implementing lead's folder after the head the review pinned.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Unknown`] or a store error.
    pub fn set_late_commits(&mut self, id: i64, late: bool) -> Result<ReviewRow, ReviewError> {
        let changed = self.conn.execute(
            "UPDATE reviews SET late_commits = ?2 WHERE id = ?1",
            params![id, i64::from(late)],
        )?;
        if changed == 0 {
            return Err(ReviewError::Unknown(id));
        }
        review_in(&self.conn, id)?.ok_or(ReviewError::Unknown(id))
    }

    /// Hands a review to a new reviewer part after the old one died or stalled, counts the respawn and logs
    /// `review-respawned`. The review keeps its state, round, finished nodes and findings; nodes the dead reviewer had running are
    /// forgotten, so the new one takes them again.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Unknown`] or a store error.
    pub fn record_review_respawn(
        &mut self,
        id: i64,
        part: TaskId,
        actor: Actor,
    ) -> Result<ReviewRow, ReviewError> {
        let tx = self.conn.transaction()?;
        let before = review_in(&tx, id)?.ok_or(ReviewError::Unknown(id))?;
        tx.execute(
            "UPDATE reviews SET part_id = ?2, respawns = respawns + 1 WHERE id = ?1",
            params![id, part.0],
        )?;
        tx.execute(
            "DELETE FROM review_nodes WHERE review_id = ?1 AND state = 'running'",
            params![id],
        )?;
        insert_event(
            &tx,
            actor,
            Some(before.task_id),
            None,
            EVENT_REVIEW_RESPAWNED,
            &serde_json::json!({
                "review": id,
                "from": before.part_id.map(|task| task.0),
                "to": part.0,
                "respawns": before.respawns + 1,
            }),
        )?;
        note_review_queued_in(&tx, id, actor)?;
        let row = review_in(&tx, id)?.ok_or(ReviewError::Unknown(id))?;
        tx.commit()?;
        Ok(row)
    }

    /// Every open review that has a reviewer part, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn reviews_with_part(&self) -> Result<Vec<ReviewRow>, StoreError> {
        let raws = self
            .conn
            .prepare(&format!(
                "SELECT {REVIEW_COLUMNS} FROM reviews WHERE part_id IS NOT NULL \
                 AND state NOT IN ('done', 'cancelled', 'failed') ORDER BY id"
            ))?
            .query_map([], read_review)?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter().map(into_review).collect()
    }

    /// The task whose work the reviewer part `part` reviewed last, whatever the review's state.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn reviewed_task(&self, part: TaskId) -> Result<Option<TaskId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT task_id FROM reviews WHERE part_id = ?1 ORDER BY id DESC LIMIT 1",
                params![part.0],
                |row| row.get(0).map(TaskId),
            )
            .optional()?)
    }

    /// Every `done` review that finished at least `minutes` ago and whose reviewer part is not closing or closed: the
    /// part holds its lead's `done` (`lead-parts-live`) until it closes. Which part states the tick closes is
    /// `headwork_core::review::closes_finished_part`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn finished_reviews_with_open_part(
        &self,
        minutes: u32,
    ) -> Result<Vec<ReviewRow>, StoreError> {
        let raws = self
            .conn
            .prepare(&format!(
                "SELECT {REVIEW_COLUMNS} FROM reviews WHERE state = 'done' AND finished_at IS NOT NULL \
                 AND julianday(finished_at) <= julianday('now', ?1) \
                 AND part_id IN (SELECT id FROM tasks WHERE state NOT IN ('closing', 'closed')) ORDER BY id"
            ))?
            .query_map(params![format!("-{minutes} minutes")], read_review)?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter().map(into_review).collect()
    }

    /// Every review still `requested` with no reviewer part that was requested at least `minutes` ago, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn unstarted_reviews(&self, minutes: u32) -> Result<Vec<ReviewRow>, StoreError> {
        let raws = self
            .conn
            .prepare(&format!(
                "SELECT {REVIEW_COLUMNS} FROM reviews WHERE state = 'requested' AND part_id IS NULL \
                 AND julianday(requested_at) <= julianday('now', ?1) ORDER BY id"
            ))?
            .query_map(params![format!("-{minutes} minutes")], read_review)?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter().map(into_review).collect()
    }

    /// Every review that ended `failed`, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn failed_reviews(&self) -> Result<Vec<ReviewRow>, StoreError> {
        let raws = self
            .conn
            .prepare(&format!(
                "SELECT {REVIEW_COLUMNS} FROM reviews WHERE state = 'failed' ORDER BY id"
            ))?
            .query_map([], read_review)?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter().map(into_review).collect()
    }

    /// Lets go of the reviewer part of an open review, so ending that part no longer cancels the review.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Unknown`] or a store error.
    pub fn release_review_part(&mut self, id: i64) -> Result<ReviewRow, ReviewError> {
        let changed = self.conn.execute(
            "UPDATE reviews SET part_id = NULL WHERE id = ?1",
            params![id],
        )?;
        if changed == 0 {
            return Err(ReviewError::Unknown(id));
        }
        review_in(&self.conn, id)?.ok_or(ReviewError::Unknown(id))
    }

    /// How many seconds ago the review last moved (see [`Store::review_activity`]).
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Unknown`] or a store error.
    pub fn review_idle_s(&self, id: i64) -> Result<u64, ReviewError> {
        let at = self.review_activity(id)?;
        let seconds: Option<i64> = self
            .conn
            .query_row(
                "SELECT CAST((julianday('now') - julianday(?1)) * 86400 AS INTEGER)",
                params![at],
                |row| row.get(0),
            )
            .map_err(StoreError::from)?;
        Ok(seconds.and_then(|s| u64::try_from(s).ok()).unwrap_or(0))
    }

    /// When the review last moved: the latest node start or finish, review event (its start, a move, a respawn) or, when
    /// none, the request.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Unknown`] or a store error.
    pub fn review_activity(&self, id: i64) -> Result<String, ReviewError> {
        let review = review_in(&self.conn, id)?.ok_or(ReviewError::Unknown(id))?;
        let nodes: Option<String> = self.conn.query_row(
            "SELECT MAX(MAX(COALESCE(started_at, ''), COALESCE(finished_at, ''))) FROM review_nodes WHERE review_id = ?1",
            params![id],
            |row| row.get(0),
        ).map_err(StoreError::from)?;
        let events: Option<String> = self.conn.query_row(
            "SELECT MAX(at) FROM events WHERE task_id = ?1 AND type LIKE 'review-%' AND json_extract(data, '$.review') = ?2",
            params![review.task_id.0, id],
            |row| row.get(0),
        ).map_err(StoreError::from)?;
        Ok([nodes, events, Some(review.requested_at)]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or_default())
    }

    /// How many findings of the review wait on whom, up to its current round.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn finding_counts(&self, review: &ReviewRow) -> Result<FindingCounts, StoreError> {
        counts_in(&self.conn, review)
    }

    /// Moves a review through its state machine and logs `review-<trigger>`.
    ///
    /// `round_complete` and `round_due` are the facts only the flow can tell; the finding counts are read here, in the
    /// same transaction. A step from `rechecking` or `asking` back to `running` starts the next round: its diff starts
    /// at the head the round before reviewed (`round_base_sha`) and it reviews the current `head_sha`.
    ///
    /// # Errors
    ///
    /// Returns [`ReviewError::Refused`] with the state machine's reason, logged as `review-refused`, or a store error.
    pub fn move_review(
        &mut self,
        id: i64,
        trigger: ReviewTrigger,
        round_complete: bool,
        round_due: bool,
        actor: Actor,
    ) -> Result<ReviewRow, ReviewError> {
        let tx = self.conn.transaction()?;
        let review = review_in(&tx, id)?.ok_or(ReviewError::Unknown(id))?;
        let facts = counts_in(&tx, &review)?.facts(round_complete, round_due);
        let to = match headwork_core::review::apply(review.state, trigger, facts) {
            Ok(to) => to,
            Err(refusal) => {
                drop(tx);
                insert_event(
                    &self.conn,
                    actor,
                    Some(review.task_id),
                    None,
                    "review-refused",
                    &serde_json::json!({ "review": id, "trigger": trigger.name(), "reason": refusal.to_string() }),
                )?;
                return Err(ReviewError::Refused { id, refusal });
            }
        };
        let next_round = to == ReviewState::Running && review.state != ReviewState::Requested;
        tx.execute(
            &format!(
                "UPDATE reviews SET state = ?2, round = round + ?3, \
                 round_base_sha = CASE WHEN ?3 = 1 THEN reviewed_sha ELSE round_base_sha END, \
                 reviewed_sha = CASE WHEN ?3 = 1 AND reviewed_sha IS NOT NULL THEN head_sha ELSE reviewed_sha END, \
                 late_commits = CASE WHEN ?3 = 1 THEN 0 ELSE late_commits END, \
                 finished_at = CASE WHEN ?2 IN ('done', 'cancelled', 'failed') THEN {NOW} ELSE finished_at END WHERE id = ?1"
            ),
            params![id, to.as_str(), i64::from(next_round)],
        )?;
        if review.state == ReviewState::Requested && to == ReviewState::Running {
            note_yield_start_in(&tx, &review)?;
        }
        if trigger == ReviewTrigger::Reopen {
            note_yield_reopened_in(&tx, id)?;
            tx.execute(
                "UPDATE reviews SET finished_at = NULL, outcome = NULL, summary = '' WHERE id = ?1",
                params![id],
            )?;
        }
        insert_event(
            &tx,
            actor,
            Some(review.task_id),
            None,
            &format!("review-{}", trigger.name()),
            &serde_json::json!({
                "review": id,
                "from": review.state.as_str(),
                "to": to.as_str(),
                "round": review.round + u8::from(next_round),
            }),
        )?;
        if matches!(
            to,
            ReviewState::Done | ReviewState::Cancelled | ReviewState::Failed
        ) && let Err(error) = record_review_end(&tx, &review, to, actor)
        {
            insert_event(
                &tx,
                actor,
                Some(review.task_id),
                None,
                "review-end-not-stored",
                &serde_json::json!({ "review": id, "error": error.to_string() }),
            )?;
        }
        let row = review_in(&tx, id)?.ok_or(ReviewError::Unknown(id))?;
        tx.commit()?;
        Ok(row)
    }

    /// What the review's current round has run: every node instance, the findings of each node and the file each names.
    /// Every plain node is active; the caller narrows a later round.
    ///
    /// # Errors
    ///
    /// Returns a read error, or a stored word or name this build does not know.
    pub fn review_progress(&self, review: &ReviewRow) -> Result<Progress, StoreError> {
        let mut progress = Progress::default();
        let nodes = self
            .conn
            .prepare(
                "SELECT node, item, state FROM review_nodes WHERE review_id = ?1 AND round = ?2",
            )?
            .query_map(params![review.id, review.round], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (node, item, state) in nodes {
            let node = NodeId::new(&node)?;
            progress
                .instances
                .insert(Instance { node, item }, state.parse()?);
        }
        let findings = self
            .conn
            .prepare("SELECT node, id, file FROM review_findings WHERE review_id = ?1 AND round = ?2 ORDER BY id")?
            .query_map(params![review.id, review.round], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (node, finding, file) in findings {
            let node = NodeId::new(&node)?;
            progress.findings.entry(node).or_default().push(finding);
            progress.files.insert(finding, file);
        }
        Ok(progress)
    }

    /// Marks node instances of the current round `running`; instances already taken are left as they are.
    ///
    /// # Errors
    ///
    /// Returns a store error.
    pub fn take_review_nodes(
        &mut self,
        review: &ReviewRow,
        instances: &[Instance],
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for instance in instances {
            tx.execute(
                &format!(
                    "INSERT OR IGNORE INTO review_nodes (review_id, round, node, item, state, started_at) \
                     VALUES (?1, ?2, ?3, ?4, 'running', {NOW})"
                ),
                params![review.id, review.round, instance.node.as_str(), instance.item],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records a node instance's end (`done` or `failed`) with the findings it returned, and logs `review-node` with
    /// `repeats`, the earlier findings it raised again and that were not recorded. Returns the new findings' ids, in
    /// order.
    ///
    /// # Errors
    ///
    /// Returns a store error; an instance that was never taken is recorded as it ends.
    pub fn finish_review_node(
        &mut self,
        review: &ReviewRow,
        instance: &Instance,
        state: NodeState,
        findings: &[NewFinding<'_>],
        repeats: &[i64],
        actor: Actor,
    ) -> Result<Vec<i64>, StoreError> {
        let tx = self.conn.transaction()?;
        if node_state_in(&tx, review, instance)?.is_none() {
            tx.execute(
                &format!(
                    "INSERT INTO review_nodes (review_id, round, node, item, state, started_at) \
                     VALUES (?1, ?2, ?3, ?4, 'running', {NOW})"
                ),
                params![
                    review.id,
                    review.round,
                    instance.node.as_str(),
                    instance.item
                ],
            )?;
        }
        tx.execute(
            &format!(
                "UPDATE review_nodes SET state = ?5, finished_at = {NOW} \
                 WHERE review_id = ?1 AND round = ?2 AND node = ?3 AND item = ?4"
            ),
            params![
                review.id,
                review.round,
                instance.node.as_str(),
                instance.item,
                state.as_str()
            ],
        )?;
        let mut ids = Vec::with_capacity(findings.len());
        for finding in findings {
            tx.execute(
                "INSERT INTO review_findings (review_id, round, node, file, line, severity, summary, scenario) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    review.id,
                    review.round,
                    instance.node.as_str(),
                    finding.file,
                    finding.line,
                    finding.severity.as_str(),
                    finding.summary,
                    finding.scenario
                ],
            )?;
            ids.push(tx.last_insert_rowid());
        }
        insert_event(
            &tx,
            actor,
            Some(review.task_id),
            None,
            "review-node",
            &serde_json::json!({
                "review": review.id, "round": review.round, "node": instance.node.as_str(), "item": instance.item,
                "state": state.as_str(), "findings": ids, "repeats": repeats,
            }),
        )?;
        tx.commit()?;
        Ok(ids)
    }

    /// Records a verify node's verdict on one finding.
    ///
    /// # Errors
    ///
    /// Returns a store error.
    pub fn set_finding_verdict(
        &mut self,
        finding: i64,
        verdict: FindingVerdict,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE review_findings SET verdict = ?2 WHERE id = ?1",
            params![finding, verdict.as_str()],
        )?;
        Ok(())
    }

    /// Records where a finding stands, with a note; `argued` marks that the reviewer lead argued back once.
    ///
    /// The row update and one `review-finding` event (`{review, round, finding, from, to, note, by}`, on the review's
    /// lead task) are written in one transaction; nothing is logged when neither the resolution nor the note changes.
    ///
    /// # Errors
    ///
    /// Returns a store error.
    pub fn resolve_finding(
        &mut self,
        finding: i64,
        resolution: Resolution,
        note: Option<&str>,
        argued: bool,
        by: FindingBy,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let before = tx
            .query_row(
                "SELECT f.review_id, f.round, f.resolution, f.note, r.task_id FROM review_findings f \
                 JOIN reviews r ON r.id = f.review_id WHERE f.id = ?1",
                params![finding],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()?;
        tx.execute(
            "UPDATE review_findings SET resolution = ?2, note = COALESCE(?3, note), argued = argued OR ?4 WHERE id = ?1",
            params![finding, resolution.as_str(), note, argued],
        )?;
        if let Some((review, round, from, old_note, task)) = before {
            let changed = from.as_deref() != Some(resolution.as_str())
                || note.is_some_and(|given| old_note.as_deref() != Some(given));
            if changed {
                insert_event(
                    &tx,
                    actor,
                    Some(TaskId(task)),
                    None,
                    EVENT_REVIEW_FINDING,
                    &serde_json::json!({
                        "review": review, "round": round, "finding": finding, "from": from, "to": resolution.as_str(),
                        "note": note, "by": by.as_str(),
                    }),
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The `review-finding` events of a review, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn review_finding_events(&self, review: i64) -> Result<Vec<FindingEvent>, StoreError> {
        let rows = self
            .conn
            .prepare(
                "SELECT at, data FROM events WHERE type = ?1 AND json_extract(data, '$.review') = ?2 ORDER BY id",
            )?
            .query_map(params![EVENT_REVIEW_FINDING, review], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(at, data)| {
                let value: serde_json::Value = serde_json::from_str(&data)?;
                let text = |key: &str| {
                    value
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                };
                Ok(FindingEvent {
                    finding: value
                        .get("finding")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or_default(),
                    round: value
                        .get("round")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|round| u8::try_from(round).ok())
                        .unwrap_or_default(),
                    from: text("from"),
                    to: text("to").unwrap_or_default(),
                    note: text("note"),
                    by: text("by").unwrap_or_default(),
                    at,
                })
            })
            .collect()
    }

    /// One finding, whatever its review.
    ///
    /// # Errors
    ///
    /// Returns a read error, or a stored word this build does not know.
    pub fn finding(&self, id: i64) -> Result<Option<FindingRow>, StoreError> {
        self.conn
            .query_row(
                &format!("SELECT {FINDING_COLUMNS} FROM review_findings WHERE id = ?1"),
                params![id],
                read_finding,
            )
            .optional()?
            .map(into_finding)
            .transpose()
    }

    /// Whether the user answered one of the task's asks with a merge (an answer that names a merge and does not drop it)
    /// at or after `since`: the merge may be under way. An empty `since` looks at every answer.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn merge_answered(&self, task: TaskId, since: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = 'ask-answered' AND at >= ?2
                            AND json_extract(data, '$.answer') LIKE '%merge%'
                            AND json_extract(data, '$.answer') NOT LIKE 'drop%')",
            params![task.0, since],
            |row| row.get(0),
        )?)
    }

    /// Every finding of a review, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error, or a stored word this build does not know.
    pub fn review_findings(&self, review: i64) -> Result<Vec<FindingRow>, StoreError> {
        findings_in(&self.conn, review)
    }
}

fn findings_in(conn: &Connection, review: i64) -> Result<Vec<FindingRow>, StoreError> {
    let raws = conn
        .prepare(&format!(
            "SELECT {FINDING_COLUMNS} FROM review_findings WHERE review_id = ?1 ORDER BY id"
        ))?
        .query_map(params![review], read_finding)?
        .collect::<Result<Vec<_>, _>>()?;
    raws.into_iter().map(into_finding).collect()
}

fn summary_of(review: &ReviewRow, outcome: ReviewOutcome, findings: &[FindingRow]) -> String {
    let mut counts = std::collections::BTreeMap::<&str, usize>::new();
    for row in findings {
        *counts
            .entry(row.resolution.map_or("open", Resolution::as_str))
            .or_default() += 1;
    }
    let listed: Vec<String> = counts
        .iter()
        .map(|(word, count)| format!("{count} {word}"))
        .collect();
    let detail = if listed.is_empty() {
        String::new()
    } else {
        format!(": {}", listed.join(", "))
    };
    let mut lines = vec![format!(
        "Review {} ({}, level {}, {} round(s)): {outcome}. {} finding(s){detail}.",
        review.id,
        review.flow,
        review.level.number(),
        review.round,
        findings.len()
    )];
    for row in findings {
        let place = row.file.as_deref().map_or_else(String::new, |file| {
            row.line
                .map_or_else(|| format!(" ({file})"), |line| format!(" ({file}:{line})"))
        });
        lines.push(format!(
            "- [{}] {}{place}: {}",
            row.resolution.map_or("open", Resolution::as_str),
            row.severity,
            row.summary
        ));
    }
    lines.join(
        "
",
    )
}

/// Stores a finished review's summary and outcome on the review, and its summary on the item its task works on.
fn record_review_end(
    tx: &Connection,
    review: &ReviewRow,
    to: ReviewState,
    actor: Actor,
) -> Result<(), StoreError> {
    note_yield_end_in(tx, review)?;
    let findings = findings_in(tx, review.id)?;
    let resolutions: Vec<Option<Resolution>> = findings.iter().map(|row| row.resolution).collect();
    let outcome = ReviewOutcome::of(to, &resolutions);
    let mut ended = review.clone();
    ended.state = to;
    let summary = summary_of(&ended, outcome, &findings);
    tx.execute(
        "UPDATE reviews SET summary = ?2, outcome = ?3 WHERE id = ?1",
        params![review.id, summary, outcome.as_str()],
    )?;
    if let Some(item) = task_items_in(tx, review.task_id.0)?.single() {
        let title = format!("Review {}: {outcome}", review.id);
        let meta = serde_json::json!({
            "review": review.id,
            "outcome": outcome.as_str(),
            "flow": review.flow,
            "level": review.level.number(),
            "round": review.round,
            "findings": findings.len(),
        });
        add_output_in(
            tx,
            &NewOutput {
                item_id: item,
                task_id: Some(review.task_id.0),
                kind: OutputKind::ReviewSummary,
                title: &title,
                body: &summary,
                url: None,
                path: None,
                meta: Some(&meta),
                created_by: actor.as_str(),
            },
            actor,
        )?;
    }
    Ok(())
}
