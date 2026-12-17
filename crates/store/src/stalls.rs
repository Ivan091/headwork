//! The events and intervals `headwork usage --stalls` measures quiet gaps from (`headwork_core::stalls`).

use std::collections::BTreeMap;

use headwork_core::TaskState;
use headwork_core::stalls::{Activity, ActivityKind, PromptKind, SessionTrace, Span};
use rusqlite::params;

use crate::{Store, StoreError};

const EPOCH: &str = "CAST(strftime('%s', at) AS INTEGER)";

fn prompt_kind(data: &serde_json::Value) -> PromptKind {
    let flag = |key: &str| data.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    if flag("pr_comment") {
        PromptKind::PrComment
    } else if flag("neutral") {
        PromptKind::Headwork
    } else if flag("notification") {
        PromptKind::Notification
    } else if flag("cross_session") {
        PromptKind::CrossSession
    } else {
        PromptKind::User
    }
}

fn activity_of(kind: &str, data: &serde_json::Value) -> Option<ActivityKind> {
    Some(match kind {
        "prompt" => ActivityKind::Prompt(prompt_kind(data)),
        "tool-used" => ActivityKind::Tool {
            background: data.get("background").and_then(serde_json::Value::as_bool) == Some(true),
        },
        "tool-pre" => ActivityKind::Tool { background: false },
        "report" => ActivityKind::Report {
            closing: matches!(
                data.get("status").and_then(serde_json::Value::as_str),
                Some("blocked" | "done")
            ),
        },
        "ask-opened" => ActivityKind::AskOpened,
        "ask-answered" => ActivityKind::AskAnswered,
        _ => return None,
    })
}

