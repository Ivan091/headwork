//! What the Claude Code hooks read and write: the calling session, the rules version, recent tool calls and the turn
//! since the last prompt.

use headwork_core::{Actor, Role, SessionState};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::queries::insert_event;
use crate::records::{AskId, TaskId};
use crate::{NOW, Store, StoreError};

/// The event that records the rules a session got.
pub const EVENT_RULES_INJECTED: &str = "rules-injected";

/// How the rules reached a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RulesSent {
    /// In one hook string.
    Whole,
    /// Cut into two hook strings.
    Parts,
    /// As a pointer to one rendered file.
    File,
}

/// One delivery of the rules to a session.
#[derive(Debug, Clone, Copy)]
pub struct Injection<'a> {
    /// The rules version.
    pub version: i64,
    /// How they were sent.
    pub how: RulesSent,
    /// The length of each rules string, in characters.
    pub strings: &'a [usize],
    /// Whether they were sent at the session's start, not after a mid-session change.
    pub at_start: bool,
}

/// The event a `UserPromptSubmit` hook records; a turn starts there.
pub const EVENT_PROMPT: &str = "prompt";
/// The event a `Stop` hook records when it lets the turn end: the session sits at its prompt.
pub const EVENT_STOP: &str = "turn-stopped";
/// The event a `PostToolUse` hook records for a tool the checks count.
pub const EVENT_TOOL: &str = "tool-used";

/// The event the `SessionEnd` hook logs: background work the session started before it no longer runs.
pub const EVENT_SESSION_END: &str = "session-end";

/// The age in seconds after which a background start no notification ended counts as over.
///
/// Its notification may have been lost (a restart, a hook that did not run); the tick's nudge is the backstop past it.
pub const BACKGROUND_MAX_AGE: u32 = 24 * 60 * 60;
/// The event a `PreToolUse` hook records for a push before it runs, which the ask-push check reads, and for the first tool
/// call of a stalled session, which ends the stall.
pub const EVENT_TOOL_PRE: &str = "tool-pre";
/// How long a push recorded only at `PreToolUse` counts for an ask, in seconds: the same batch of tool calls.
pub(crate) const PRE_ONLY_GRACE_SECS: u32 = 5;
/// The event of an ask superseded without an answer; its time is when the ask closed.
pub(crate) const EVENT_ASK_SUPERSEDED: &str = "ask-superseded";

/// Why an ask ended without an answer; the `reason` of its `ask-superseded` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupersedeReason {
    /// The user typed a prompt instead of answering the dialog.
    UserTypedPast,
    /// The session asked again before the first ask was answered.
    SessionAskedAgain,
    /// The task closed.
    TaskClosed,
    /// The task was parked for a restart.
    Parked,
    /// The question went away by itself (a dialog that is gone, a worktree decided another way).
    QuestionGone,
    /// The session that asked is gone; the resumed session asks again.
    SessionLost,
}

impl SupersedeReason {
    /// The word the event records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserTypedPast => "user-typed-past",
            Self::SessionAskedAgain => "session-asked-again",
            Self::TaskClosed => "task-closed",
            Self::Parked => "parked",
            Self::QuestionGone => "question-gone",
            Self::SessionLost => "session-lost",
        }
    }

    /// The reason in words for the digest, or none for the words of a reason that is no loss.
    #[must_use]
    pub fn lost_text(word: &str) -> Option<&'static str> {
        match word {
            "user-typed-past" => Some("the user typed past it"),
            "session-asked-again" => Some("the session asked again"),
            "question-gone" => Some("the question went away"),
            _ => None,
        }
    }
}
/// The event of a deny that blocked.
pub const EVENT_DENY: &str = "deny";
/// The event of a deny that shadow mode only logged.
pub const EVENT_WOULD_DENY: &str = "would-deny";
/// The event that records a user-only command the user allowed for one task.
pub const EVENT_USER_ONLY_ALLOWED: &str = "user-only-allowed";

/// The event an `Allow` answer naming Fable records: the task may use Fable.
pub const EVENT_FABLE_ALLOWED: &str = "fable-allowed";
/// `headwork release` dispatched the release workflow: who asked (`by`), the commit and the run.
pub const EVENT_RELEASE_TRIGGERED: &str = "release-triggered";

