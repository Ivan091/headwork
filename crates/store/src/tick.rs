//! What the tick reads and remembers: session clocks, asks that wait too long, pull requests, findings it already
//! reported, screens and file sizes it compared.

use std::collections::BTreeMap;

use headwork_core::{Actor, AskKind, AskState, FindingId, PrFacts, TaskState, Trigger};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::queries::insert_event;
use crate::records::{AskId, TaskId};
use crate::{EVENT_PROMPT, EVENT_TOOL, NOW, Store, StoreError};

/// The event of a pull request's state change, with its `url`, `from` and `to`.
pub(crate) const EVENT_PR_STATE: &str = "pr-state";

const AGE: &str = "CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', ";

fn age_of(column: &str) -> String {
    format!("{AGE}{column}) AS INTEGER)")
}

fn seconds(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// The event that records the user was told again of a finding that still stands, with its `rule` and `key`.
pub const EVENT_FINDING_TOLD: &str = "finding-told";

/// A tick finding that stands, as `board` and `status` show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenFinding {
    /// The rule, such as `stuck`.
    pub rule: String,
    /// The task, if the finding is about one.
    pub task_id: Option<TaskId>,
    /// The task's name, if the finding is about one.
    pub task: Option<String>,
    /// Seconds since it was first seen.
    pub open_s: u64,
}

/// How old a session is and how long it has been quiet, as SQLite's clock sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SessionClock {
    /// Seconds since the session was recorded.
    pub started_age_s: u64,
    /// Seconds since its last hook event, none when there was none.
    pub idle_age_s: Option<u64>,
    /// The rules version it last received.
    pub rules_seen: i64,
}

/// Why a task's launch failed and how long ago it failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaunchFailure {
    /// The text of the `launch-error` event the failing transition followed.
    pub error: String,
    /// Whether the host timed out, so the pane may or may not exist (`host_timeout` of the event).
    pub host_timeout: bool,
    /// Seconds since the task moved to `failed`.
    pub failed_age_s: u64,
}

/// An ask that waits on the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingAsk {
    /// The row id.
    pub id: AskId,
    /// The task, if any.
    pub task_id: Option<TaskId>,
    /// The question.
    pub question: String,
    /// Seconds since it was created.
    pub age_s: u64,
    /// Seconds since the user was last reminded, none when never.
    pub since_notified_s: Option<u64>,
}

/// A pull request of a task, as the git host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrSeen<'a> {
    /// `owner/name`.
    pub repo: &'a str,
    /// The number.
    pub number: i64,
    /// The URL.
    pub url: &'a str,
    /// `open`, `merged` or `closed`.
    pub state: &'a str,
}

/// An ask the tick put to the user about a task, found by its topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicAsk {
    /// The row id.
    pub id: AskId,
    /// Where it is.
    pub state: AskState,
    /// The answer.
    pub answer: Option<String>,
}

/// One ask by its id, with what decides who may answer it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAsk {
    /// The row id.
    pub id: AskId,
    /// The task, if any.
    pub task: Option<TaskId>,
    /// The session whose dialog asked it; none for an ask the tick raised.
    pub session: Option<String>,
    /// The topic of a tick ask, such as `worktree`.
    pub topic: Option<String>,
    /// The question.
    pub question: String,
    /// The options, in order.
    pub options: Vec<String>,
    /// Where it is.
    pub state: AskState,
    /// What it waits on.
    pub kind: AskKind,
}

/// SQL condition on an `asks a` row: its session ended or is gone and is not the newest session of its task.
pub(crate) const DEAD_SESSION_ASK: &str = "(a.session_id IS NOT NULL AND EXISTS (
        SELECT 1 FROM sessions s WHERE s.id = a.session_id AND s.state IN ('ended', 'gone')
          AND s.id <> COALESCE((SELECT c.id FROM sessions c WHERE c.task_id = s.task_id
                                ORDER BY c.started_at DESC, c.rowid DESC LIMIT 1), '')))";

