//! The analyzer's grill (`docs/backlog.md`, section 15, "The grill"): the answers and the pick the `PostToolUse` hook
//! records from the user's `AskUserQuestion` replies to an analyzer, read back by `analysis_finish`.
//!
//! No table of its own: both are events on the analyzer's task, naming the item. Only the events after the newest move of
//! kind `analyze` that linked the task to the item count, so a re-analysis grills again.

use headwork_core::Actor;
use headwork_core::backlog::{GrillPick, MoveKind};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::backlog::{EVENT_BACKLOG_MOVED, kind_word};
use crate::queries::insert_event;
use crate::{Store, StoreError, TaskId};

/// The event of an analyzer's answered ask: `{"item": N, "answers": [{"header", "question", "answer"}]}`, one entry per
/// question that got an answer.
pub const EVENT_ANALYSIS_ANSWERED: &str = "analysis-answered";

/// The event of the user's pick in an analyzer's question headed `Go`: `{"item": N, "pick": "go" | "park" | "drop"}`.
pub const EVENT_ANALYSIS_PICKED: &str = "analysis-picked";

/// One question the user answered in an analyzer's ask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrillReply {
    /// The question's header.
    pub header: String,
    /// The question as asked.
    pub question: String,
    /// The answer: the picked labels joined with `, `, or what the user typed.
    pub answer: String,
}

/// The id of the newest move of kind `analyze` that linked `task` to `item`; 0 when there is none.
fn analysis_start(conn: &Connection, task: TaskId, item: i64) -> Result<i64, StoreError> {
    let found: Option<i64> = conn.query_row(
        "SELECT max(id) FROM events WHERE type = ?1 AND json_valid(data)
         AND json_extract(data, '$.item') = ?2 AND json_extract(data, '$.kind') = ?3
         AND json_extract(data, '$.task') = ?4",
        params![
            EVENT_BACKLOG_MOVED,
            item,
            kind_word(MoveKind::Analyze),
            task.0
        ],
        |row| row.get(0),
    )?;
    Ok(found.unwrap_or(0))
}

/// The data of `task`'s events of type `kind` on `item` since its newest analyze move, oldest first.
fn since_analysis(
    conn: &Connection,
    task: TaskId,
    item: i64,
    kind: &str,
) -> Result<Vec<serde_json::Value>, StoreError> {
    let start = analysis_start(conn, task, item)?;
    let mut statement = conn.prepare(
        "SELECT data FROM events WHERE task_id = ?1 AND type = ?2 AND id > ?3 AND json_valid(data)
         AND json_extract(data, '$.item') = ?4 ORDER BY id",
    )?;
    let rows = statement
        .query_map(params![task.0, kind, start, item], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .iter()
        .filter_map(|data| serde_json::from_str(data).ok())
        .collect())
}

impl Store {
    /// Logs the answers of one of analyzer `task`'s asks about `item` ([`EVENT_ANALYSIS_ANSWERED`]); nothing when there are
    /// none.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_grill_answers(
        &self,
        task: TaskId,
        session: Option<&str>,
        item: i64,
        replies: &[GrillReply],
    ) -> Result<(), StoreError> {
        if replies.is_empty() {
            return Ok(());
        }
        insert_event(
            &self.conn,
            Actor::Hook,
            Some(task),
            session,
            EVENT_ANALYSIS_ANSWERED,
            &serde_json::json!({ "item": item, "answers": replies }),
        )
    }

    /// Logs the user's pick in analyzer `task`'s question headed `Go` about `item` ([`EVENT_ANALYSIS_PICKED`]).
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_grill_pick(
        &self,
        task: TaskId,
        session: Option<&str>,
        item: i64,
        pick: GrillPick,
    ) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            Actor::Hook,
            Some(task),
            session,
            EVENT_ANALYSIS_PICKED,
            &serde_json::json!({ "item": item, "pick": pick }),
        )
    }

    /// Every answer analyzer `task` got about `item` since its newest analyze move, in the order given.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn grill_replies(&self, task: TaskId, item: i64) -> Result<Vec<GrillReply>, StoreError> {
        Ok(
            since_analysis(&self.conn, task, item, EVENT_ANALYSIS_ANSWERED)?
                .into_iter()
                .filter_map(|data| data.get("answers").cloned())
                .filter_map(|answers| serde_json::from_value::<Vec<GrillReply>>(answers).ok())
                .flatten()
                .collect(),
        )
    }

    /// The newest pick analyzer `task` got about `item` since its newest analyze move; `None` before the user picked.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn grill_pick(&self, task: TaskId, item: i64) -> Result<Option<GrillPick>, StoreError> {
        Ok(
            since_analysis(&self.conn, task, item, EVENT_ANALYSIS_PICKED)?
                .into_iter()
                .filter_map(|data| data.get("pick").cloned())
                .filter_map(|pick| serde_json::from_value::<GrillPick>(pick).ok())
                .next_back(),
        )
    }
}
