//! The events and intervals `headwork usage --stalls` measures quiet gaps from (`headwork_core::stalls`).

use std::collections::{BTreeMap, BTreeSet};

use headwork_core::TaskState;
use headwork_core::stalls::{Activity, ActivityKind, PromptKind, SessionTrace, Span};

use crate::hooks::EVENT_ASK_SUPERSEDED;
use crate::{BACKGROUND_MAX_AGE, EVENT_DENY, EVENT_SESSION_END, EVENT_STOP, EVENT_WOULD_DENY};
use rusqlite::{Row, params};

use crate::{Store, StoreError};

const EPOCH: &str = "CAST(strftime('%s', at) AS INTEGER)";

/// When the ask `a.id` was first superseded, as SQL for a query over `asks a` that binds the event type as `?1`.
const SUPERSEDED_AT: &str = "(SELECT MIN(e.at) FROM events e
     WHERE e.type = ?1 AND json_valid(e.data) AND json_extract(e.data, '$.ask') = a.id)";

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
        "tool-used"
            if data.get("tool").and_then(serde_json::Value::as_str) == Some("AskUserQuestion") =>
        {
            ActivityKind::AskOpened
        }
        "tool-used" => ActivityKind::Tool {
            background: data.get("background").and_then(serde_json::Value::as_bool) == Some(true)
                && data.get("key").is_none_or(serde_json::Value::is_null),
        },
        "tool-pre" => ActivityKind::Tool { background: false },
        "report" => ActivityKind::Report,
        EVENT_STOP => ActivityKind::Stopped,
        EVENT_DENY | EVENT_WOULD_DENY => ActivityKind::Refused {
            stop: data.get("hook").and_then(serde_json::Value::as_str) == Some("Stop"),
        },
        "ask-opened" => ActivityKind::AskOpened,
        "ask-answered" => ActivityKind::AskAnswered,
        _ => return None,
    })
}

#[derive(Default)]
struct OpenBackground {
    open: BTreeMap<String, usize>,
    finished: BTreeSet<String>,
    keyed: BTreeSet<String>,
}

fn text_of(data: &serde_json::Value, key: &str) -> Option<String> {
    data.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

fn flag_of(data: &serde_json::Value, key: &str) -> Option<bool> {
    data.get(key).and_then(serde_json::Value::as_bool)
}

fn notified_keys(data: &serde_json::Value) -> Vec<String> {
    let mut keys: Vec<String> = data
        .get("ended")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|key| key.as_str().map(str::to_owned))
        .collect();
    if flag_of(data, "final") != Some(false)
        && let Some(agent) = text_of(data, "agent")
    {
        keys.push(agent);
    }
    keys
}

