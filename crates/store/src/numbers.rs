//! The events `headwork numbers` counts (`docs/numbers.md`): merged code items with their touches and asks, lost
//! tasks, lost sessions and long waits. Weeks are ISO weeks in UTC, named by their Monday.

use rusqlite::params;

use crate::{Store, StoreError};

/// The SQL expression for the Monday of the ISO week a stored instant `column` falls in, as `YYYY-MM-DD`.
fn week_of(column: &str) -> String {
    format!("date(substr({column}, 1, 10), '-6 days', 'weekday 1')")
}

/// The tasks that work an item: its `worker` and `respawn` links.
const WORKING_LINKS: &str = "it.role IN ('worker', 'respawn')";

/// The transitions a user drives by hand: a forced close, a drop, a begun close, a resume or a launch retry.
const MANUAL_TRIGGERS: &str = "'force-close', 'drop', 'begin-closing', 'resume', 'retry-launch'";

/// The actors that are the user: the CLI and the two surfaces.
const USER_ACTORS: &str = "'user', 'desk', 'console'";

/// The states a task is not expected to stay in: a wait in one of them needs somebody to notice.
const WAITING_STATES: &str = "'interrupted', 'failed', 'closing', 'spawning'";

/// A wait in one of those states counts when it lasts more than this many milliseconds.
const LONG_WAIT_MS: i64 = 30 * 60 * 1000;

/// One merged code item with what the user did on it before it merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedItem {
    /// The backlog item.
    pub item: i64,
    /// Its project.
    pub project: String,
    /// When its last pull request merged.
    pub merged_at: String,
    /// The Monday of that ISO week.
    pub week: String,
    /// Prompts the user typed into its worker panes, the launch prompt of each session left out.
    pub typed_prompts: u64,
    /// Manual retries, restarts, drops and closes.
    pub manual: u64,
    /// Asks its workers opened.
    pub asks: u64,
}

impl MergedItem {
    /// Everything the user did by hand on the item.
    #[must_use]
    pub const fn touches(&self) -> u64 {
        self.typed_prompts.saturating_add(self.manual)
    }
}

/// An ended cycle of an improvement loop, with the project of its item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedCycle {
    /// The item's project.
    pub project: String,
    /// The item of the loop.
    pub item: i64,
    /// The Monday of the ISO week it ended in.
    pub week: String,
    /// When it ended, seconds since the Unix epoch.
    pub ended: i64,
    /// The outcome's word.
    pub outcome: String,
    /// Its pull request.
    pub pr_url: Option<String>,
    /// Whether the user typed to its session or moved its task by hand while it ran.
    pub touched: bool,
}

/// A lost task or a lost session: when, where, and which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loss {
    /// The task's project.
    pub project: String,
    /// The Monday of the ISO week it was lost in.
    pub week: String,
    /// The task, or the session id.
    pub subject: String,
}

/// One wait of a task that lasted over 30 minutes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LongWait {
    /// The task's project.
    pub project: String,
    /// The Monday of the ISO week the wait began in.
    pub week: String,
    /// The task.
    pub subject: String,
    /// The state it waited in.
    pub state: String,
    /// An ask of the task was raised while the wait lasted.
    pub asked: bool,
}

/// One full pass of the tick as it was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickPass {
    /// When it finished, as a stored instant.
    pub at: String,
    /// The Monday of the ISO week it finished in.
    pub week: String,
    /// Hours since the Unix epoch at which it finished.
    pub hour: i64,
    /// Child processes it started.
    pub spawns: u64,
    /// Milliseconds it ran.
    pub ms: u64,
}

/// Days a recorded pass is kept.
const TICK_PASS_KEEP_DAYS: u32 = 120;

/// The event of one MCP call of an item or board tool (`tool`, `ok`, `chars`: the size of the answer).
pub const EVENT_ITEM_TOOL_CALL: &str = "item-tool-call";

/// The event of a shell command of a managed session that reads ticket tables straight from the database.
pub const EVENT_TICKET_DB_READ: &str = "ticket-db-read";

/// What agents did with the item and board tools in one window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolCounts {
    /// Item and board tool calls.
    pub calls: u64,
    /// Those that failed or were refused.
    pub failed: u64,
    /// `item_output_add` calls.
    pub output_adds: u64,
    /// Those refused.
    pub outputs_refused: u64,
    /// `item_show` calls that answered.
    pub shows: u64,
    /// Those whose answer was large.
    pub large_shows: u64,
    /// Commands that read ticket tables from the database.
    pub db_reads: u64,
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