impl Store {
    /// Whether the task was ever dropped, by the user.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn was_dropped(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = 'transition'
                            AND json_extract(data, '$.to') = 'dropped')",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// The `AskUserQuestion` header stored with an ask, if it came from a dialog that had one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn ask_header(&self, id: AskId) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT header FROM asks WHERE id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// The ask with this id.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn ask(&self, id: AskId) -> Result<Option<StoredAsk>, StoreError> {
        type Raw = (
            Option<i64>,
            Option<String>,
            Option<String>,
            String,
            String,
            String,
            String,
        );
        let raw: Option<Raw> = self
            .conn
            .query_row(
                "SELECT task_id, session_id, topic, question, options, state, kind FROM asks WHERE id = ?1",
                params![id.0],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
            )
            .optional()?;
        raw.map(|(task, session, topic, question, options, state, kind)| {
            Ok(StoredAsk {
                id,
                task: task.map(TaskId),
                session,
                topic,
                question,
                options: serde_json::from_str(&options)?,
                state: state.parse()?,
                kind: kind.parse()?,
            })
        })
        .transpose()
    }

    /// The ids of the asks that wait on an answer given outside any session's dialog (the tick's own), oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn waiting_tick_asks(&self) -> Result<Vec<AskId>, StoreError> {
        let ids = self
            .conn
            .prepare(
                "SELECT id FROM asks WHERE session_id IS NULL AND state IN ('pending', 'open') ORDER BY id",
            )?
            .query_map([], |row| row.get(0).map(AskId))?
            .collect::<Result<_, _>>()?;
        Ok(ids)
    }

    /// A session's clocks.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn session_clock(&self, session: &str) -> Result<SessionClock, StoreError> {
        let sql = format!(
            "SELECT {}, CASE WHEN last_event_at IS NULL THEN NULL ELSE {} END, rules_seen
             FROM sessions WHERE id = ?1",
            age_of("started_at"),
            age_of("last_event_at"),
        );
        let (started, idle, seen): (i64, Option<i64>, i64) =
            self.conn.query_row(&sql, params![session], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        Ok(SessionClock {
            started_age_s: seconds(started),
            idle_age_s: idle.map(seconds),
            rules_seen: seen,
        })
    }

    /// The newest job of the task that ended (`done` or `failed`) at or after the session's last hook event: its id and
    /// whether it failed. A session that never logged an event has none.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn job_ended_while_quiet(
        &self,
        task: TaskId,
        session: &str,
    ) -> Result<Option<(i64, bool)>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT j.id, j.state = 'failed' FROM jobs j JOIN sessions s ON s.id = ?2
                 WHERE j.task_id = ?1 AND j.state IN ('done', 'failed') AND j.ended_at IS NOT NULL
                     AND s.last_event_at IS NOT NULL AND j.ended_at >= s.last_event_at
                 ORDER BY j.ended_at DESC, j.id DESC LIMIT 1",
                params![task.0, session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// The task the given task depends on, when that task moved to `merged` at or after the session's last hook event.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn dependency_merged_while_quiet(
        &self,
        task: TaskId,
        session: &str,
    ) -> Result<Option<TaskId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT t.depends_on FROM tasks t JOIN sessions s ON s.id = ?2
                 WHERE t.id = ?1 AND t.depends_on IS NOT NULL AND s.last_event_at IS NOT NULL AND EXISTS (
                     SELECT 1 FROM events e WHERE e.task_id = t.depends_on AND e.type = 'transition'
                         AND json_extract(e.data, '$.to') = 'merged' AND e.at >= s.last_event_at)",
                params![task.0, session],
                |row| row.get(0).map(TaskId),
            )
            .optional()?)
    }

    /// Seconds since the task last changed state.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_age_s(&self, task: TaskId) -> Result<u64, StoreError> {
        let sql = format!("SELECT {} FROM tasks WHERE id = ?1", age_of("updated_at"));
        let age: i64 = self
            .conn
            .query_row(&sql, params![task.0], |row| row.get(0))?;
        Ok(seconds(age))
    }

    /// Seconds since the task moved to `merged`, from its transition event; the task's own age when none was logged.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn merged_age_s(&self, task: TaskId) -> Result<u64, StoreError> {
        let sql = format!(
            "SELECT {} FROM events WHERE task_id = ?1 AND type = 'transition'
             AND json_extract(data, '$.to') = 'merged' ORDER BY id DESC LIMIT 1",
            age_of("at")
        );
        let age: Option<i64> = self
            .conn
            .query_row(&sql, params![task.0], |row| row.get(0))
            .optional()?;
        age.map_or_else(|| self.task_age_s(task), |age| Ok(seconds(age)))
    }

    /// Seconds since the task's newest transition into `state`, or none when it never made one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn seconds_since_transition_to(
        &self,
        task: TaskId,
        state: TaskState,
    ) -> Result<Option<u64>, StoreError> {
        let sql = format!(
            "SELECT {} FROM events WHERE task_id = ?1 AND type = 'transition'
             AND json_extract(data, '$.to') = ?2 ORDER BY id DESC LIMIT 1",
            age_of("at")
        );
        let age: Option<i64> = self
            .conn
            .query_row(&sql, params![task.0, state.as_str()], |row| row.get(0))
            .optional()?;
        Ok(age.map(seconds))
    }

    /// The tasks that moved to `interrupted` through `process-lost` within the last `within_s` seconds, each with the id of
    /// that transition event, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn recent_process_lost(&self, within_s: u64) -> Result<Vec<(TaskId, i64)>, StoreError> {
        let sql = format!(
            "SELECT task_id, MAX(id) FROM events WHERE type = 'transition' AND task_id IS NOT NULL
             AND json_extract(data, '$.to') = 'interrupted' AND json_extract(data, '$.trigger') = 'process-lost'
             AND {} <= ?1 GROUP BY task_id ORDER BY MAX(id)",
            age_of("at")
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(
            params![i64::try_from(within_s).unwrap_or(i64::MAX)],
            |row| Ok((TaskId(row.get(0)?), row.get(1)?)),
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The name of the trigger of the task's newest transition into `state`, or none when it never made one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn trigger_of_transition_to(
        &self,
        task: TaskId,
        state: TaskState,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT json_extract(data, '$.trigger') FROM events WHERE task_id = ?1 AND type = 'transition'
                 AND json_extract(data, '$.to') = ?2 ORDER BY id DESC LIMIT 1",
                params![task.0, state.as_str()],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// The `launch-error` that caused the task's newest move to `failed`: the error logged right before that transition,
    /// with no other transition between. None when the task failed another way (a spawn timeout) or never failed.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn launch_failure(&self, task: TaskId) -> Result<Option<LaunchFailure>, StoreError> {
        let sql = format!(
            "SELECT json_extract(l.data, '$.error'), COALESCE(json_extract(l.data, '$.host_timeout'), 0), {}
             FROM events f JOIN events l ON l.task_id = f.task_id AND l.type = 'launch-error' AND l.id < f.id
             WHERE f.id = (SELECT MAX(id) FROM events WHERE task_id = ?1 AND type = 'transition'
                           AND json_extract(data, '$.to') = 'failed')
               AND NOT EXISTS (SELECT 1 FROM events t WHERE t.task_id = f.task_id AND t.type = 'transition'
                               AND t.id > l.id AND t.id < f.id)
             ORDER BY l.id DESC LIMIT 1",
            age_of("f.at")
        );
        let found: Option<(Option<String>, bool, i64)> = self
            .conn
            .query_row(&sql, params![task.0], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        Ok(found.map(|(error, host_timeout, age)| LaunchFailure {
            error: error.unwrap_or_default(),
            host_timeout,
            failed_age_s: seconds(age),
        }))
    }

    /// The failure of a task whose newest move to `failed` came from a spawn timeout, as a retryable failure: the pane may
    /// still exist, so `host_timeout` is set and the error is `spawn-timeout`. None for any other way of failing.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn spawn_timeout_failure(&self, task: TaskId) -> Result<Option<LaunchFailure>, StoreError> {
        if self
            .trigger_of_transition_to(task, TaskState::Failed)?
            .as_deref()
            != Some(Trigger::SpawnTimedOut.name())
        {
            return Ok(None);
        }
        Ok(self
            .seconds_since_transition_to(task, TaskState::Failed)?
            .map(|failed_age_s| LaunchFailure {
                error: "spawn-timeout".to_owned(),
                host_timeout: true,
                failed_age_s,
            }))
    }

    /// Whether the user answered the task's `Close` ask "keep it open" after the newest go (or without any go).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn close_kept(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = 'close-kept'
                 AND id > COALESCE((SELECT MAX(id) FROM events WHERE task_id = ?1 AND type = 'close-go'), 0))",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// Whether a planned review of the task was dropped because its flow would not load.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn review_plan_broken(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = 'review-planned'
                 AND json_extract(data, '$.error') IS NOT NULL)",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// Seconds since the task's newest event of this type, or none when it has none.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn seconds_since_event(&self, task: TaskId, kind: &str) -> Result<Option<u64>, StoreError> {
        let sql = format!(
            "SELECT {} FROM events WHERE task_id = ?1 AND type = ?2 ORDER BY id DESC LIMIT 1",
            age_of("at")
        );
        let age: Option<i64> = self
            .conn
            .query_row(&sql, params![task.0, kind], |row| row.get(0))
            .optional()?;
        Ok(age.map(seconds))
    }

    /// The data of the newest event of `kind` of the task, when there is one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_task_event_data(
        &self,
        task: TaskId,
        kind: &str,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM events WHERE task_id = ?1 AND type = ?2 ORDER BY id DESC LIMIT 1",
                params![task.0, kind],
                |row| row.get(0),
            )
            .optional()?;
        Ok(data.and_then(|data| serde_json::from_str(&data).ok()))
    }

    /// Whether the user chose the task's merge mode: a `flags-set` event the user made names a merge mode decided by the
    /// user (their `merge ask` or `merge auto` in the tab, or `spawn --merge`). A mode the table defaulted, a plan
    /// named or a hook set is not.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn merge_chosen_by_user(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM events WHERE task_id = ?1 AND type = 'flags-set' AND actor = 'user'
                 AND json_extract(data, '$.merge') IS NOT NULL AND json_extract(data, '$.decided_by') = 'user' LIMIT 1",
                params![task.0],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// The host surfaces of every session of a task that is not closed.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn owned_surfaces(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT s.host_surface FROM sessions s JOIN tasks t ON t.id = s.task_id
             WHERE s.host_surface IS NOT NULL AND t.state <> 'closed'",
        )?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether the task reported: a `report` output on one of its tickets, or a `report` of status `done` or `blocked`.
    /// A message to another session is not a report.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn report_sent(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM item_outputs WHERE task_id = ?1 AND kind = 'report')
                 OR EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = 'report'
                     AND json_extract(data, '$.status') IN ('done', 'blocked'))",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// Seconds since the task's newest `report` event when its status is `done` and no prompt reached the task's sessions
    /// since; none when the newest report is of another status, there is none, or a prompt followed it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn done_report_age_s(&self, task: TaskId) -> Result<Option<u64>, StoreError> {
        let sql = format!(
            "SELECT {}, json_extract(data, '$.status'), id FROM events WHERE task_id = ?1 AND type = ?2
             ORDER BY id DESC LIMIT 1",
            age_of("at")
        );
        let newest: Option<(i64, Option<String>, i64)> = self
            .conn
            .query_row(&sql, params![task.0, crate::EVENT_REPORT], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        let Some((age, status, id)) = newest else {
            return Ok(None);
        };
        if status.as_deref() != Some("done") {
            return Ok(None);
        }
        let prompted: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND id > ?2 AND type = ?3
                 AND NOT COALESCE(json_extract(data, '$.notification'), 0))",
            params![task.0, id, EVENT_PROMPT],
            |row| row.get(0),
        )?;
        Ok((!prompted).then(|| seconds(age)))
    }

    /// Whether the user's newest `Close` go still stands: no `close-kept` and no pull request state change came after it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn close_go_current(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events g WHERE g.task_id = ?1 AND g.type = 'close-go'
                 AND g.id > COALESCE((SELECT MAX(id) FROM events WHERE task_id = ?1 AND type = 'close-kept'), 0)
                 AND g.id > COALESCE((SELECT MAX(id) FROM events WHERE task_id = ?1 AND type = 'pr-state'), 0))",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// Whether the user gave the task its go to close: an answered ask headed `Close`, recorded by the hook as a
    /// `close-go` event.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn close_go_given(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = 'close-go')",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// Whether an ask of the task still waits on the user.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn has_waiting_ask(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM asks WHERE task_id = ?1 AND state IN ('pending', 'open'))",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// Supersedes every ask still waiting on a closed task, which no session can act on any more, and returns how many
    /// tasks had one.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn supersede_asks_of_closed(&mut self, actor: Actor) -> Result<usize, StoreError> {
        let tasks: Vec<i64> = {
            let mut stmt = self.conn.prepare(
                "SELECT DISTINCT a.task_id FROM asks a JOIN tasks t ON t.id = a.task_id \
                 WHERE t.state = 'closed' AND a.state IN ('pending', 'open') ORDER BY a.task_id",
            )?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for task in &tasks {
            self.supersede_asks(
                TaskId(*task),
                actor,
                crate::hooks::SupersedeReason::TaskClosed,
            )?;
        }
        Ok(tasks.len())
    }

    /// Supersedes the session asks whose session ended or is gone and is no longer the task's current session, which
    /// nobody can answer in that dialog any more. Topic asks stay. Returns how many were superseded.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn supersede_dead_session_asks(&mut self, actor: Actor) -> Result<usize, StoreError> {
        let dead = self.dead_session_asks(&format!("AND {DEAD_SESSION_ASK}"), None)?;
        self.supersede_session_lost(&dead, actor)
    }

    /// Supersedes the task's session asks whose session ended or is gone, including its newest session: a resume
    /// calls it before the new session starts. Returns how many were superseded.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn supersede_dead_session_asks_of(
        &mut self,
        task: TaskId,
        actor: Actor,
    ) -> Result<usize, StoreError> {
        let dead = self.dead_session_asks(
            "AND a.task_id = ?1 AND EXISTS (SELECT 1 FROM sessions s WHERE s.id = a.session_id AND s.state IN ('ended', 'gone'))",
            Some(task),
        )?;
        self.supersede_session_lost(&dead, actor)
    }

    fn dead_session_asks(
        &self,
        condition: &str,
        task: Option<TaskId>,
    ) -> Result<Vec<(i64, Option<i64>, String)>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT a.id, a.task_id, a.session_id FROM asks a
             WHERE a.state IN ('pending', 'open') AND a.topic IS NULL AND a.session_id IS NOT NULL {condition}
             ORDER BY a.id"
        ))?;
        let map = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, row.get(2)?));
        let rows = match task {
            Some(task) => stmt.query_map(params![task.0], map)?,
            None => stmt.query_map([], map)?,
        };
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn supersede_session_lost(
        &mut self,
        dead: &[(i64, Option<i64>, String)],
        actor: Actor,
    ) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        for (id, task, session) in dead {
            tx.execute(
                "UPDATE asks SET state = 'superseded' WHERE id = ?1",
                params![id],
            )?;
            insert_event(
                &tx,
                actor,
                task.map(TaskId),
                Some(session),
                crate::hooks::EVENT_ASK_SUPERSEDED,
                &serde_json::json!({
                    "ask": id,
                    "reason": crate::hooks::SupersedeReason::SessionLost.as_str()
                }),
            )?;
        }
        tx.commit()?;
        Ok(dead.len())
    }

    /// Open asks of running sessions older than `older_than_s`, oldest first, with how long ago the user was
    /// reminded.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn overdue_asks(&self, older_than_s: u64) -> Result<Vec<WaitingAsk>, StoreError> {
        let limit = i64::try_from(older_than_s).unwrap_or(i64::MAX);
        let sql = format!(
            "SELECT id, task_id, question, {}, CASE WHEN notified_at IS NULL THEN NULL ELSE {} END
             FROM asks a WHERE state = 'open' AND {} >= ?1 AND NOT {} ORDER BY id",
            age_of("created_at"),
            age_of("notified_at"),
            age_of("created_at"),
            DEAD_SESSION_ASK,
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement.query_map(params![limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (id, task, question, age, since) = row?;
            Ok(WaitingAsk {
                id: AskId(id),
                task_id: task.map(TaskId),
                question,
                age_s: seconds(age),
                since_notified_s: since.map(seconds),
            })
        })
        .collect()
    }

    /// Records that the user was reminded of an ask.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn mark_ask_notified(&self, ask: AskId) -> Result<(), StoreError> {
        self.conn.execute(
            &format!("UPDATE asks SET notified_at = {NOW} WHERE id = ?1"),
            params![ask.0],
        )?;
        Ok(())
    }

    /// Puts a question of the tick's own to the user, found again by its topic. The ask waits in `pending` until
    /// whoever talks to the user puts it.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn open_topic_ask(
        &mut self,
        task: TaskId,
        topic: &str,
        question: &str,
        options: &[String],
        actor: Actor,
    ) -> Result<AskId, StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            &format!(
                "INSERT INTO asks (task_id, kind, topic, question, options, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'pending', {NOW})"
            ),
            params![
                task.0,
                AskKind::Tool.as_str(),
                topic,
                question,
                serde_json::to_string(options)?
            ],
        )?;
        let id = AskId(tx.last_insert_rowid());
        let data = serde_json::json!({ "ask": id.0, "topic": topic, "question": question });
        insert_event(&tx, actor, Some(task), None, "ask-opened", &data)?;
        tx.commit()?;
        Ok(id)
    }

    /// The newest ask of a task with this topic.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn topic_ask(&self, task: TaskId, topic: &str) -> Result<Option<TopicAsk>, StoreError> {
        let raw: Option<(i64, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT id, state, answer FROM asks WHERE task_id = ?1 AND topic = ?2 ORDER BY id DESC LIMIT 1",
                params![task.0, topic],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        raw.map(|(id, state, answer)| {
            Ok(TopicAsk {
                id: AskId(id),
                state: state.parse()?,
                answer,
            })
        })
        .transpose()
    }

    /// Supersedes one ask that still waits, as when the question went away by itself.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn supersede_ask(
        &mut self,
        ask: AskId,
        task: TaskId,
        actor: Actor,
        reason: crate::hooks::SupersedeReason,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE asks SET state = 'superseded' WHERE id = ?1 AND state IN ('pending', 'open')",
            params![ask.0],
        )?;
        if changed > 0 {
            insert_event(
                &tx,
                actor,
                Some(task),
                None,
                crate::hooks::EVENT_ASK_SUPERSEDED,
                &serde_json::json!({ "ask": ask.0, "reason": reason.as_str() }),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Renames the topic of an ask, so a handled answer is not handled again.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_ask_topic(&self, ask: AskId, topic: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE asks SET topic = ?1 WHERE id = ?2",
            params![topic, ask.0],
        )?;
        Ok(())
    }

    /// Records a task's pull request, or updates its state. A row is the task's and the URL's: another task that names
    /// the same pull request gets a row of its own.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_pr(
        &mut self,
        task: TaskId,
        pr: &PrSeen<'_>,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let before: Option<String> = tx
            .query_row(
                "SELECT state FROM prs WHERE task_id = ?1 AND url = ?2",
                params![task.0, pr.url],
                |row| row.get(0),
            )
            .optional()?;
        tx.execute(
            &format!(
                "INSERT INTO prs (task_id, repo, number, url, state, checked_at) VALUES (?1, ?2, ?3, ?4, ?5, {NOW})
                 ON CONFLICT(task_id, url) DO UPDATE SET state = excluded.state, repo = excluded.repo,
                     number = excluded.number, checked_at = {NOW}"
            ),
            params![task.0, pr.repo, pr.number, pr.url, pr.state],
        )?;
        if before.as_deref() != Some(pr.state) {
            let mut data = serde_json::json!({
                "repo": pr.repo, "number": pr.number, "url": pr.url, "from": before, "to": pr.state,
            });
            if pr.state == "merged" {
                let merge: String = tx.query_row(
                    "SELECT merge_mode FROM tasks WHERE id = ?1",
                    params![task.0],
                    |row| row.get(0),
                )?;
                data["merge"] = serde_json::Value::String(merge);
            }
            insert_event(&tx, actor, Some(task), None, EVENT_PR_STATE, &data)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Stores what the git host said about a task's pull request beyond its state. A pull request the task has not
    /// recorded is left alone.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_pr_facts(
        &mut self,
        task: TaskId,
        url: &str,
        facts: &PrFacts,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE prs SET title = ?3, branch = ?4, head_sha = ?5, checks_state = ?6, checks_url = ?7,
                 review_state = ?8, mergeable = ?9, merged_at = ?10
             WHERE task_id = ?1 AND url = ?2",
            params![
                task.0,
                url,
                facts.title,
                facts.branch,
                facts.head_sha,
                facts.checks.as_str(),
                facts.checks_url,
                facts.review.as_str(),
                facts.mergeable.as_str(),
                facts.merged_at,
            ],
        )?;
        Ok(())
    }

    /// Notes a finding the first time it is seen. Returns whether it is new: a finding already noted and not
    /// resolved returns `false` and writes nothing, so a standing condition is logged once.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn raise_finding(
        &mut self,
        key: &str,
        rule: FindingId,
        task: Option<TaskId>,
        detail: &serde_json::Value,
        actor: Actor,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let inserted = tx.execute(
            &format!(
                "INSERT INTO findings (key, rule, task_id, detail, first_at) VALUES (?1, ?2, ?3, ?4, {NOW})
                 ON CONFLICT DO NOTHING"
            ),
            params![
                key,
                rule.as_str(),
                task.map(|id| id.0),
                serde_json::to_string(detail)?
            ],
        )?;
        if inserted > 0 {
            let data = serde_json::json!({ "rule": rule, "key": key, "detail": detail });
            insert_event(&tx, actor, task, None, "finding", &data)?;
        }
        tx.commit()?;
        Ok(inserted > 0)
    }

    /// Whether the migration-note check is due: it never ran, or last ran more than a day ago.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn migrations_check_due(&self) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT migrations_checked_at IS NULL OR julianday('now') - julianday(migrations_checked_at) >= 1
             FROM machine WHERE id = 1",
            [],
            |row| row.get(0),
        )?)
    }

    /// Records that the migration-note check just ran.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn mark_migrations_checked(&mut self) -> Result<(), StoreError> {
        self.conn.execute(
            &format!("UPDATE machine SET migrations_checked_at = {NOW} WHERE id = 1"),
            [],
        )?;
        Ok(())
    }

    /// The detail of the open finding with this key.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn finding_detail(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT detail FROM findings WHERE key = ?1 AND resolved_at IS NULL",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Sets the detail of the open finding with this key and returns the detail it had when it changed; `None` when it
    /// did not change or no such finding is open.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn refresh_finding_detail(
        &self,
        key: &str,
        detail: &serde_json::Value,
    ) -> Result<Option<String>, StoreError> {
        let before: Option<String> = self
            .conn
            .query_row(
                "SELECT detail FROM findings WHERE key = ?1 AND resolved_at IS NULL",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        let after = serde_json::to_string(detail)?;
        let Some(before) = before.filter(|before| *before != after) else {
            return Ok(None);
        };
        self.conn.execute(
            "UPDATE findings SET detail = ?1 WHERE key = ?2 AND resolved_at IS NULL",
            params![after, key],
        )?;
        Ok(Some(before))
    }

    /// Seconds since the open finding with this key was first raised, or none when no such finding is open.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn finding_age_s(&self, key: &str) -> Result<Option<u64>, StoreError> {
        let age: Option<i64> = self
            .conn
            .query_row(
                &format!(
                    "SELECT {} FROM findings WHERE key = ?1 AND resolved_at IS NULL",
                    age_of("first_at")
                ),
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(age.map(seconds))
    }

    /// The words of the task's `ladder` events, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn ladder_words(&self, task: TaskId) -> Result<Vec<String>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT json_extract(data, '$.rung') FROM events WHERE task_id = ?1 AND type = 'ladder'
                 AND json_extract(data, '$.rung') IS NOT NULL ORDER BY id",
            )?
            .query_map(params![task.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Seconds since the user was last told of the open finding with this key: its first sighting or the newest
    /// `finding-told` event, whichever is later. None when no such finding is open.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn finding_quiet_s(&self, key: &str) -> Result<Option<u64>, StoreError> {
        let first: Option<i64> = self
            .conn
            .query_row(
                &format!(
                    "SELECT {} FROM findings WHERE key = ?1 AND resolved_at IS NULL",
                    age_of("first_at")
                ),
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        let Some(first) = first else {
            return Ok(None);
        };
        let told: Option<i64> = self
            .conn
            .query_row(
                &format!(
                    "SELECT {} FROM events WHERE type = ?1 AND json_extract(data, '$.key') = ?2
                     ORDER BY id DESC LIMIT 1",
                    age_of("at")
                ),
                params![EVENT_FINDING_TOLD, key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(Some(seconds(told.map_or(first, |told| told.min(first)))))
    }

    /// Records that the user was told again of an open finding.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn note_finding_told(
        &self,
        key: &str,
        rule: FindingId,
        task: Option<TaskId>,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let data = serde_json::json!({ "rule": rule, "key": key });
        insert_event(&self.conn, actor, task, None, EVENT_FINDING_TOLD, &data)?;
        Ok(())
    }

    /// The open findings, oldest first, with their task's name.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn open_findings(&self) -> Result<Vec<OpenFinding>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT f.rule, f.task_id, t.project || '-' || t.slug, {}
             FROM findings f LEFT JOIN tasks t ON t.id = f.task_id
             WHERE f.resolved_at IS NULL ORDER BY f.id",
            age_of("f.first_at")
        ))?;
        let rows = statement.query_map([], |row| {
            Ok(OpenFinding {
                rule: row.get(0)?,
                task_id: row.get::<_, Option<i64>>(1)?.map(TaskId),
                task: row.get(2)?,
                open_s: seconds(row.get(3)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The keys of the open findings of a rule, oldest first.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn open_finding_keys(&self, rule: FindingId) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT key FROM findings WHERE rule = ?1 AND resolved_at IS NULL ORDER BY id",
        )?;
        let rows = statement.query_map(params![rule.as_str()], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Resolves the open findings of a rule whose key is not in `still_open`, logging each. Returns the keys.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn resolve_findings(
        &mut self,
        rule: FindingId,
        still_open: &[String],
        actor: Actor,
    ) -> Result<Vec<String>, StoreError> {
        self.resolve_rule_text(rule.as_str(), still_open, actor)
    }

    /// Resolves every open finding of a rule that no longer exists, named by its stored text, logging each. Returns the keys.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn resolve_retired_findings(
        &mut self,
        rule: &str,
        actor: Actor,
    ) -> Result<Vec<String>, StoreError> {
        self.resolve_rule_text(rule, &[], actor)
    }

    fn resolve_rule_text(
        &mut self,
        rule: &str,
        still_open: &[String],
        actor: Actor,
    ) -> Result<Vec<String>, StoreError> {
        let tx = self.conn.transaction()?;
        let open: Vec<(String, Option<i64>)> = {
            let mut statement = tx.prepare(
                "SELECT key, task_id FROM findings WHERE rule = ?1 AND resolved_at IS NULL ORDER BY id",
            )?;
            let rows = statement.query_map(params![rule], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut resolved = Vec::new();
        for (key, task) in open {
            if still_open.contains(&key) {
                continue;
            }
            tx.execute(
                &format!(
                    "UPDATE findings SET resolved_at = {NOW} WHERE key = ?1 AND resolved_at IS NULL"
                ),
                params![key],
            )?;
            let data = serde_json::json!({ "rule": rule, "key": key });
            insert_event(&tx, actor, task.map(TaskId), None, "finding-cleared", &data)?;
            resolved.push(key);
        }
        tx.commit()?;
        Ok(resolved)
    }

    /// Whether the session started a turn (`prompt`) or ran a counted tool (`tool-used`: the tracked tools and
    /// background starts, not every Bash, Read or Edit) after the open finding with this key was first raised. Only those
    /// two events count as moving: `rules-injected` and a changed screen do not. False when no such finding is open.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn session_moved_since_finding(
        &self,
        key: &str,
        session: &str,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM findings f JOIN events e ON e.session_id = ?2 AND e.at >= f.first_at
                 WHERE f.key = ?1 AND f.resolved_at IS NULL AND e.type IN (?3, ?4))",
            params![key, session, EVENT_PROMPT, EVENT_TOOL],
            |row| row.get(0),
        )?)
    }

    /// The hash of the screen the tick last looked at for a session.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn screen_sample(&self, session: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT hash FROM screen_samples WHERE session_id = ?1",
                params![session],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Remembers the hash of a session's screen.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_screen_sample(&self, session: &str, hash: &str) -> Result<(), StoreError> {
        self.conn.execute(
            &format!(
                "INSERT INTO screen_samples (session_id, hash, at) VALUES (?1, ?2, {NOW})
                 ON CONFLICT(session_id) DO UPDATE SET hash = excluded.hash, at = {NOW}"
            ),
            params![session, hash],
        )?;
        Ok(())
    }

    /// Forgets a session's screen, once it moves again.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn clear_screen_sample(&self, session: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM screen_samples WHERE session_id = ?1",
            params![session],
        )?;
        Ok(())
    }

    /// The file sizes of the last tick.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn file_samples(&self) -> Result<BTreeMap<String, u64>, StoreError> {
        let mut statement = self.conn.prepare("SELECT path, size FROM file_samples")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        rows.map(|row| {
            row.map(|(path, size)| (path, seconds(size)))
                .map_err(Into::into)
        })
        .collect()
    }

    /// Replaces the remembered file sizes.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn replace_file_samples(
        &mut self,
        samples: &BTreeMap<String, u64>,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM file_samples", [])?;
        for (path, size) in samples {
            let size = i64::try_from(*size).unwrap_or(i64::MAX);
            tx.execute(
                "INSERT INTO file_samples (path, size) VALUES (?1, ?2)",
                params![path, size],
            )?;
        }
        tx.execute(
            &format!("UPDATE machine SET runaway_sampled_at = {NOW} WHERE id = 1"),
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Seconds since the remembered file sizes were taken, `None` when none were.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn file_samples_age_s(&self) -> Result<Option<u64>, StoreError> {
        let sql = format!(
            "SELECT {} FROM machine WHERE id = 1",
            age_of("runaway_sampled_at")
        );
        let age: Option<i64> = self.conn.query_row(&sql, [], |row| row.get(0))?;
        Ok(age.map(seconds))
    }

    /// Seconds since the last finished tick, `None` when no tick ever ran.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_tick_age_s(&self) -> Result<Option<u64>, StoreError> {
        let sql = format!(
            "SELECT {} FROM machine WHERE id = 1",
            age_of("last_tick_at")
        );
        let age: Option<i64> = self.conn.query_row(&sql, [], |row| row.get(0))?;
        Ok(age.map(seconds))
    }

    /// Records a finished tick; returns whether a tick ran before.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_tick(&self) -> Result<bool, StoreError> {
        let before: Option<String> =
            self.conn
                .query_row("SELECT last_tick_at FROM machine WHERE id = 1", [], |row| {
                    row.get(0)
                })?;
        self.conn.execute(
            &format!("UPDATE machine SET last_tick_at = {NOW} WHERE id = 1"),
            [],
        )?;
        Ok(before.is_some())
    }

    /// The sessions of tasks in a running state whose rules version is older than the machine's.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn sessions_behind_rules(&self) -> Result<Vec<(TaskId, String, i64)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT t.id, s.id, s.rules_seen FROM sessions s JOIN tasks t ON t.id = s.task_id
             JOIN machine m ON m.id = 1
             WHERE s.state = 'live' AND t.state IN ('working', 'needs_user', 'in_review', 'merged')
                 AND s.rules_seen < m.rules_version
             ORDER BY t.id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((TaskId(row.get(0)?), row.get(1)?, row.get(2)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

impl Store {
    /// The `id` field of the newest event of `kind`, when there is one; the cursor of the push outbox.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_event_id_field(&self, kind: &str) -> Result<Option<String>, StoreError> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM events WHERE type = ?1 ORDER BY id DESC LIMIT 1",
                params![kind],
                |row| row.get(0),
            )
            .optional()?;
        Ok(data
            .and_then(|data| serde_json::from_str::<serde_json::Value>(&data).ok())
            .and_then(|value| {
                value
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            }))
    }
}