type RawHookSession = (
    String,
    Option<i64>,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
);

/// The calling session, as a hook sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HookSession {
    /// The Claude session id.
    pub id: String,
    /// The task, none for a session without a task.
    pub task_id: Option<TaskId>,
    /// The role.
    pub role: Role,
    /// The process state.
    pub state: SessionState,
    /// The rules version it last received.
    pub rules_seen: i64,
    /// The host pane.
    pub host_surface: Option<String>,
    /// The id of the conversation `claude` switched to after `/clear` or `/resume`, none while it is the session's own.
    pub conversation_id: Option<String>,
}

impl HookSession {
    /// Whether a hook whose stdin carries `claude_id` comes from this session's own conversation: the session's id, or
    /// the conversation it switched to. An absent id is the session's own.
    #[must_use]
    pub fn owns(&self, claude_id: Option<&str>) -> bool {
        claude_id.is_none_or(|id| id == self.id || self.conversation_id.as_deref() == Some(id))
    }
}

/// The rules version and the hash of the rules it stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RulesVersion {
    /// Bumped on every change.
    pub version: i64,
    /// The hash of the rules files at that version.
    pub hash: Option<String>,
}

/// What a session did since its last prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact the stop gate reads"
)]
pub struct TurnSoFar {
    /// It asked with `AskUserQuestion`.
    pub asked: bool,
    /// It reported: `done` or `blocked` through the MCP `report` tool, or a `report` output on its ticket. A message
    /// to another session is no report.
    pub reported: bool,
    /// It reported `done` through the MCP `report` tool.
    pub reported_done: bool,
    /// Background work it started still runs and will notify it ([`Store::background_live`]): the one reading the
    /// `Stop` gate and the tick share.
    pub background: bool,
    /// Stops denied (or that would have been) since the prompt.
    pub stops_denied: u32,
}

/// One piece of background work a session waits for ([`Store::background_open`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundWork {
    /// The event that recorded its start.
    pub event: i64,
    /// The id Claude Code gave it, when it named one.
    pub key: Option<String>,
    /// The tool that started it.
    pub tool: String,
    /// The description the call gave, when it gave one.
    pub label: Option<String>,
}