impl Store {
    /// The seconds since the epoch of an instant the store wrote.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn epoch_of(&self, instant: &str) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT CAST(strftime('%s', ?1) AS INTEGER)",
            params![instant],
            |row| row.get(0),
        )?)
    }

    /// The activity of every worker session of a code, review, explore or plain task, with the intervals that hold a
    /// session still: asks of the task, `headwork wait` runs of the session and jobs of the task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn stall_traces(&self) -> Result<Vec<SessionTrace>, StoreError> {
        let mut traces: BTreeMap<String, (i64, SessionTrace)> = BTreeMap::new();
        let mut sessions = self.conn.prepare(
            "SELECT s.id, t.id, t.project || '-' || t.slug FROM sessions s JOIN tasks t ON t.id = s.task_id
             WHERE s.role = 'worker' AND t.kind IN ('code', 'review', 'explore', 'task')",
        )?;
        for row in sessions.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })? {
            let (session, task_id, task) = row?;
            traces.insert(
                session.clone(),
                (
                    task_id,
                    SessionTrace {
                        task,
                        session,
                        states: Vec::new(),
                        activity: Vec::new(),
                        asks: Vec::new(),
                        waits: Vec::new(),
                        jobs: Vec::new(),
                    },
                ),
            );
        }
        let mut events = self.conn.prepare(&format!(
            "SELECT session_id, type, {EPOCH}, data FROM events
             WHERE session_id IS NOT NULL
               AND type IN ('prompt', 'tool-used', 'tool-pre', 'report', 'ask-opened', 'ask-answered')
             ORDER BY id"
        ))?;
        for row in events.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })? {
            let (session, kind, at, data) = row?;
            let Some((_, trace)) = traces.get_mut(&session) else {
                continue;
            };
            let data = serde_json::from_str(&data).unwrap_or(serde_json::Value::Null);
            if let Some(kind) = activity_of(&kind, &data) {
                trace.activity.push(Activity { at, kind });
            }
        }
        self.add_waits(&mut traces)?;
        let mut by_task: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        for (session, (task, _)) in &traces {
            by_task.entry(*task).or_default().push(session.clone());
        }
        self.add_task_facts(&mut traces, &by_task)?;
        Ok(traces.into_values().map(|(_, trace)| trace).collect())
    }

    fn add_waits(
        &self,
        traces: &mut BTreeMap<String, (i64, SessionTrace)>,
    ) -> Result<(), StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT session_id, type, {EPOCH}, json_extract(data, '$.pid') FROM events
             WHERE session_id IS NOT NULL AND type IN ('wait-started', 'wait-ended') ORDER BY id"
        ))?;
        let mut last_event: BTreeMap<String, i64> = BTreeMap::new();
        let mut latest = self.conn.prepare(&format!(
            "SELECT session_id, MAX({EPOCH}) FROM events WHERE session_id IS NOT NULL GROUP BY session_id"
        ))?;
        for row in latest.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })? {
            let (session, at) = row?;
            last_event.insert(session, at);
        }
        let mut open: BTreeMap<(String, i64), i64> = BTreeMap::new();
        for row in statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })? {
            let (session, kind, at, pid) = row?;
            let pid = pid.unwrap_or(0);
            if kind == "wait-started" {
                open.insert((session, pid), at);
                continue;
            }
            if let Some(start) = open.remove(&(session.clone(), pid))
                && let Some((_, trace)) = traces.get_mut(&session)
            {
                trace.waits.push(Span { start, end: at });
            }
        }
        for ((session, _), start) in open {
            let end = last_event
                .get(&session)
                .copied()
                .unwrap_or(start)
                .max(start);
            if let Some((_, trace)) = traces.get_mut(&session) {
                trace.waits.push(Span { start, end });
            }
        }
        Ok(())
    }

    fn add_task_facts(
        &self,
        traces: &mut BTreeMap<String, (i64, SessionTrace)>,
        by_task: &BTreeMap<i64, Vec<String>>,
    ) -> Result<(), StoreError> {
        let mut states = self.conn.prepare(&format!(
            "SELECT task_id, {EPOCH}, json_extract(data, '$.to') FROM events
             WHERE type = 'transition' AND task_id IS NOT NULL ORDER BY id"
        ))?;
        for row in states.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })? {
            let (task, at, to) = row?;
            let Some(state) = to.and_then(|text| text.parse::<TaskState>().ok()) else {
                continue;
            };
            for session in by_task.get(&task).into_iter().flatten() {
                if let Some((_, trace)) = traces.get_mut(session) {
                    trace.states.push((at, state));
                }
            }
        }
        let mut asks = self.conn.prepare(
            "SELECT task_id, CAST(strftime('%s', created_at) AS INTEGER),
                    CASE WHEN answered_at IS NOT NULL THEN CAST(strftime('%s', answered_at) AS INTEGER)
                         WHEN state IN ('pending', 'open') THEN NULL
                         ELSE CAST(strftime('%s', created_at) AS INTEGER) END
             FROM asks WHERE task_id IS NOT NULL",
        )?;
        let mut jobs = self.conn.prepare(
            "SELECT task_id, CAST(strftime('%s', started_at) AS INTEGER),
                    CASE WHEN ended_at IS NOT NULL THEN CAST(strftime('%s', ended_at) AS INTEGER)
                         WHEN state IN ('done', 'failed') THEN CAST(strftime('%s', started_at) AS INTEGER)
                         ELSE NULL END
             FROM jobs WHERE task_id IS NOT NULL",
        )?;
        for (statement, is_ask) in [(&mut asks, true), (&mut jobs, false)] {
            for row in statement.query_map(params![], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })? {
                let (task, start, end) = row?;
                let span = Span {
                    start,
                    end: end.unwrap_or(i64::MAX),
                };
                for session in by_task.get(&task).into_iter().flatten() {
                    if let Some((_, trace)) = traces.get_mut(session) {
                        if is_ask {
                            trace.asks.push(span);
                        } else {
                            trace.jobs.push(span);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn kind(json: &str) -> PromptKind {
        prompt_kind(&serde_json::from_str(json).unwrap())
    }

    #[test]
    fn a_headwork_line_is_neither_a_user_prompt_nor_a_notification() {
        assert_eq!(
            kind(r#"{"notification":true,"neutral":true}"#),
            PromptKind::Headwork
        );
        assert_eq!(
            kind(r#"{"notification":true,"neutral":true,"pr_comment":true}"#),
            PromptKind::PrComment
        );
        assert_eq!(kind(r#"{"notification":true}"#), PromptKind::Notification);
        assert_eq!(kind(r#"{"cross_session":true}"#), PromptKind::CrossSession);
        assert_eq!(kind("{}"), PromptKind::User);
    }
}