fn apply_event(
    trace: &mut SessionTrace,
    open: &mut OpenBackground,
    kind: &str,
    at: i64,
    data: &serde_json::Value,
) {
    if kind == EVENT_SESSION_END {
        for index in std::mem::take(&mut open.open).into_values() {
            trace.background[index].end = at;
        }
        return;
    }
    if kind == "tool-used" {
        if let Some(key) = text_of(data, "key")
            && flag_of(data, "background") == Some(true)
        {
            trace.background.push(Span {
                start: at,
                end: at + i64::from(BACKGROUND_MAX_AGE),
            });
            open.open.insert(key, trace.background.len() - 1);
        }
        if let Some(index) = text_of(data, "stopped").and_then(|key| open.open.remove(&key)) {
            trace.background[index].end = at;
        }
    }
    let notification = kind == "prompt" && flag_of(data, "notification") == Some(true);
    if notification {
        for key in notified_keys(data) {
            if let Some(index) = open.open.remove(&key) {
                trace.background[index].end = at;
            }
        }
    } else if kind == "prompt" {
        open.finished.clear();
    }
    let Some(mut activity) = activity_of(kind, data) else {
        return;
    };
    let finishes = notification
        && flag_of(data, "final") != Some(false)
        && text_of(data, "agent")
            .is_none_or(|agent| !open.keyed.contains(&agent) && open.finished.insert(agent));
    if notification && !finishes && activity == ActivityKind::Prompt(PromptKind::Notification) {
        activity = ActivityKind::Prompt(PromptKind::Monitor);
    }
    trace.activity.push(Activity { at, kind: activity });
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

    /// The activity of every worker session of a code, explore or plain task, with the intervals that hold a session
    /// still (asks of the task, `headwork wait` runs of the session and jobs of the task) and the states of its parts.
    /// The sessions the Stop gate exempts are left out: review tasks and standing ones.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn stall_traces(&self) -> Result<Vec<SessionTrace>, StoreError> {
        let mut traces: BTreeMap<String, (i64, SessionTrace)> = BTreeMap::new();
        let stops_since: Option<i64> = self.conn.query_row(
            &format!("SELECT MIN({EPOCH}) FROM events WHERE type = ?1"),
            params![EVENT_STOP],
            |row| row.get(0),
        )?;
        let mut sessions = self.conn.prepare(
            "SELECT s.id, t.id, t.project || '-' || t.slug FROM sessions s JOIN tasks t ON t.id = s.task_id
             WHERE s.role = 'worker' AND t.kind IN ('code', 'explore', 'task') AND t.keep = 0",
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
                        background: Vec::new(),
                        parts: Vec::new(),
                        stops_since,
                    },
                ),
            );
        }
        let mut open_background: BTreeMap<String, OpenBackground> = BTreeMap::new();
        let mut keyed = self.conn.prepare(
            "SELECT DISTINCT session_id, json_extract(data, '$.key') FROM events
             WHERE session_id IS NOT NULL AND type = 'tool-used' AND json_extract(data, '$.key') IS NOT NULL",
        )?;
        for row in keyed.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (session, key) = row?;
            open_background
                .entry(session)
                .or_default()
                .keyed
                .insert(key);
        }
        let mut events = self.conn.prepare(&format!(
            "SELECT session_id, type, {EPOCH}, data FROM events
             WHERE session_id IS NOT NULL
               AND type IN ('prompt', 'tool-used', 'tool-pre', 'report', 'ask-opened', 'ask-answered', 'session-end',
                            '{EVENT_STOP}', '{EVENT_DENY}', '{EVENT_WOULD_DENY}')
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
            let open = open_background.entry(session).or_default();
            apply_event(trace, open, &kind, at, &data);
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
        let mut statement = self.conn.prepare(&format!(
            "SELECT session_id, type, {EPOCH}, json_extract(data, '$.pid'),
                    COALESCE(json_extract(data, '$.notification'), 0)
             FROM events
             WHERE session_id IS NOT NULL AND type IN ('wait-started', 'wait-ended', 'prompt', '{EVENT_SESSION_END}')
             ORDER BY id"
        ))?;
        let mut open: BTreeMap<(String, i64), i64> = BTreeMap::new();
        let close = |traces: &mut BTreeMap<String, (i64, SessionTrace)>,
                     session: &str,
                     start: i64,
                     end: i64| {
            if let Some((_, trace)) = traces.get_mut(session) {
                trace.waits.push(Span { start, end });
            }
        };
        for row in statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })? {
            let (session, kind, at, pid, notification) = row?;
            let pid = pid.unwrap_or(0);
            match kind.as_str() {
                "wait-started" => {
                    if let Some(start) = open.insert((session.clone(), pid), at) {
                        close(traces, &session, start, at);
                    }
                }
                "wait-ended" => {
                    if let Some(start) = open.remove(&(session.clone(), pid)) {
                        close(traces, &session, start, at);
                    }
                }
                "prompt" if notification == 0 => {
                    let ended: Vec<_> = open
                        .keys()
                        .filter(|(s, _)| *s == session)
                        .cloned()
                        .collect();
                    for key in ended {
                        if let Some(start) = open.remove(&key) {
                            close(traces, &session, start, at);
                        }
                    }
                }
                "prompt" => {}
                _ => {
                    let ended: Vec<_> = open
                        .keys()
                        .filter(|(s, _)| *s == session)
                        .cloned()
                        .collect();
                    for key in ended {
                        if let Some(start) = open.remove(&key) {
                            close(traces, &session, start, at);
                        }
                    }
                }
            }
        }
        for ((session, _), start) in open {
            let end = last_event
                .get(&session)
                .copied()
                .unwrap_or(start)
                .max(start);
            close(traces, &session, start, end);
        }
        Ok(())
    }

    fn add_task_facts(
        &self,
        traces: &mut BTreeMap<String, (i64, SessionTrace)>,
        by_task: &BTreeMap<i64, Vec<String>>,
    ) -> Result<(), StoreError> {
        let states = self.task_states()?;
        let mut parts = self
            .conn
            .prepare("SELECT parent_id, id FROM tasks WHERE parent_id IS NOT NULL ORDER BY id")?;
        let mut parts_of: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for row in parts.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))? {
            let (parent, part) = row?;
            parts_of.entry(parent).or_default().push(part);
        }
        for (task, trace) in traces.values_mut() {
            trace.states = states.get(task).cloned().unwrap_or_default();
            trace.parts = parts_of
                .get(task)
                .into_iter()
                .flatten()
                .filter_map(|part| states.get(part).cloned())
                .collect();
        }
        let mut asks = self.conn.prepare(&format!(
            "SELECT a.task_id, CAST(strftime('%s', a.created_at) AS INTEGER),
                    CASE WHEN a.answered_at IS NOT NULL THEN CAST(strftime('%s', a.answered_at) AS INTEGER)
                         WHEN a.state IN ('pending', 'open') THEN NULL
                         ELSE CAST(strftime('%s', COALESCE({SUPERSEDED_AT}, a.created_at)) AS INTEGER) END
             FROM asks a WHERE a.task_id IS NOT NULL",
        ))?;
        let mut jobs = self.conn.prepare(
            "SELECT task_id, CAST(strftime('%s', started_at) AS INTEGER),
                    CASE WHEN ended_at IS NOT NULL THEN CAST(strftime('%s', ended_at) AS INTEGER)
                         WHEN state IN ('done', 'failed') THEN CAST(strftime('%s', started_at) AS INTEGER)
                         ELSE NULL END
             FROM jobs WHERE task_id IS NOT NULL",
        )?;
        let spans = |row: &Row<'_>| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        };
        let asks = asks
            .query_map(params![EVENT_ASK_SUPERSEDED], spans)?
            .collect::<Result<Vec<_>, _>>()?;
        let jobs = jobs.query_map([], spans)?.collect::<Result<Vec<_>, _>>()?;
        for (rows, is_ask) in [(asks, true), (jobs, false)] {
            for (task, start, end) in rows {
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

    fn task_states(&self) -> Result<BTreeMap<i64, Vec<(i64, TaskState)>>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT task_id, {EPOCH}, json_extract(data, '$.to') FROM events
             WHERE type = 'transition' AND task_id IS NOT NULL ORDER BY id"
        ))?;
        let mut states: BTreeMap<i64, Vec<(i64, TaskState)>> = BTreeMap::new();
        for row in statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })? {
            let (task, at, to) = row?;
            if let Some(state) = to.and_then(|text| text.parse::<TaskState>().ok()) {
                states.entry(task).or_default().push((at, state));
            }
        }
        Ok(states)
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