impl Store {
    /// The session with this id, as a hook sees it.
    ///
    /// # Errors
    ///
    /// Returns a read error or an unknown stored word.
    pub fn hook_session(&self, id: &str) -> Result<Option<HookSession>, StoreError> {
        let raw: Option<RawHookSession> = self
            .conn
            .query_row(
                "SELECT id, task_id, role, state, rules_seen, host_surface, conversation_id FROM sessions WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()?;
        raw.map(
            |(id, task, role, state, rules_seen, host_surface, conversation_id)| {
                Ok(HookSession {
                    id,
                    task_id: task.map(TaskId),
                    role: role.parse()?,
                    state: state.parse()?,
                    rules_seen,
                    host_surface,
                    conversation_id,
                })
            },
        )
        .transpose()
    }

    /// Records the conversation `claude` switched to after `/clear` or `/resume`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_session_conversation(&self, id: &str, conversation: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE sessions SET conversation_id = ?1 WHERE id = ?2",
            params![conversation, id],
        )?;
        Ok(())
    }

    /// The `reason` of the session's newest `session-end` event, unless a `conversation-adopted` event came after it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_session_end_reason(&self, id: &str) -> Result<Option<String>, StoreError> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM events WHERE session_id = ?1 AND type IN ('session-end', 'conversation-adopted') \
                 ORDER BY id DESC LIMIT 1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(data
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|value| {
                value
                    .get("reason")
                    .and_then(|reason| reason.as_str().map(str::to_owned))
            }))
    }

    /// Marks a hook event for the session: `last_event_at` moves on.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn touch_session(&self, id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            &format!("UPDATE sessions SET last_event_at = {NOW} WHERE id = ?1"),
            params![id],
        )?;
        Ok(())
    }

    /// The current rules version.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn rules_version(&self) -> Result<RulesVersion, StoreError> {
        Ok(self.conn.query_row(
            "SELECT rules_version, rules_hash FROM machine WHERE id = 1",
            [],
            |row| {
                Ok(RulesVersion {
                    version: row.get(0)?,
                    hash: row.get(1)?,
                })
            },
        )?)
    }

    /// Records the hash of the rules files; a hash that differs from the stored one bumps the version and is logged.
    /// Returns the version that holds afterwards.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn observe_rules(&mut self, hash: &str, actor: Actor) -> Result<i64, StoreError> {
        let tx = self.conn.transaction()?;
        let (version, stored): (i64, Option<String>) = tx.query_row(
            "SELECT rules_version, rules_hash FROM machine WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if stored.as_deref() == Some(hash) {
            return Ok(version);
        }
        let next = version + 1;
        tx.execute(
            &format!("UPDATE machine SET rules_version = ?1, rules_hash = ?2, updated_at = {NOW} WHERE id = 1"),
            params![next, hash],
        )?;
        let data = serde_json::json!({ "version": next, "hash": hash });
        insert_event(&tx, actor, None, None, "rules-changed", &data)?;
        tx.commit()?;
        Ok(next)
    }

    /// Records that a session received rules.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_rules_seen(
        &mut self,
        session: &str,
        task: Option<TaskId>,
        injection: &Injection<'_>,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE sessions SET rules_seen = ?1 WHERE id = ?2",
            params![injection.version, session],
        )?;
        let data = serde_json::json!({
            "version": injection.version,
            "chars": injection.strings.iter().sum::<usize>(),
            "how": injection.how,
            "strings": injection.strings,
            "start": injection.at_start,
        });
        insert_event(
            &tx,
            Actor::Hook,
            task,
            Some(session),
            EVENT_RULES_INJECTED,
            &data,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The sessions of the last `days` days that got a pointer to a rendered rules file at their start.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn rules_file_starts(&self, days: u32) -> Result<u32, StoreError> {
        let since = format!("-{days} days");
        Ok(self.conn.query_row(
            "SELECT COUNT(DISTINCT session_id) FROM events WHERE type = ?1 AND json_valid(data)
             AND json_extract(data, '$.how') = 'file' AND json_extract(data, '$.start') = 1
             AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?2)",
            params![EVENT_RULES_INJECTED, since],
            |row| row.get(0),
        )?)
    }

    /// Whether the session recorded a call of `tool` within the last `seconds`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn used_tool_within(
        &self,
        session: &str,
        tool: &str,
        seconds: u32,
    ) -> Result<bool, StoreError> {
        let since = format!("-{seconds} seconds");
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND type = ?2
                 AND json_extract(data, '$.tool') = ?3
                 AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?4))",
            params![session, EVENT_TOOL, tool, since],
            |row| row.get(0),
        )?)
    }

    /// Whether the session completed a call of `tool` since the prompt that started the current turn (a task
    /// notification starts none), no more than `seconds` ago, or only began one (its `PreToolUse` record) within
    /// `PRE_ONLY_GRACE_SECS` (5 s).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn used_tool_this_turn_within(
        &self,
        session: &str,
        tool: &str,
        seconds: u32,
    ) -> Result<bool, StoreError> {
        let since = format!("-{seconds} seconds");
        let grace = format!("-{PRE_ONLY_GRACE_SECS} seconds");
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1
                 AND ((type = ?2 AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?4))
                     OR (type = ?6 AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?7)))
                 AND json_extract(data, '$.tool') = ?3
                 AND id > COALESCE((SELECT MAX(id) FROM events WHERE session_id = ?1 AND type = ?5
                     AND NOT COALESCE(json_extract(data, '$.notification'), 0)), 0))",
            params![
                session,
                EVENT_TOOL,
                tool,
                since,
                EVENT_PROMPT,
                EVENT_TOOL_PRE,
                grace
            ],
            |row| row.get(0),
        )?)
    }

    /// Whether the session logged a deny or would-deny of `rule` for the same `input` within the last `seconds`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn denied_within(
        &self,
        session: &str,
        rule: &str,
        input: Option<&str>,
        seconds: u32,
    ) -> Result<bool, StoreError> {
        let since = format!("-{seconds} seconds");
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND type IN (?2, ?3)
                 AND json_extract(data, '$.rule') = ?4
                 AND json_extract(data, '$.input') IS ?5
                 AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?6))",
            params![session, EVENT_DENY, EVENT_WOULD_DENY, rule, input, since],
            |row| row.get(0),
        )?)
    }

    /// The UTC instant `when` names, as the store writes event times (`2026-11-19T10:00:00.000Z`); `None` when SQLite
    /// does not read it as a date or date and time, with or without an offset.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn instant_of(&self, when: &str) -> Result<Option<String>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', ?1)",
            params![when],
            |row| row.get(0),
        )?)
    }

    /// The UTC instant `seconds` before now, as the store writes event times.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn instant_ago(&self, seconds: u64) -> Result<String, StoreError> {
        Ok(self.conn.query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?1)",
            params![format!("-{seconds} seconds")],
            |row| row.get(0),
        )?)
    }

    /// Records that the user allowed a task to run a user-only command, answering an `Allow` ask. The event log is
    /// the record, so no schema change is needed.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn allow_user_only(
        &mut self,
        task: TaskId,
        session: &str,
        pattern: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            actor,
            Some(task),
            Some(session),
            EVENT_USER_ONLY_ALLOWED,
            &serde_json::json!({ "pattern": pattern }),
        )?;
        Ok(())
    }

    /// The user-only commands the user allowed for a task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn user_only_allowed(&self, task: TaskId) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT json_extract(data, '$.pattern') FROM events
                 WHERE task_id = ?1 AND type = ?2 AND json_extract(data, '$.pattern') IS NOT NULL ORDER BY 1",
        )?;
        let rows = stmt.query_map(params![task.0, EVENT_USER_ONLY_ALLOWED], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether the user allowed `task` a release it has not dispatched yet: an `Allow` answer naming
    /// [`headwork_core::release::COMMAND`] newer than the task's last [`EVENT_RELEASE_TRIGGERED`]. A release refused before
    /// its dispatch leaves the answer standing.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn release_allowed(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(CASE WHEN type = ?2 AND json_extract(data, '$.pattern') = ?3 THEN id END), 0)
                  > COALESCE(MAX(CASE WHEN type = ?4 THEN id END), 0)
                 FROM events WHERE task_id = ?1 AND type IN (?2, ?4)",
            params![
                task.0,
                EVENT_USER_ONLY_ALLOWED,
                headwork_core::release::COMMAND,
                EVENT_RELEASE_TRIGGERED
            ],
            |row| row.get(0),
        )?)
    }

    /// Whether the user typed a prompt into the session within the last `seconds`, strictly, so `0` never holds; a
    /// message from another session or a task notification does not count.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn user_prompted_within(&self, session: &str, seconds: u32) -> Result<bool, StoreError> {
        let since = format!("-{seconds} seconds");
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND type = ?2
                 AND NOT COALESCE(json_extract(data, '$.cross_session'), 0)
                 AND NOT COALESCE(json_extract(data, '$.notification'), 0)
                 AND at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?3))",
            params![session, EVENT_PROMPT, since],
            |row| row.get(0),
        )?)
    }

    /// Whether the session's newest `prompt` event is one the user typed: neither a message from another session nor a
    /// notification. A session with no prompt event has none.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn newest_prompt_typed(&self, session: &str) -> Result<bool, StoreError> {
        newest_prompt_typed(&self.conn, session)
    }

    /// Supersedes the session's own asks that are still open, as when the user typed past a dialog instead of
    /// answering it, or the session asks again. Asks the store raised itself (a topic, such as `trust`) stay. Returns
    /// how many were superseded.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn supersede_session_asks(
        &mut self,
        session: &str,
        actor: Actor,
        reason: SupersedeReason,
    ) -> Result<usize, StoreError> {
        Ok(self
            .supersede_session_asks_listed(session, actor, reason)?
            .len())
    }

    /// Like [`Store::supersede_session_asks`], returning what each superseded ask asked: its question and its options.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn supersede_session_asks_listed(
        &mut self,
        session: &str,
        actor: Actor,
        reason: SupersedeReason,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let tx = self.conn.transaction()?;
        let open: Vec<(i64, Option<i64>, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, task_id, question, options FROM asks
                 WHERE session_id = ?1 AND state = 'open' AND topic IS NULL ORDER BY id",
            )?;
            let rows = stmt.query_map(params![session], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.collect::<Result<_, _>>()?
        };
        for (id, task, _, _) in &open {
            tx.execute(
                "UPDATE asks SET state = 'superseded' WHERE id = ?1",
                params![id],
            )?;
            insert_event(
                &tx,
                actor,
                task.map(TaskId),
                Some(session),
                EVENT_ASK_SUPERSEDED,
                &serde_json::json!({ "ask": id, "reason": reason.as_str() }),
            )?;
        }
        tx.commit()?;
        Ok(open.into_iter().map(|(_, _, q, o)| (q, o)).collect())
    }

    /// Whether the session is inside a turn: it has had a prompt and its newest `Stop` that let the turn end is older.
    /// A session with no prompt yet, or whose newest prompt ended in a stop, is not.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn turn_open(&self, session: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(id) FILTER (WHERE type = ?2), 0) > COALESCE(MAX(id) FILTER (WHERE type = ?3), 0)
             FROM events WHERE session_id = ?1",
            params![session, EVENT_PROMPT, EVENT_STOP],
            |row| row.get(0),
        )?)
    }

    /// Whether a `Stop` ever let a turn of the session end.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn turn_finished(&self, session: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND type = ?2)",
            params![session, EVENT_STOP],
            |row| row.get(0),
        )?)
    }

    /// The question of the ask that waits for the session: its own newest pending or open one, else the one
    /// [`Store::open_ask_for_task`] finds for the task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn waiting_question(
        &self,
        session: &str,
        task: Option<TaskId>,
    ) -> Result<Option<String>, StoreError> {
        let own: Option<String> = self
            .conn
            .query_row(
                &format!(
                    "SELECT a.question FROM asks a WHERE a.session_id = ?1 AND a.state IN ('pending', 'open')
                         AND NOT {} ORDER BY a.id DESC LIMIT 1",
                    crate::tick::DEAD_SESSION_ASK
                ),
                params![session],
                |row| row.get(0),
            )
            .optional()?;
        if own.is_some() {
            return Ok(own);
        }
        let Some(task) = task else {
            return Ok(None);
        };
        let Some((ask, _)) = self.open_ask_for_task(task)? else {
            return Ok(None);
        };
        Ok(self
            .conn
            .query_row(
                "SELECT question FROM asks WHERE id = ?1",
                params![ask],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// What the session did since the user's last prompt (task notifications do not start a turn). Background work is
    /// [`Store::background_live`], which reads the whole session.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn turn_so_far(&self, session: &str) -> Result<TurnSoFar, StoreError> {
        let since: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM events WHERE session_id = ?1 AND type = ?2
                 AND NOT COALESCE(json_extract(data, '$.notification'), 0)",
            params![session, EVENT_PROMPT],
            |row| row.get(0),
        )?;
        let used = |tool: &str| -> Result<bool, StoreError> {
            Ok(self.conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND id > ?2 AND type = ?3
                     AND json_extract(data, '$.tool') = ?4)",
                params![session, since, EVENT_TOOL, tool],
                |row| row.get(0),
            )?)
        };
        let stops: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM events WHERE session_id = ?1 AND id > ?2 AND type IN (?3, ?4)
                 AND json_extract(data, '$.hook') = 'Stop'",
            params![session, since, EVENT_DENY, EVENT_WOULD_DENY],
            |row| row.get(0),
        )?;
        let reported: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND id > ?2 AND type = ?3
                 AND json_extract(data, '$.status') IN ('done', 'blocked'))
                OR EXISTS (SELECT 1 FROM events WHERE id > ?2 AND type = ?4
                 AND json_extract(data, '$.kind') = 'report'
                 AND json_extract(data, '$.task') = (SELECT task_id FROM sessions WHERE id = ?1))",
            params![
                session,
                since,
                crate::EVENT_REPORT,
                crate::EVENT_OUTPUT_ADDED
            ],
            |row| row.get(0),
        )?;
        let reported_done: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND id > ?2 AND type = ?3
                 AND json_extract(data, '$.status') = 'done')",
            params![session, since, crate::EVENT_REPORT],
            |row| row.get(0),
        )?;
        let background = self.background_live(session)?;
        Ok(TurnSoFar {
            background,
            reported,
            reported_done,
            asked: used("AskUserQuestion")?,
            stops_denied: u32::try_from(stops).map_err(|_| StoreError::OutOfRange(stops))?,
        })
    }

    /// Whether the session ever started background work under the id `key`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn started_background(&self, session: &str, key: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND type = ?2
                 AND json_extract(data, '$.background') = 1 AND json_extract(data, '$.key') = ?3)",
            params![session, EVENT_TOOL, key],
            |row| row.get(0),
        )?)
    }

    /// Whether background work the session started since it began still runs ([`Store::background_open`] with
    /// [`BACKGROUND_MAX_AGE`]).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn background_live(&self, session: &str) -> Result<bool, StoreError> {
        Ok(!self
            .background_open(session, BACKGROUND_MAX_AGE)?
            .is_empty())
    }

    /// The background work of the session that still runs and is younger than `max_age` seconds, oldest first, by the
    /// ids the events carry.
    ///
    /// A start (a `tool-used` event with `background` and a `key`: the `backgroundTaskId`, `taskId` or `agentId` Claude
    /// Code answered with) is open until a later notification prompt ends the same id (its `ended` list, or its `agent`
    /// when `final`: a `Monitor`'s event notifications end nothing), a `TaskStop` names it in `stopped`, the session
    /// logs a `session-end` (the `claude` that ran it is gone or switched conversations), or it is older than `max_age`.
    /// Starts with no key count within the turn: the newest ones are open, as many as more of them started than final
    /// notifications that end no keyed start arrived since the user's last prompt.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn background_open(
        &self,
        session: &str,
        max_age: u32,
    ) -> Result<Vec<BackgroundWork>, StoreError> {
        let age = format!("-{max_age} seconds");
        let mut keyed = self.conn.prepare(
            "SELECT s.id, json_extract(s.data, '$.key'), json_extract(s.data, '$.tool'),
                 json_extract(s.data, '$.label') FROM events s WHERE s.session_id = ?1 AND s.type = ?2
                 AND json_extract(s.data, '$.background') = 1 AND json_extract(s.data, '$.key') IS NOT NULL
                 AND s.at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?4)
                 AND NOT EXISTS (SELECT 1 FROM events e WHERE e.session_id = ?1 AND e.id > s.id AND (
                     (e.type = ?3 AND json_extract(e.data, '$.notification') = 1 AND (
                         EXISTS (SELECT 1 FROM json_each(e.data, '$.ended') WHERE value = json_extract(s.data, '$.key'))
                         OR (COALESCE(json_extract(e.data, '$.final'), 1)
                             AND json_extract(e.data, '$.agent') = json_extract(s.data, '$.key'))))
                     OR (e.type = ?2 AND json_extract(e.data, '$.stopped') = json_extract(s.data, '$.key'))
                     OR e.type = ?5))
             ORDER BY s.id",
        )?;
        let mut open: Vec<BackgroundWork> = keyed
            .query_map(
                params![session, EVENT_TOOL, EVENT_PROMPT, age, EVENT_SESSION_END],
                read_background,
            )?
            .collect::<Result<_, _>>()?;
        let since: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM events WHERE session_id = ?1 AND type = ?2
                 AND NOT COALESCE(json_extract(data, '$.notification'), 0)",
            params![session, EVENT_PROMPT],
            |row| row.get(0),
        )?;
        let mut unkeyed = self.conn.prepare(
            "SELECT id, NULL, json_extract(data, '$.tool'), json_extract(data, '$.label'),
                 at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?4) FROM events
                 WHERE session_id = ?1 AND id > ?2 AND type = ?3 AND json_extract(data, '$.background') = 1
                 AND json_extract(data, '$.key') IS NULL
             ORDER BY id",
        )?;
        let started: Vec<(BackgroundWork, bool)> = unkeyed
            .query_map(params![session, since, EVENT_TOOL, age], |row| {
                Ok((read_background(row)?, row.get(4)?))
            })?
            .collect::<Result<_, _>>()?;
        if !started.is_empty() {
            let finished: i64 = self.conn.query_row(
                "SELECT COUNT(DISTINCT COALESCE(json_extract(e.data, '$.agent'), e.id)) FROM events e
                     WHERE e.session_id = ?1 AND e.id > ?2 AND e.type = ?3
                     AND json_extract(e.data, '$.notification') = 1
                     AND COALESCE(json_extract(e.data, '$.final'), 1)
                     AND NOT COALESCE(json_extract(e.data, '$.neutral'), 0)
                     AND NOT EXISTS (SELECT 1 FROM events s WHERE s.session_id = ?1 AND s.type = ?4
                         AND json_extract(s.data, '$.key') = json_extract(e.data, '$.agent'))",
                params![session, since, EVENT_PROMPT, EVENT_TOOL],
                |row| row.get(0),
            )?;
            let ended = usize::try_from(finished).map_err(|_| StoreError::OutOfRange(finished))?;
            open.extend(
                started
                    .into_iter()
                    .skip(ended)
                    .filter_map(|(work, young)| young.then_some(work)),
            );
            open.sort_by_key(|work| work.event);
        }
        Ok(open)
    }

    /// Whether an ask waits on the user now for the session or its task: an open or pending ask of the session, or one
    /// [`Store::open_ask_for_task`] finds for the task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn ask_open(&self, session: &str, task: Option<TaskId>) -> Result<bool, StoreError> {
        let own: bool = self.conn.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM asks a WHERE a.session_id = ?1 AND a.state IN ('pending', 'open') AND NOT {})",
                crate::tick::DEAD_SESSION_ASK
            ),
            params![session],
            |row| row.get(0),
        )?;
        if own {
            return Ok(true);
        }
        match task {
            Some(task) => Ok(self.open_ask_for_task(task)?.is_some()),
            None => Ok(false),
        }
    }

    /// The newest open ask of a session.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn open_ask_of(&self, session: &str) -> Result<Option<AskId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM asks WHERE session_id = ?1 AND state = 'open' ORDER BY id DESC LIMIT 1",
                params![session],
                |row| row.get(0),
            )
            .optional()?
            .map(AskId))
    }

    /// Whether the user answered a `Merge` ask of `task` (an answer headwork itself wrote does not count).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn review_answered(&self, task: TaskId) -> Result<bool, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT count(*) FROM asks WHERE task_id = ?1 AND kind = 'review' AND answer IS NOT NULL AND answer NOT LIKE 'headwork:%'",
            params![task.0],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Records that the user allowed Fable for a task in an `Allow` ask, as event [`EVENT_FABLE_ALLOWED`].
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn allow_fable(
        &mut self,
        task: TaskId,
        session: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        insert_event(
            &self.conn,
            actor,
            Some(task),
            Some(session),
            EVENT_FABLE_ALLOWED,
            &serde_json::json!({}),
        )?;
        Ok(())
    }

    /// Whether the user allowed Fable for a task: its Fable ask was answered with the allow choice, or an `Allow` ask of
    /// its session recorded it ([`Store::allow_fable`]).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn fable_allowed(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM tasks t JOIN asks a ON a.id = t.fable_ask
                 WHERE t.id = ?1 AND a.state = 'answered' AND a.answer = ?2)
                 OR EXISTS (SELECT 1 FROM events WHERE task_id = ?1 AND type = ?3)",
            params![task.0, crate::FABLE_ALLOW, EVENT_FABLE_ALLOWED],
            |row| row.get(0),
        )?)
    }
}

fn read_background(row: &rusqlite::Row<'_>) -> rusqlite::Result<BackgroundWork> {
    Ok(BackgroundWork {
        event: row.get(0)?,
        key: row.get(1)?,
        tool: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        label: row.get(3)?,
    })
}

/// Whether the newest `prompt` event of `session` is one the user typed ([`Store::newest_prompt_typed`]).
pub(crate) fn newest_prompt_typed(
    conn: &rusqlite::Connection,
    session: &str,
) -> Result<bool, StoreError> {
    let typed: Option<bool> = conn
        .query_row(
            "SELECT NOT COALESCE(json_extract(data, '$.cross_session'), 0)
                AND NOT COALESCE(json_extract(data, '$.notification'), 0)
         FROM events WHERE session_id = ?1 AND type = ?2 ORDER BY id DESC LIMIT 1",
            rusqlite::params![session, EVENT_PROMPT],
            |row| row.get(0),
        )
        .optional()?;
    Ok(typed.unwrap_or(false))
}
