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

/// The event of a request to park the item once its analysis finishes: `{"item": N}`, logged on the analyzer's task by the
/// user's `backlog later` during the analysis or `backlog analyze --park`.
pub const EVENT_ANALYSIS_PARK_REQUESTED: &str = "analysis-park-requested";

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
pub(crate) fn analysis_start(
    conn: &Connection,
    task: TaskId,
    item: i64,
) -> Result<i64, StoreError> {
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

/// What one ask said about the grill's `Go` question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoAnswer {
    /// The ask held no answered question headed `Go`: the pick stays as it was.
    NotAsked,
    /// The `Go` question was answered: with this pick, or with none (typed text, two picks, options that are not the
    /// grill's), which clears an earlier pick.
    Answered(Option<GrillPick>),
}

impl Store {
    /// Logs one of analyzer `task`'s asks about `item` in one transaction: its answers ([`EVENT_ANALYSIS_ANSWERED`], when
    /// there are any) and, when the `Go` question was answered, the pick or its absence ([`EVENT_ANALYSIS_PICKED`] with
    /// `pick` null).
    ///
    /// # Errors
    ///
    /// Returns a write error; nothing is logged then.
    pub fn record_grill_ask(
        &mut self,
        task: TaskId,
        session: Option<&str>,
        item: i64,
        replies: &[GrillReply],
        go: GoAnswer,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        if !replies.is_empty() {
            insert_event(
                &tx,
                Actor::Hook,
                Some(task),
                session,
                EVENT_ANALYSIS_ANSWERED,
                &serde_json::json!({ "item": item, "answers": replies }),
            )?;
        }
        if let GoAnswer::Answered(pick) = go {
            insert_event(
                &tx,
                Actor::Hook,
                Some(task),
                session,
                EVENT_ANALYSIS_PICKED,
                &serde_json::json!({ "item": item, "pick": pick }),
            )?;
        }
        tx.commit()?;
        Ok(())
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

    /// Logs, as `actor`, the request to park `item` when analyzer `task` finishes its analysis ([`EVENT_ANALYSIS_PARK_REQUESTED`]).
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn request_park(
        &mut self,
        actor: Actor,
        task: TaskId,
        item: i64,
    ) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            actor,
            Some(task),
            None,
            EVENT_ANALYSIS_PARK_REQUESTED,
            &serde_json::json!({ "item": item }),
        )?;
        Ok(())
    }

    /// Logs the analyzer's own Park pick on `item` (`analysis-picked` with `by: analyzer` and the user's `words` it quotes).
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_analyzer_park(
        &mut self,
        task: TaskId,
        item: i64,
        words: &str,
    ) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            Actor::Hook,
            Some(task),
            None,
            EVENT_ANALYSIS_PICKED,
            &serde_json::json!({ "item": item, "pick": GrillPick::Park, "by": "analyzer", "words": words }),
        )?;
        Ok(())
    }

    /// Whether a park request was logged for `item` on analyzer `task` since its newest analyze move.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn park_requested(&self, task: TaskId, item: i64) -> Result<bool, StoreError> {
        park_requested(&self.conn, task, item)
    }

    /// The words of the analyzer's own Park pick in the current window, when the newest pick is one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn analyzer_park_words(
        &self,
        task: TaskId,
        item: i64,
    ) -> Result<Option<String>, StoreError> {
        Ok(
            since_analysis(&self.conn, task, item, EVENT_ANALYSIS_PICKED)?
                .last()
                .and_then(|data| {
                    (data.get("by").and_then(|by| by.as_str()) == Some("analyzer"))
                        .then(|| {
                            data.get("words")
                                .and_then(|words| words.as_str())
                                .map(str::to_owned)
                        })
                        .flatten()
                }),
        )
    }

    /// The pick of the newest `Go` answer analyzer `task` got about `item` since its newest analyze move; `None` before
    /// the user picked, or when the newest answer picked nothing.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn grill_pick(&self, task: TaskId, item: i64) -> Result<Option<GrillPick>, StoreError> {
        picked(&self.conn, task, item)
    }
}

/// [`Store::grill_pick`] on `conn`, so a move's guard reads it inside its own transaction.
pub(crate) fn picked(
    conn: &Connection,
    task: TaskId,
    item: i64,
) -> Result<Option<GrillPick>, StoreError> {
    Ok(since_analysis(conn, task, item, EVENT_ANALYSIS_PICKED)?
        .last()
        .and_then(|data| data.get("pick").cloned())
        .and_then(|pick| serde_json::from_value::<GrillPick>(pick).ok()))
}

/// [`Store::park_requested`] on `conn`, so a move's guard reads it inside its own transaction.
pub(crate) fn park_requested(
    conn: &Connection,
    task: TaskId,
    item: i64,
) -> Result<bool, StoreError> {
    Ok(!since_analysis(conn, task, item, EVENT_ANALYSIS_PARK_REQUESTED)?.is_empty())
}
