//! The asks headwork raises itself about a task it cannot bring back or finish (`headwork_core::needs_you`), and the facts
//! the tick finds them from.

use headwork_core::needs_you::TOPIC_PREFIX;
use headwork_core::{Actor, AskState, FindingId};
use rusqlite::{OptionalExtension, params};

use crate::queries::insert_event;
use crate::tick::{age_of, seconds};
use crate::{AskId, Store, StoreError, TaskId};

/// The event of the line that told a desk of an ask, with its `ask`; its session is the desk's.
pub const EVENT_DESK_TOLD: &str = "desk-told";

/// The event of an answer that could not be carried out, so its ask waits again, with the `ask` and the `error`.
pub const EVENT_ASK_RESTORED: &str = "ask-restored";

/// SQL condition on an `asks` row: it is one of these asks.
pub(crate) const NEEDS_YOU_TOPIC: &str = "COALESCE(topic, '') LIKE 'needs-you:%'";

/// One of these asks that waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouAsk {
    /// The ask.
    pub id: AskId,
    /// Its task, none for one about a stage of the tick.
    pub task: Option<TaskId>,
    /// Its topic.
    pub topic: String,
    /// The question.
    pub question: String,
    /// The options, in order.
    pub options: Vec<String>,
    /// Whether a notice of it reached the user.
    pub notified: bool,
    /// Whether a desk was told of it.
    pub desk_told: bool,
}

/// How the newest ask with a topic stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicState {
    /// The ask.
    pub id: AskId,
    /// Where it is.
    pub state: AskState,
    /// Its answer.
    pub answer: Option<String>,
    /// Seconds since it was answered.
    pub answered_s: Option<u64>,
}

/// A `tick-error` finding that has been open for a while.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastingError {
    /// The finding's id.
    pub id: i64,
    /// Its key.
    pub key: String,
    /// The task it is about, when it is about one.
    pub task: Option<TaskId>,
    /// Seconds it has been open.
    pub open_s: u64,
    /// The error's text.
    pub error: String,
}

/// What headwork put right by itself, counted for the digest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Solved {
    /// Lost sessions the tick reopened.
    pub reopened: i64,
    /// Starts it tried once more.
    pub restarted: i64,
    /// Merged tasks it closed.
    pub closed: i64,
    /// Lost jobs it started again.
    pub jobs: i64,
}