impl Store {
    /// The code items whose last pull request merged at or after `since`, oldest first.
    ///
    /// An item counts once, in the week of its last `merged` transition on a code task linked to it as worker or
    /// respawn. Its touches and asks are those on those tasks up to that moment.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn merged_items(&self, since: &str) -> Result<Vec<MergedItem>, StoreError> {
        let week = week_of("m.merged_at");
        let sql = format!(
            "WITH links AS (
                 SELECT DISTINCT it.item_id, it.task_id
                 FROM item_tasks it JOIN tasks t ON t.id = it.task_id
                 WHERE {WORKING_LINKS} AND t.kind = 'code'
             ),
             m AS (
                 SELECT l.item_id, MAX(e.at) AS merged_at
                 FROM links l JOIN events e ON e.task_id = l.task_id AND e.type = 'transition'
                 WHERE json_extract(e.data, '$.trigger') = 'merged' AND json_extract(e.data, '$.to') = 'merged'
                 GROUP BY l.item_id
             )
             SELECT i.id, i.project, m.merged_at, {week},
                 (SELECT COUNT(*) FROM events e JOIN links l ON l.task_id = e.task_id
                  WHERE l.item_id = i.id AND e.type = 'prompt' AND e.at <= m.merged_at
                    AND COALESCE(json_extract(e.data, '$.cross_session'), 0) = 0
                    AND COALESCE(json_extract(e.data, '$.notification'), 0) = 0
                    AND COALESCE(json_extract(e.data, '$.neutral'), 0) = 0
                    AND COALESCE(json_extract(e.data, '$.pr_comment'), 0) = 0
                    AND e.id > (SELECT MIN(f.id) FROM events f WHERE f.type = 'prompt' AND f.session_id = e.session_id)),
                 (SELECT COUNT(*) FROM events e JOIN links l ON l.task_id = e.task_id
                  WHERE l.item_id = i.id AND e.type = 'transition' AND e.at <= m.merged_at
                    AND e.actor IN ({USER_ACTORS})
                    AND json_extract(e.data, '$.trigger') IN ({MANUAL_TRIGGERS})),
                 (SELECT COUNT(*) FROM events e JOIN links l ON l.task_id = e.task_id
                  WHERE l.item_id = i.id AND e.type = 'ask-opened' AND e.at <= m.merged_at)
             FROM m JOIN backlog_items i ON i.id = m.item_id
             WHERE m.merged_at >= ?1
             ORDER BY m.merged_at, i.id"
        );
        Ok(self
            .conn
            .prepare(&sql)?
            .query_map(params![since], |row| {
                Ok(MergedItem {
                    item: row.get(0)?,
                    project: row.get(1)?,
                    merged_at: row.get(2)?,
                    week: row.get(3)?,
                    typed_prompts: count(row.get(4)?),
                    manual: count(row.get(5)?),
                    asks: count(row.get(6)?),
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// Every ended cycle of every improvement loop, oldest first. A touch is a typed prompt or a manual move, as in
    /// [`Store::merged_items`], of the cycle's task between its start and its end.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn ended_loop_cycles(&self) -> Result<Vec<EndedCycle>, StoreError> {
        let week = week_of("c.ended_at");
        let sql = format!(
            "SELECT i.project, c.item_id, {week}, CAST(strftime('%s', c.ended_at) AS INTEGER), c.outcome, c.pr_url,
                 EXISTS (SELECT 1 FROM events e
                         WHERE e.task_id = c.task_id AND e.at >= c.started_at AND e.at <= c.ended_at
                           AND ((e.type = 'prompt'
                                 AND COALESCE(json_extract(e.data, '$.cross_session'), 0) = 0
                                 AND COALESCE(json_extract(e.data, '$.notification'), 0) = 0
                                 AND COALESCE(json_extract(e.data, '$.neutral'), 0) = 0
                                 AND COALESCE(json_extract(e.data, '$.pr_comment'), 0) = 0
                                 AND e.id > (SELECT MIN(f.id) FROM events f
                                             WHERE f.type = 'prompt' AND f.session_id = e.session_id))
                                OR (e.type = 'transition' AND e.actor IN ({USER_ACTORS})
                                    AND json_extract(e.data, '$.trigger') IN ({MANUAL_TRIGGERS}))))
             FROM loop_cycles c JOIN backlog_items i ON i.id = c.item_id
             WHERE c.ended_at IS NOT NULL ORDER BY c.ended_at, c.id"
        );
        Ok(self
            .conn
            .prepare(&sql)?
            .query_map([], |row| {
                Ok(EndedCycle {
                    project: row.get(0)?,
                    item: row.get(1)?,
                    week: row.get(2)?,
                    ended: row.get(3)?,
                    outcome: row.get(4)?,
                    pr_url: row.get(5)?,
                    touched: row.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// The tool use at or after `since` and before `until` (no end when `None`); an `item_show` answer over
    /// `large` characters counts as large.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn tool_counts(
        &self,
        since: &str,
        until: Option<&str>,
        large: u64,
    ) -> Result<ToolCounts, StoreError> {
        let large = i64::try_from(large).unwrap_or(i64::MAX);
        let sql = format!(
            "WITH c AS (
                 SELECT type, json_extract(data, '$.tool') AS tool, json_extract(data, '$.ok') AS ok,
                        json_extract(data, '$.chars') AS chars
                 FROM events
                 WHERE type IN ('{EVENT_ITEM_TOOL_CALL}', '{EVENT_TICKET_DB_READ}') AND at >= ?1
                   AND (?2 IS NULL OR at < ?2)
             )
             SELECT COUNT(*) FILTER (WHERE type = '{EVENT_ITEM_TOOL_CALL}'),
                    COUNT(*) FILTER (WHERE type = '{EVENT_ITEM_TOOL_CALL}' AND NOT ok),
                    COUNT(*) FILTER (WHERE tool = 'item_output_add'),
                    COUNT(*) FILTER (WHERE tool = 'item_output_add' AND NOT ok),
                    COUNT(*) FILTER (WHERE tool = 'item_show' AND ok),
                    COUNT(*) FILTER (WHERE tool = 'item_show' AND ok AND chars > ?3),
                    COUNT(*) FILTER (WHERE type = '{EVENT_TICKET_DB_READ}')
             FROM c"
        );
        Ok(self
            .conn
            .query_row(&sql, params![since, until, large], |row| {
                Ok(ToolCounts {
                    calls: count(row.get(0)?),
                    failed: count(row.get(1)?),
                    output_adds: count(row.get(2)?),
                    outputs_refused: count(row.get(3)?),
                    shows: count(row.get(4)?),
                    large_shows: count(row.get(5)?),
                    db_reads: count(row.get(6)?),
                })
            })?)
    }

    /// The tasks that lost their process at or after `since`, once per task and week: a `process-lost` transition.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn lost_tasks(&self, since: &str) -> Result<Vec<Loss>, StoreError> {
        let week = week_of("e.at");
        self.losses(
            &format!(
                "SELECT DISTINCT t.project, {week}, t.project || '-' || t.slug
                 FROM events e JOIN tasks t ON t.id = e.task_id
                 WHERE e.type = 'transition' AND json_extract(e.data, '$.trigger') = 'process-lost' AND e.at >= ?1
                 ORDER BY 2, 3"
            ),
            since,
        )
    }

    /// The sessions that were lost at or after `since`: a `session-state` event that says `gone`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn lost_sessions(&self, since: &str) -> Result<Vec<Loss>, StoreError> {
        let week = week_of("e.at");
        self.losses(
            &format!(
                "SELECT DISTINCT t.project, {week}, e.session_id
                 FROM events e JOIN tasks t ON t.id = e.task_id
                 WHERE e.type = 'session-state' AND json_extract(e.data, '$.state') = 'gone' AND e.at >= ?1
                   AND e.session_id IS NOT NULL
                 ORDER BY 2, 3"
            ),
            since,
        )
    }

    /// The waits over 30 minutes that began at or after `since`, oldest first: from a `transition` to `interrupted`,
    /// `failed`, `closing` or `spawning` to the task's next `transition`, or to the stored instant `now` without one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn long_waits(&self, since: &str, now: &str) -> Result<Vec<LongWait>, StoreError> {
        let week = week_of("w.began");
        let sql = format!(
            "WITH moves AS (
                 SELECT id, task_id, at AS began, json_extract(data, '$.to') AS state,
                        LEAD(at) OVER (PARTITION BY task_id ORDER BY id) AS ended
                 FROM events
                 WHERE type = 'transition' AND task_id IS NOT NULL
             )
             SELECT t.project, {week}, t.project || '-' || t.slug, w.state,
                 EXISTS (SELECT 1 FROM asks a
                         WHERE a.task_id = w.task_id AND a.created_at >= w.began AND a.created_at <= COALESCE(w.ended, ?2))
             FROM moves w JOIN tasks t ON t.id = w.task_id
             WHERE w.state IN ({WAITING_STATES}) AND w.began >= ?1
               AND CAST(ROUND(julianday(COALESCE(w.ended, ?2)) * 86400000) AS INTEGER)
                   - CAST(ROUND(julianday(w.began) * 86400000) AS INTEGER) > {LONG_WAIT_MS}
             ORDER BY w.began, w.id"
        );
        Ok(self
            .conn
            .prepare(&sql)?
            .query_map(params![since, now], |row| {
                Ok(LongWait {
                    project: row.get(0)?,
                    week: row.get(1)?,
                    subject: row.get(2)?,
                    state: row.get(3)?,
                    asked: row.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    /// Records one full pass of the tick that finished now, and drops the passes older than 120 days.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_tick_pass(&self, spawns: u64, ms: u64) -> Result<(), StoreError> {
        self.insert_tick_pass(crate::NOW, spawns, ms)?;
        self.conn.execute(
            &format!(
                "DELETE FROM tick_passes WHERE at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{TICK_PASS_KEEP_DAYS} days')"
            ),
            [],
        )?;
        Ok(())
    }

    /// Records one full pass that finished at the stored instant `at`, without pruning.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_tick_pass_at(&self, at: &str, spawns: u64, ms: u64) -> Result<(), StoreError> {
        self.insert_tick_pass(&format!("'{}'", at.replace('\'', "")), spawns, ms)
    }

    fn insert_tick_pass(&self, at: &str, spawns: u64, ms: u64) -> Result<(), StoreError> {
        self.conn.execute(
            &format!("INSERT INTO tick_passes (at, spawns, ms) VALUES ({at}, ?1, ?2)"),
            params![
                i64::try_from(spawns).unwrap_or(i64::MAX),
                i64::try_from(ms).unwrap_or(i64::MAX)
            ],
        )?;
        Ok(())
    }

    /// The full passes recorded at or after `since`, oldest first, each with its week and hour.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn tick_passes(&self, since: &str) -> Result<Vec<TickPass>, StoreError> {
        let week = week_of("at");
        Ok(self
            .conn
            .prepare(&format!(
                "SELECT at, {week}, CAST(strftime('%s', at) AS INTEGER) / 3600, spawns, ms
                 FROM tick_passes WHERE at >= ?1 ORDER BY at, id"
            ))?
            .query_map(params![since], |row| {
                Ok(TickPass {
                    at: row.get(0)?,
                    week: row.get(1)?,
                    hour: row.get(2)?,
                    spawns: count(row.get(3)?),
                    ms: count(row.get(4)?),
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    fn losses(&self, sql: &str, since: &str) -> Result<Vec<Loss>, StoreError> {
        Ok(self
            .conn
            .prepare(sql)?
            .query_map(params![since], |row| {
                Ok(Loss {
                    project: row.get(0)?,
                    week: row.get(1)?,
                    subject: row.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;

    fn store() -> Store {
        let store = Store::open_in_memory().expect("an in-memory store");
        store
            .conn
            .execute_batch(
                "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');
                 INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                     VALUES (1, 'demo', 'a', 'code', 'merged', 'sonnet', 'b.md', 'now', 'now'),
                            (2, 'demo', 'b', 'code', 'merged', 'sonnet', 'b.md', 'now', 'now');
                 INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at, task_id)
                     VALUES (1, 'demo', 'touched', 'done', 'agent', 1, 'now', 'now', 1),
                            (2, 'demo', 'clean', 'done', 'agent', 2, 'now', 'now', 2);
                 INSERT INTO item_tasks (item_id, task_id, role, linked_at)
                     VALUES (1, 1, 'worker', 'now'), (2, 2, 'worker', 'now');",
            )
            .expect("the rows");
        store
    }

    fn event(
        store: &Store,
        at: &str,
        actor: &str,
        task: i64,
        session: &str,
        kind: &str,
        data: &str,
    ) {
        store
            .conn
            .execute(
                "INSERT INTO events (at, actor, task_id, session_id, type, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![at, actor, task, session, kind, data],
            )
            .expect("an event");
    }

    #[test]
    fn merged_items_count_typed_prompts_manual_moves_and_asks() {
        let store = store();
        let typed =
            r#"{"cross_session":false,"notification":false,"neutral":false,"pr_comment":false}"#;
        let note =
            r#"{"cross_session":false,"notification":true,"neutral":false,"pr_comment":false}"#;
        for (at, data) in [
            ("2026-12-07T10:00:00.000Z", typed),
            ("2026-12-07T10:05:00.000Z", note),
            ("2026-12-07T10:10:00.000Z", typed),
        ] {
            event(&store, at, "hook", 1, "s1", "prompt", data);
        }
        event(
            &store,
            "2026-12-07T11:00:00.000Z",
            "user",
            1,
            "",
            "transition",
            r#"{"trigger":"resume","to":"spawning"}"#,
        );
        event(
            &store,
            "2026-12-07T11:01:00.000Z",
            "hook",
            1,
            "s1",
            "ask-opened",
            r#"{"ask":1}"#,
        );
        event(
            &store,
            "2026-12-07T12:00:00.000Z",
            "tick",
            1,
            "",
            "transition",
            r#"{"trigger":"merged","to":"merged"}"#,
        );
        event(
            &store,
            "2026-12-08T09:00:00.000Z",
            "user",
            1,
            "",
            "transition",
            r#"{"trigger":"force-close","to":"closing"}"#,
        );
        event(
            &store,
            "2026-12-14T09:00:00.000Z",
            "hook",
            2,
            "s2",
            "prompt",
            typed,
        );
        event(
            &store,
            "2026-12-14T10:00:00.000Z",
            "worker",
            2,
            "",
            "transition",
            r#"{"trigger":"merged","to":"merged"}"#,
        );

        let merged = store
            .merged_items("2026-12-07T00:00:00.000Z")
            .expect("the items");
        let figures: Vec<_> = merged
            .iter()
            .map(|item| {
                (
                    item.item,
                    item.week.as_str(),
                    item.typed_prompts,
                    item.manual,
                    item.asks,
                )
            })
            .collect();
        assert_eq!(
            figures,
            [(1, "2026-12-07", 1, 1, 1), (2, "2026-12-14", 0, 0, 0)],
            "the first prompt of a session, notices and moves after the merge are left out"
        );
        assert!(
            store
                .merged_items("2026-12-08T00:00:00.000Z")
                .expect("the items")
                .iter()
                .all(|item| item.item == 2),
            "an item merged before the window is left out"
        );
    }

    #[test]
    fn losses_count_each_task_and_session_once_in_its_week() {
        let store = store();
        let lost = r#"{"trigger":"process-lost","to":"interrupted"}"#;
        event(
            &store,
            "2026-12-09T10:00:00.000Z",
            "tick",
            1,
            "",
            "transition",
            lost,
        );
        event(
            &store,
            "2026-12-09T11:00:00.000Z",
            "tick",
            1,
            "",
            "transition",
            lost,
        );
        event(
            &store,
            "2026-12-16T11:00:00.000Z",
            "tick",
            1,
            "",
            "transition",
            lost,
        );
        event(
            &store,
            "2026-12-09T10:00:00.000Z",
            "hook",
            2,
            "s9",
            "session-state",
            r#"{"state":"gone"}"#,
        );
        event(
            &store,
            "2026-12-09T10:00:00.000Z",
            "hook",
            2,
            "s8",
            "session-state",
            r#"{"state":"ended"}"#,
        );
        let tasks = store.lost_tasks("2026-12-07T00:00:00.000Z").expect("tasks");
        let tasks: Vec<_> = tasks
            .iter()
            .map(|loss| (loss.week.as_str(), loss.subject.as_str()))
            .collect();
        assert_eq!(
            tasks,
            [("2026-12-07", "demo-a"), ("2026-12-14", "demo-a")],
            "once per task and week"
        );
        let sessions = store
            .lost_sessions("2026-12-07T00:00:00.000Z")
            .expect("sessions");
        assert_eq!(sessions.len(), 1, "only the gone session");
        assert_eq!(sessions[0].subject, "s9", "which one");
    }

    fn moved(store: &Store, at: &str, task: i64, to: &str) {
        let data = format!(r#"{{"to":"{to}"}}"#);
        event(store, at, "tick", task, "", "transition", &data);
    }

    fn asked_at(store: &Store, task: i64, at: &str) {
        store
            .conn
            .execute(
                "INSERT INTO asks (task_id, kind, question, options, state, created_at)
                     VALUES (?1, 'question', 'q', '[]', 'open', ?2)",
                params![task, at],
            )
            .expect("an ask");
    }

    fn waits(store: &Store, now: &str) -> Vec<(String, String, String, bool)> {
        store
            .long_waits("2026-12-07T00:00:00.000Z", now)
            .expect("the waits")
            .into_iter()
            .map(|wait| (wait.week, wait.subject, wait.state, wait.asked))
            .collect()
    }

    fn wait(week: &str, subject: &str, state: &str, asked: bool) -> (String, String, String, bool) {
        (week.to_owned(), subject.to_owned(), state.to_owned(), asked)
    }

    #[test]
    fn a_wait_that_ended_counts_only_over_30_minutes_in_the_four_states() {
        let store = store();
        for (at, to) in [
            ("2026-12-09T10:00:00.000Z", "interrupted"),
            ("2026-12-09T10:31:00.000Z", "spawning"),
            ("2026-12-09T11:01:00.000Z", "failed"),
            ("2026-12-09T11:31:00.001Z", "working"),
            ("2026-12-09T13:00:00.000Z", "closing"),
            ("2026-12-09T13:10:00.000Z", "closed"),
        ] {
            moved(&store, at, 1, to);
        }
        event(
            &store,
            "2026-12-09T10:05:00.000Z",
            "tick",
            1,
            "",
            "prompt",
            "{}",
        );
        assert_eq!(
            waits(&store, "2026-12-20T00:00:00.000Z"),
            [
                wait("2026-12-07", "demo-a", "interrupted", false),
                wait("2026-12-07", "demo-a", "failed", false),
            ],
            "31 minutes and a millisecond over 30 count, exactly 30 and 10 do not, other events end nothing"
        );
    }

    #[test]
    fn an_open_wait_counts_up_to_now() {
        let store = store();
        moved(&store, "2026-12-09T10:00:00.000Z", 2, "closing");
        assert!(
            waits(&store, "2026-12-09T10:30:00.000Z").is_empty(),
            "exactly 30 minutes so far"
        );
        assert_eq!(
            waits(&store, "2026-12-09T10:30:00.001Z"),
            [wait("2026-12-07", "demo-b", "closing", false)]
        );
    }

    #[test]
    fn a_wait_ends_at_the_next_move_of_its_own_task() {
        let store = store();
        moved(&store, "2026-12-09T10:00:00.000Z", 1, "interrupted");
        moved(&store, "2026-12-09T10:05:00.000Z", 2, "spawning");
        moved(&store, "2026-12-09T12:00:00.000Z", 1, "working");
        moved(&store, "2026-12-09T12:05:00.000Z", 2, "working");
        assert_eq!(
            waits(&store, "2026-12-20T00:00:00.000Z"),
            [
                wait("2026-12-07", "demo-a", "interrupted", false),
                wait("2026-12-07", "demo-b", "spawning", false),
            ]
        );
    }

    #[test]
    fn a_wait_across_a_weeks_end_counts_in_the_week_it_began() {
        let store = store();
        moved(&store, "2026-12-13T23:50:00.000Z", 1, "interrupted");
        moved(&store, "2026-12-14T00:40:00.000Z", 1, "working");
        assert_eq!(
            waits(&store, "2026-12-20T00:00:00.000Z"),
            [wait("2026-12-07", "demo-a", "interrupted", false)]
        );
        assert!(
            store
                .long_waits("2026-12-14T00:00:00.000Z", "2026-12-20T00:00:00.000Z")
                .expect("the waits")
                .is_empty(),
            "it began before the window"
        );
    }

    #[test]
    fn a_wait_is_asked_when_an_ask_of_its_task_was_raised_while_it_lasted() {
        let store = store();
        for task in [1, 2] {
            moved(&store, "2026-12-09T10:00:00.000Z", task, "failed");
            moved(&store, "2026-12-09T11:00:00.000Z", task, "working");
        }
        asked_at(&store, 1, "2026-12-09T10:20:00.000Z");
        asked_at(&store, 2, "2026-12-09T09:59:00.000Z");
        asked_at(&store, 2, "2026-12-09T11:01:00.000Z");
        assert_eq!(
            waits(&store, "2026-12-20T00:00:00.000Z"),
            [
                wait("2026-12-07", "demo-a", "failed", true),
                wait("2026-12-07", "demo-b", "failed", false),
            ]
        );
    }

    fn seed_other_tasks(store: &Store) {
        store
            .conn
            .execute_batch(
                "INSERT INTO tasks (id, project, slug, kind, state, model, brief_path, queued_at, updated_at)
                     VALUES (3, 'demo', 'c', 'code', 'merged', 'sonnet', 'b.md', 'now', 'now'),
                            (4, 'demo', 'd', 'explore', 'working', 'sonnet', 'b.md', 'now', 'now'),
                            (5, 'demo', 'e', 'code', 'merged', 'sonnet', 'b.md', 'now', 'now');
                 INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at, task_id)
                     VALUES (3, 'demo', 'respawned', 'done', 'agent', 3, 'now', 'now', 3),
                            (4, 'demo', 'explored', 'done', 'agent', 4, 'now', 'now', 4),
                            (5, 'demo', 'analyzed', 'done', 'agent', 5, 'now', 'now', 5);
                 INSERT INTO item_tasks (item_id, task_id, role, linked_at)
                     VALUES (3, 3, 'respawn', 'now'), (4, 4, 'worker', 'now'), (5, 5, 'analyzer', 'now');",
            )
            .expect("the rows");
    }

    fn manual_moves() -> Vec<(
        &'static str,
        &'static str,
        i64,
        &'static str,
        &'static str,
        String,
    )> {
        [
            ("user", "drop"),
            ("desk", "begin-closing"),
            ("console", "retry-launch"),
            ("user", "start"),
            ("tick", "resume"),
            ("hook", "force-close"),
        ]
        .into_iter()
        .map(|(actor, trigger)| {
            let data = format!(r#"{{"trigger":"{trigger}","to":"x"}}"#);
            ("2026-12-07T10:00:00.000Z", actor, 3, "", "transition", data)
        })
        .collect()
    }

    fn seed_events(store: &Store) {
        let merged = r#"{"trigger":"merged","to":"merged"}"#;
        let plain =
            r#"{"cross_session":false,"notification":false,"neutral":false,"pr_comment":false}"#;
        let flagged = [
            r#"{"cross_session":true,"notification":false,"neutral":false,"pr_comment":false}"#,
            r#"{"cross_session":false,"notification":true,"neutral":false,"pr_comment":false}"#,
            r#"{"cross_session":false,"notification":false,"neutral":true,"pr_comment":false}"#,
            r#"{"cross_session":false,"notification":false,"neutral":false,"pr_comment":true}"#,
        ];
        let mut rows: Vec<(&str, &str, i64, &str, &str, String)> = vec![
            (
                "2026-12-07T09:00:00.000Z",
                "hook",
                3,
                "a",
                "prompt",
                plain.to_owned(),
            ),
            (
                "2026-12-07T09:01:00.000Z",
                "hook",
                3,
                "a",
                "prompt",
                plain.to_owned(),
            ),
            (
                "2026-12-07T09:03:00.000Z",
                "hook",
                3,
                "b",
                "prompt",
                plain.to_owned(),
            ),
            (
                "2026-12-07T09:04:00.000Z",
                "hook",
                3,
                "b",
                "prompt",
                plain.to_owned(),
            ),
            (
                "2026-12-07T11:00:00.000Z",
                "tick",
                3,
                "",
                "transition",
                merged.to_owned(),
            ),
            (
                "2026-12-09T11:00:00.000Z",
                "tick",
                3,
                "",
                "transition",
                merged.to_owned(),
            ),
            (
                "2026-12-09T12:00:00.000Z",
                "hook",
                3,
                "b",
                "prompt",
                plain.to_owned(),
            ),
            (
                "2026-12-07T11:00:00.000Z",
                "tick",
                4,
                "",
                "transition",
                merged.to_owned(),
            ),
            (
                "2026-12-07T11:00:00.000Z",
                "tick",
                5,
                "",
                "transition",
                merged.to_owned(),
            ),
        ];
        for data in flagged {
            rows.push((
                "2026-12-07T09:02:00.000Z",
                "hook",
                3,
                "a",
                "prompt",
                data.to_owned(),
            ));
        }
        rows.extend(manual_moves());
        for (at, actor, task, session, kind, data) in rows {
            event(store, at, actor, task, session, kind, &data);
        }
    }

    #[test]
    fn merged_items_count_only_what_the_user_did_on_code_tasks_of_the_item() {
        let store = store();
        seed_other_tasks(&store);
        seed_events(&store);
        let found = store
            .merged_items("2026-12-07T00:00:00.000Z")
            .expect("the items");
        let found: Vec<_> = found
            .iter()
            .filter(|item| item.item >= 3)
            .map(|item| {
                (
                    item.item,
                    item.merged_at.as_str(),
                    item.typed_prompts,
                    item.manual,
                )
            })
            .collect();
        assert_eq!(
            found,
            [(3, "2026-12-09T11:00:00.000Z", 2, 3)],
            "a respawned item counts once, at its last merge; flagged, first and later prompts, other actors and \
             triggers, explore tasks and analyzer links are left out"
        );
    }

    #[test]
    fn the_week_of_an_item_follows_the_monday_the_core_names() {
        let store = store();
        let merged = r#"{"trigger":"merged","to":"merged"}"#;
        event(
            &store,
            "2026-12-13T23:59:59.000Z",
            "tick",
            1,
            "",
            "transition",
            merged,
        );
        event(
            &store,
            "2026-12-14T00:00:00.000Z",
            "tick",
            2,
            "",
            "transition",
            merged,
        );
        let found = store
            .merged_items("2026-12-01T00:00:00.000Z")
            .expect("the items");
        for item in &found {
            let monday = headwork_core::numbers::Day::parse(&item.merged_at)
                .expect("a date")
                .monday()
                .text();
            assert_eq!(item.week, monday, "item {}", item.item);
        }
        assert_eq!(
            found
                .iter()
                .map(|item| item.week.as_str())
                .collect::<Vec<_>>(),
            ["2026-12-07", "2026-12-14"],
            "Sunday night and Monday midnight fall in different weeks"
        );
    }

    #[test]
    fn a_recorded_pass_reads_back_and_old_ones_are_pruned() {
        let store = store();
        store
            .conn
            .execute(
                "INSERT INTO tick_passes (at, spawns, ms) VALUES ('2020-01-01T00:00:00.000Z', 1, 2)",
                [],
            )
            .expect("an old pass");
        store.record_tick_pass(76, 67_737).expect("recorded");
        let found = store.tick_passes("2000-01-01T00:00:00.000Z").expect("read");
        assert_eq!(found.len(), 1, "the old pass is gone");
        assert_eq!((found[0].spawns, found[0].ms), (76, 67_737), "round trip");
        assert!(
            store
                .tick_passes("2999-01-01T00:00:00.000Z")
                .expect("read")
                .is_empty(),
            "nothing after the cut"
        );
    }

    #[test]
    fn passes_carry_their_week_and_hour_and_the_prune_keeps_the_last_120_days() {
        let store = store();
        store
            .record_tick_pass_at("2026-12-13T23:59:59.000Z", 1, 10)
            .expect("sunday night");
        store
            .record_tick_pass_at("2026-12-14T00:00:00.000Z", 2, 20)
            .expect("monday midnight");
        let found = store.tick_passes("2026-12-14T00:00:00.000Z").expect("read");
        assert_eq!(found.len(), 1, "the since bound is inclusive");
        assert_eq!(found[0].week, "2026-12-14", "Monday starts the week");
        assert_eq!(found[0].hour, 1_797_206_400 / 3600, "hours since the epoch");
        let all = store.tick_passes("2000-01-01T00:00:00.000Z").expect("read");
        assert_eq!(all[0].week, "2026-12-07", "Sunday night is the week before");
        store
            .conn
            .execute_batch(
                "INSERT INTO tick_passes (at, spawns, ms)
                 VALUES (strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-119 days'), 3, 30),
                        (strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-121 days'), 4, 40);",
            )
            .expect("rows");
        store.record_tick_pass(5, 50).expect("recorded");
        let kept: Vec<u64> = store
            .tick_passes("2000-01-01T00:00:00.000Z")
            .expect("read")
            .iter()
            .map(|pass| pass.spawns)
            .collect();
        assert!(kept.contains(&3), "119 days old stays");
        assert!(!kept.contains(&4), "121 days old goes");
    }

    #[test]
    fn tool_calls_are_counted_in_their_window_by_kind() {
        let store = store();
        for (at, kind, data) in [
            (
                "2026-12-01T00:00:00Z",
                EVENT_ITEM_TOOL_CALL,
                r#"{"tool":"item_show","ok":true,"chars":30000}"#,
            ),
            (
                "2026-12-02T00:00:00Z",
                EVENT_ITEM_TOOL_CALL,
                r#"{"tool":"item_show","ok":true,"chars":10}"#,
            ),
            (
                "2026-12-02T00:00:00Z",
                EVENT_ITEM_TOOL_CALL,
                r#"{"tool":"item_output_add","ok":false,"chars":10}"#,
            ),
            ("2026-12-02T00:00:00Z", EVENT_TICKET_DB_READ, "{}"),
            (
                "2026-12-09T00:00:00Z",
                EVENT_ITEM_TOOL_CALL,
                r#"{"tool":"board","ok":true,"chars":10}"#,
            ),
        ] {
            store
                .conn
                .execute(
                    "INSERT INTO events (at, actor, type, data) VALUES (?1, 'worker', ?2, ?3)",
                    params![at, kind, data],
                )
                .expect("an event");
        }
        let counts = store
            .tool_counts("2026-12-01T00:00:00Z", Some("2026-12-08T00:00:00Z"), 20_000)
            .expect("the counts");
        assert_eq!(
            counts,
            ToolCounts {
                calls: 3,
                failed: 1,
                output_adds: 1,
                outputs_refused: 1,
                shows: 2,
                large_shows: 1,
                db_reads: 1,
            }
        );
        let open_end = store
            .tool_counts("2026-12-08T00:00:00Z", None, 20_000)
            .expect("the counts");
        assert_eq!((open_end.calls, open_end.db_reads), (1, 0));
    }
}