impl Store {
    /// The id of the newest event of `kind` that belongs to no task, with its data, or none when there is none.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_global_event(
        &self,
        kind: &str,
    ) -> Result<Option<(i64, serde_json::Value)>, StoreError> {
        let found: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id, data FROM events WHERE type = ?1 AND task_id IS NULL ORDER BY id DESC LIMIT 1",
                params![kind],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(found.map(|(id, data)| {
            (
                id,
                serde_json::from_str(&data).unwrap_or(serde_json::Value::Null),
            )
        }))
    }

    /// The id of the task's newest transition into `state`, or none when it never made one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn transition_event_id(
        &self,
        task: TaskId,
        state: TaskState,
    ) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM events WHERE task_id = ?1 AND type = 'transition'
                 AND json_extract(data, '$.to') = ?2 ORDER BY id DESC LIMIT 1",
                params![task.0, state.as_str()],
                |row| row.get(0),
            )
            .optional()?)
    }
}

/// One event of a kind with its id and data, oldest first: [`Store::events_of_kind_after`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindEvent {
    /// The event's id.
    pub id: i64,
    /// Its JSON data.
    pub data: serde_json::Value,
}

/// An event of one kind with how long ago it was logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentEvent {
    /// Seconds since the event was logged.
    pub age_s: u64,
    /// The session the event names, if any.
    pub session: Option<String>,
    /// Its JSON data.
    pub data: serde_json::Value,
}