impl Store {
    /// The asks of this kind that wait, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn needs_you_asks(&self) -> Result<Vec<NeedsYouAsk>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, task_id, topic, question, options, notified_at IS NOT NULL,
                    EXISTS (SELECT 1 FROM events e WHERE e.type = ?1 AND json_extract(e.data, '$.ask') = asks.id)
             FROM asks WHERE topic LIKE ?2 || '%' AND state IN ('pending', 'open') ORDER BY id",
        )?;
        let rows = statement.query_map(params![EVENT_DESK_TOLD, TOPIC_PREFIX], |row| {
            Ok((
                NeedsYouAsk {
                    id: AskId(row.get(0)?),
                    task: row.get::<_, Option<i64>>(1)?.map(TaskId),
                    topic: row.get(2)?,
                    question: row.get(3)?,
                    options: Vec::new(),
                    notified: row.get(5)?,
                    desk_told: row.get(6)?,
                },
                row.get::<_, String>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (mut ask, options) = row?;
            ask.options = serde_json::from_str(&options)?;
            Ok(ask)
        })
        .collect()
    }

    /// The newest ask with exactly this topic, of any task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn topic_state(&self, topic: &str) -> Result<Option<TopicState>, StoreError> {
        let sql = format!(
            "SELECT id, state, answer, CASE WHEN answered_at IS NULL THEN NULL ELSE {} END
             FROM asks WHERE topic = ?1 ORDER BY id DESC LIMIT 1",
            age_of("answered_at")
        );
        let raw: Option<(i64, String, Option<String>, Option<i64>)> = self
            .conn
            .query_row(&sql, params![topic], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .optional()?;
        raw.map(|(id, state, answer, answered)| {
            Ok(TopicState {
                id: AskId(id),
                state: state.parse()?,
                answer,
                answered_s: answered.map(seconds),
            })
        })
        .transpose()
    }

    /// The questions about errors that still hold: they wait, or were answered less than `again_s` seconds ago or with
    /// anything but `again`, the answer that asks for another try later. Oldest first, each with its task and topic.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn error_asks(
        &self,
        again: &str,
        again_s: u64,
    ) -> Result<Vec<(Option<TaskId>, String)>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT task_id, topic FROM asks WHERE topic LIKE ?1 || 'error:%' AND (state IN ('pending', 'open')
                 OR (state = 'answered' AND (answer NOT LIKE ?2 || '%' OR {} < ?3))) ORDER BY id",
            age_of("answered_at")
        ))?;
        let rows = statement.query_map(
            params![
                TOPIC_PREFIX,
                again,
                i64::try_from(again_s).unwrap_or(i64::MAX)
            ],
            |row| Ok((row.get::<_, Option<i64>>(0)?.map(TaskId), row.get(1)?)),
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Makes an answered ask wait again because its answer could not be carried out.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn restore_ask(&mut self, ask: AskId, actor: Actor, error: &str) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let task: Option<i64> = tx.query_row(
            "SELECT task_id FROM asks WHERE id = ?1",
            params![ask.0],
            |row| row.get(0),
        )?;
        let changed = tx.execute(
            "UPDATE asks SET state = 'pending', answer = NULL, answered_at = NULL WHERE id = ?1 AND state = 'answered'",
            params![ask.0],
        )?;
        if changed > 0 {
            insert_event(
                &tx,
                actor,
                task.map(TaskId),
                None,
                EVENT_ASK_RESTORED,
                &serde_json::json!({ "ask": ask.0, "error": error }),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The seconds between the task's last reopening after an interruption and the loss that interrupted it now; none when
    /// it was never reopened.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn reopened_before_loss_s(&self, task: TaskId) -> Result<Option<u64>, StoreError> {
        let gap: Option<i64> = self
            .conn
            .query_row(
                "SELECT CAST(strftime('%s', lost.at) AS INTEGER) - CAST(strftime('%s', back.at) AS INTEGER)
                 FROM events lost JOIN events back ON back.task_id = lost.task_id AND back.id < lost.id
                 WHERE lost.id = (SELECT MAX(id) FROM events WHERE task_id = ?1 AND type = 'transition'
                                  AND json_extract(data, '$.to') = 'interrupted')
                   AND back.type = 'transition' AND json_extract(back.data, '$.trigger') = 'resume'
                   AND json_extract(back.data, '$.from') = 'interrupted'
                 ORDER BY back.id DESC LIMIT 1",
                params![task.0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(gap.map(seconds))
    }

    /// The `tick-error` findings open for `min_s` seconds or longer, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn lasting_errors(&self, min_s: u64) -> Result<Vec<LastingError>, StoreError> {
        let age = age_of("first_at");
        let mut statement = self.conn.prepare(&format!(
            "SELECT id, key, task_id, {age}, COALESCE(json_extract(detail, '$.error'), '') FROM findings
             WHERE rule = ?1 AND resolved_at IS NULL AND {age} >= ?2 ORDER BY id"
        ))?;
        let rows = statement.query_map(
            params![
                FindingId::TickError.as_str(),
                i64::try_from(min_s).unwrap_or(i64::MAX)
            ],
            |row| {
                Ok(LastingError {
                    id: row.get(0)?,
                    key: row.get(1)?,
                    task: row.get::<_, Option<i64>>(2)?.map(TaskId),
                    open_s: seconds(row.get(3)?),
                    error: row.get(4)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether the finding with this id is still open.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn finding_open(&self, id: i64) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM findings WHERE id = ?1 AND resolved_at IS NULL)",
            params![id],
            |row| row.get(0),
        )?)
    }

    /// Records that the desk `session` was told of `ask`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn note_desk_told(
        &self,
        ask: AskId,
        session: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            actor,
            None,
            Some(session),
            EVENT_DESK_TOLD,
            &serde_json::json!({ "ask": ask.0 }),
        )?;
        Ok(())
    }

    /// What headwork put right by itself within the last `hours`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_solved(&self, hours: u32) -> Result<Solved, StoreError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(type = 'auto-resume' AND actor = 'tick'
                                 AND json_extract(data, '$.outcome') IN ('fresh', 'unconfirmed')), 0),
                    COALESCE(SUM(type = 'launch-retry'), 0),
                    COALESCE(SUM(type = 'finding' AND json_extract(data, '$.rule') = ?1), 0),
                    COALESCE(SUM(type = 'job-lost-restart'
                                 AND json_extract(data, '$.outcome') LIKE 'started again%'), 0)
             FROM events WHERE type IN ('auto-resume', 'launch-retry', 'finding', 'job-lost-restart')
               AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?2 || ' hours')",
            params![FindingId::MergedGrace.as_str(), hours],
            |row| {
                Ok(Solved {
                    reopened: row.get(0)?,
                    restarted: row.get(1)?,
                    closed: row.get(2)?,
                    jobs: row.get(3)?,
                })
            },
        )?)
    }
}