impl Store {
    /// The events of `kind` logged within the last `within_s` seconds, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn events_of_kind_within(
        &self,
        kind: &str,
        within_s: u64,
    ) -> Result<Vec<RecentEvent>, StoreError> {
        let sql = format!(
            "SELECT {}, session_id, data FROM events WHERE type = ?1 AND {} <= ?2 ORDER BY id",
            age_of("at"),
            age_of("at")
        );
        let mut statement = self.conn.prepare(&sql)?;
        let limit = i64::try_from(within_s).unwrap_or(i64::MAX);
        let rows = statement.query_map(params![kind, limit], |row| {
            let age: i64 = row.get(0)?;
            let data: String = row.get(2)?;
            Ok(RecentEvent {
                age_s: seconds(age),
                session: row.get(1)?,
                data: serde_json::from_str(&data).unwrap_or(serde_json::Value::Null),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The events of `kind` whose id is above `after`, oldest first, at most `limit`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn events_of_kind_after(
        &self,
        kind: &str,
        after: i64,
        limit: u32,
    ) -> Result<Vec<KindEvent>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, data FROM events WHERE type = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
        )?;
        let rows = statement.query_map(params![kind, after, limit], |row| {
            let data: String = row.get(1)?;
            Ok(KindEvent {
                id: row.get(0)?,
                data: serde_json::from_str(&data).unwrap_or(serde_json::Value::Null),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod kind_event_tests {
    use super::*;

    #[test]
    fn events_of_a_kind_come_after_the_cursor_oldest_first() {
        let store = Store::open_in_memory().unwrap();
        for text in ["a", "b"] {
            store
                .append_event(
                    Actor::Tick,
                    None,
                    None,
                    "notice-held",
                    &serde_json::json!({ "text": text }),
                )
                .unwrap();
            store
                .append_event(Actor::Tick, None, None, "other", &serde_json::json!({}))
                .unwrap();
        }
        let all = store.events_of_kind_after("notice-held", 0, 10).unwrap();
        let texts: Vec<&str> = all
            .iter()
            .map(|event| event.data["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts, ["a", "b"], "only the kind, oldest first");
        let rest = store
            .events_of_kind_after("notice-held", all[0].id, 10)
            .unwrap();
        assert_eq!(rest.len(), 1, "after the cursor");
        assert_eq!(rest[0].data["text"], "b");
    }
}
