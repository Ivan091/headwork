//! What the "Needs you" digest (`docs/backlog.md`) reads from the store, as the plain facts `headwork_core::digest` builds
//! from. Every query is a read; none of them calls the network or a process.

use std::collections::BTreeMap;

use headwork_core::FindingId;
use headwork_core::digest::{
    AskFact, ClosedFact, DecidedFact, FindingFact, LostFact, MergedFact, MorningFact, NoteFact,
    PrFact,
};
use headwork_core::kanban::MorningReview;
use headwork_core::stuck::StuckVerdict;
use rusqlite::params;

use crate::hooks::{EVENT_ASK_SUPERSEDED, SupersedeReason};
use crate::tick::EVENT_PR_STATE;
use crate::{Store, StoreError};

/// The event that records a disputed finding the tick settled with `[reviews] unsettled_fallback`; its data is a
/// [`DecidedFact`].
pub const EVENT_REVIEW_UNSETTLED: &str = "review-unsettled";

/// The event that records the daily push of the digest.
pub const EVENT_DIGEST_PUSHED: &str = "digest-pushed";

/// The event that records the evening push of the night candidates.
pub const EVENT_NIGHT_CANDIDATES_PUSHED: &str = "night-candidates-pushed";

/// The event of a task that closed without the user's go because it was clean (`prs`: its pull request URLs).
pub const EVENT_AUTO_CLOSED: &str = "auto-closed";

/// Hours a task closed for the user stays in the digest.
pub const CLOSED_FOR_YOU_HOURS: u32 = 24;

/// How long a `merged for you` line stays in the digest, in hours.
pub const MERGED_FOR_YOU_HOURS: u32 = 24;

/// The event of one change `backlog refine --apply` made (`item`, `kind`, `summary`).
pub const EVENT_BACKLOG_REFINED: &str = "backlog-refined";

/// The event of one `backlog refine --apply` run, with or without changes; the tick runs it once a day.
pub const EVENT_REFINE_RAN: &str = "backlog-refine-ran";

/// The event of a refinement read (`backlog refine` without `--apply`, by grooming step 0 or the refinement explorer).
pub const EVENT_REFINE_REVIEWED: &str = "backlog-refine-reviewed";

/// Hours an item refined for the user stays in the digest.
pub const REFINED_FOR_YOU_HOURS: u32 = 24;

const AGE: &str = "CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', ";

fn age_of(column: &str) -> String {
    format!("{AGE}{column}) AS INTEGER)")
}

fn why_of(kind: &str, detail: &str) -> Option<String> {
    if kind != FindingId::Stuck.as_str() {
        return None;
    }
    let verdict: StuckVerdict = serde_json::from_str(detail).ok()?;
    Some(verdict.line())
}

fn seconds(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

impl Store {
    /// The oldest ask that waits on the user for a task or for the reviewer part of its open review: its id and how many
    /// seconds it has waited.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn open_ask_for_task(&self, task: crate::TaskId) -> Result<Option<(i64, u64)>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT a.id, {} FROM asks a
             WHERE a.state IN ('pending', 'open') AND (a.task_id = ?1 OR a.task_id IN (
                 SELECT part_id FROM reviews WHERE task_id = ?1 AND state NOT IN ('done', 'cancelled', 'failed')))
             ORDER BY a.id LIMIT 1",
            age_of("a.created_at")
        ))?;
        let mut rows = statement.query_map(params![task.0], |row| {
            Ok((row.get::<_, i64>(0)?, seconds(row.get(1)?)))
        })?;
        Ok(rows.next().transpose()?)
    }

    /// The asks that wait on the user: pending or open, of a task that is not closed or of none.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_asks(&self) -> Result<Vec<AskFact>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT a.id, t.project || '-' || t.slug, a.question, {}
             FROM asks a LEFT JOIN tasks t ON t.id = a.task_id
             WHERE a.state IN ('pending', 'open') AND a.batched_at IS NULL AND (t.id IS NULL OR t.state <> 'closed')
             ORDER BY a.id",
            age_of("a.created_at")
        ))?;
        let rows = statement.query_map([], |row| {
            Ok(AskFact {
                id: row.get(0)?,
                task: row.get(1)?,
                question: row.get(2)?,
                waiting_s: seconds(row.get(3)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The asks batched for the morning that still wait on the user, oldest first, each with the task's open pull request
    /// URLs and the newest file its session sent with `SendUserFile` before the ask.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_morning(&self) -> Result<Vec<MorningFact>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT a.id, a.kind, t.project || '-' || t.slug, a.question, a.options, {},
                    (SELECT group_concat(url, char(10)) FROM
                        (SELECT p.url FROM prs p WHERE p.task_id = a.task_id AND p.state = 'open' ORDER BY p.id)),
                    (SELECT json_extract(e.data, '$.paths[0]') FROM events e
                      WHERE e.session_id = a.session_id AND e.type = ?1 AND json_extract(e.data, '$.tool') = 'SendUserFile'
                        AND json_extract(e.data, '$.paths[0]') IS NOT NULL AND e.at <= a.created_at
                      ORDER BY e.id DESC LIMIT 1)
             FROM asks a LEFT JOIN tasks t ON t.id = a.task_id
             WHERE a.state IN ('pending', 'open') AND a.batched_at IS NOT NULL AND (t.id IS NULL OR t.state <> 'closed')
             ORDER BY a.id",
            age_of("a.created_at")
        ))?;
        let rows = statement.query_map(params![crate::EVENT_TOOL], |row| {
            Ok((
                MorningFact {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    task: row.get(2)?,
                    question: row.get(3)?,
                    options: Vec::new(),
                    urls: Vec::new(),
                    preview: row.get(7)?,
                    waiting_s: seconds(row.get(5)?),
                },
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })?;
        let mut facts = Vec::new();
        for row in rows {
            let (mut fact, options, urls) = row?;
            fact.options = serde_json::from_str(&options)?;
            fact.urls = urls
                .map(|urls| urls.lines().map(str::to_owned).collect())
                .unwrap_or_default();
            facts.push(fact);
        }
        Ok(facts)
    }

    /// The batched `Review` asks that still wait on the user, each with the id of the top-level task that holds it (a part's
    /// ask counts for its lead), oldest first; the board's morning marks.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn morning_marks(&self) -> Result<Vec<(i64, MorningReview)>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT COALESCE(t.parent_id, t.id), a.id, {},
                    (SELECT json_extract(e.data, '$.paths[0]') FROM events e
                      WHERE e.session_id = a.session_id AND e.type = ?1 AND json_extract(e.data, '$.tool') = 'SendUserFile'
                        AND json_extract(e.data, '$.paths[0]') IS NOT NULL AND e.at <= a.created_at
                      ORDER BY e.id DESC LIMIT 1)
             FROM asks a JOIN tasks t ON t.id = a.task_id
             WHERE a.state IN ('pending', 'open') AND a.batched_at IS NOT NULL AND t.state <> 'closed'
             ORDER BY a.id",
            age_of("a.created_at")
        ))?;
        let rows = statement.query_map(params![crate::EVENT_TOOL], |row| {
            Ok((
                row.get(0)?,
                MorningReview {
                    ask: row.get(1)?,
                    waiting_s: seconds(row.get(2)?),
                    preview: row.get(3)?,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The `Review` asks superseded without an answer within the last `hours`, oldest first, each with how long it waited
    /// and why it ended. Asks that ended with their task or a park are no loss and stay out, as do asks whose event
    /// records no reason.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_lost(&self, hours: u32) -> Result<Vec<LostFact>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT a.id, t.project || '-' || t.slug, a.question,
                    MAX(0, CAST(strftime('%s', e.at) AS INTEGER) - CAST(strftime('%s', a.created_at) AS INTEGER)),
                    json_extract(e.data, '$.reason')
             FROM events e JOIN asks a ON a.id = json_extract(e.data, '$.ask') LEFT JOIN tasks t ON t.id = a.task_id
             WHERE e.type = ?1 AND a.kind = 'review' AND a.state = 'superseded'
               AND julianday('now') - julianday(e.at) <= ?2 / 24.0
             ORDER BY e.id",
        )?;
        let rows = statement.query_map(params![EVENT_ASK_SUPERSEDED, hours], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?;
        let mut lost = Vec::new();
        for row in rows {
            let (id, task, question, waited, word) = row?;
            if let Some(reason) = word.as_deref().and_then(SupersedeReason::lost_text) {
                lost.push(LostFact {
                    id,
                    task,
                    question,
                    waited_s: seconds(waited),
                    reason: reason.to_owned(),
                });
            }
        }
        Ok(lost)
    }

    /// The tick findings that stand, except pending migration notes, which [`Store::digest_notes`] lists.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_findings(&self) -> Result<Vec<FindingFact>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT f.rule, t.project || '-' || t.slug, {}, f.detail
             FROM findings f LEFT JOIN tasks t ON t.id = f.task_id
             WHERE f.resolved_at IS NULL AND f.rule <> ?1 ORDER BY f.id",
            age_of("f.first_at")
        ))?;
        let rows = statement.query_map(params![FindingId::MigrationPending.as_str()], |row| {
            let kind: String = row.get(0)?;
            let detail: String = row.get(3)?;
            Ok(FindingFact {
                why: why_of(&kind, &detail),
                kind,
                task: row.get(1)?,
                open_s: seconds(row.get(2)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The migration notes that wait for this machine, as the tick last found them: its standing `migration-pending`
    /// findings. Nothing is fetched, so a machine whose tick never ran lists none.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_notes(&self) -> Result<Vec<NoteFact>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT detail FROM findings WHERE rule = ?1 AND resolved_at IS NULL ORDER BY id",
        )?;
        let rows = statement.query_map(params![FindingId::MigrationPending.as_str()], |row| {
            row.get::<_, String>(0)
        })?;
        let mut notes = Vec::new();
        for detail in rows {
            let value: serde_json::Value = serde_json::from_str(&detail?)?;
            let field = |key: &str| {
                value
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            };
            if let Some(address) = field("note") {
                notes.push(NoteFact {
                    address,
                    title: field("title").unwrap_or_default(),
                });
            }
        }
        Ok(notes)
    }

    /// The open pull requests that wait for the user: those of a task in `in_review` whose newest session has ended
    /// (or never existed) or sits marked as waiting on the user, grouped by task in task order.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_prs(&self) -> Result<Vec<PrFact>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT t.id, t.project || '-' || t.slug, p.url FROM prs p JOIN tasks t ON t.id = p.task_id
             WHERE p.state = 'open' AND t.state = 'in_review'
               AND COALESCE((SELECT s.state IN ('ended', 'gone') OR s.waiting_since IS NOT NULL FROM sessions s
                             WHERE s.task_id = t.id ORDER BY s.started_at DESC, s.rowid DESC LIMIT 1), 1)
             ORDER BY t.id, p.id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut grouped: BTreeMap<i64, PrFact> = BTreeMap::new();
        for row in rows {
            let (id, task, url) = row?;
            grouped
                .entry(id)
                .or_insert_with(|| PrFact {
                    task,
                    urls: Vec::new(),
                })
                .urls
                .push(url);
        }
        Ok(grouped.into_values().collect())
    }

    /// The disputed findings the tick settled (`review-unsettled` events) within the last `hours`, oldest first. An event
    /// this build cannot read is left out, and so is a finding the user reopened since (a later `review-finding` event
    /// by the user).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_decided(&self, hours: u32) -> Result<Vec<DecidedFact>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT data FROM events d WHERE type = ?1 AND julianday('now') - julianday(at) <= ?2 / 24.0
             AND NOT EXISTS (SELECT 1 FROM events r WHERE r.type = 'review-finding' AND r.id > d.id
                             AND json_extract(r.data, '$.finding') = json_extract(d.data, '$.finding')
                             AND json_extract(r.data, '$.by') = 'user')
             ORDER BY id",
        )?;
        let rows = statement.query_map(params![EVENT_REVIEW_UNSETTLED, hours], |row| {
            row.get::<_, String>(0)
        })?;
        let mut decided = Vec::new();
        for row in rows {
            if let Ok(fact) = serde_json::from_str::<DecidedFact>(&row?) {
                decided.push(fact);
            }
        }
        Ok(decided)
    }

    /// Whether a `review-unsettled` event already records the finding of the review.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn unsettled_logged(&self, review: i64, finding: i64) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1 AND json_extract(data, '$.review') = ?2
                            AND json_extract(data, '$.finding') = ?3)",
            params![EVENT_REVIEW_UNSETTLED, review, finding],
            |row| row.get(0),
        )?)
    }

    /// The tasks that closed without the user's go in the last [`CLOSED_FOR_YOU_HOURS`] hours, oldest first, each with
    /// its pull requests.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_closed(&self) -> Result<Vec<ClosedFact>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT t.project || '-' || t.slug, e.data, e.id, t.last_report FROM events e JOIN tasks t ON t.id = e.task_id
             WHERE e.type = ?1 AND CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', e.at) AS INTEGER) < ?2
             ORDER BY e.id",
        )?;
        let rows = statement.query_map(
            params![EVENT_AUTO_CLOSED, i64::from(CLOSED_FOR_YOU_HOURS) * 3600],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        let mut closed = Vec::new();
        for row in rows {
            let (task, data, seq, outcome) = row?;
            let value: serde_json::Value = serde_json::from_str(&data).unwrap_or_default();
            let urls = value
                .get("prs")
                .and_then(serde_json::Value::as_array)
                .map(|prs| {
                    prs.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            closed.push(ClosedFact {
                task,
                urls,
                seq,
                outcome,
            });
        }
        Ok(closed)
    }

    /// The pull requests tasks with `merge: auto` merged in the last [`MERGED_FOR_YOU_HOURS`] hours, read from the
    /// `pr-state` events that moved a pull request to `merged` while the task was on `auto` (the event's `merge`): one
    /// fact per task, oldest first, its URLs in event order.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_merged(&self) -> Result<Vec<MergedFact>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT t.project || '-' || t.slug, json_extract(e.data, '$.url'), e.id, t.last_report
             FROM events e JOIN tasks t ON t.id = e.task_id
             WHERE e.type = ?1 AND json_valid(e.data) AND json_extract(e.data, '$.merge') = 'auto'
               AND json_extract(e.data, '$.to') = 'merged' AND json_type(e.data, '$.url') = 'text'
               AND CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', e.at) AS INTEGER) < ?2
             ORDER BY e.id",
        )?;
        let rows = statement.query_map(
            params![EVENT_PR_STATE, i64::from(MERGED_FOR_YOU_HOURS) * 3600],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        let mut merged: Vec<MergedFact> = Vec::new();
        for row in rows {
            let (task, url, seq, outcome) = row?;
            match merged.iter_mut().find(|fact| fact.task == task) {
                Some(fact) => {
                    fact.urls.push(url);
                    fact.seq = seq;
                }
                None => merged.push(MergedFact {
                    task,
                    urls: vec![url],
                    seq,
                    outcome,
                }),
            }
        }
        Ok(merged)
    }

    /// The changes `backlog refine --apply` made in the last [`REFINED_FOR_YOU_HOURS`] hours, oldest first, one line each:
    /// `#<item>: <summary>`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_refined(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT data FROM events
             WHERE type = ?1 AND CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', at) AS INTEGER) < ?2
             ORDER BY id",
        )?;
        let rows = statement.query_map(
            params![
                EVENT_BACKLOG_REFINED,
                i64::from(REFINED_FOR_YOU_HOURS) * 3600
            ],
            |row| row.get::<_, String>(0),
        )?;
        let mut lines = Vec::new();
        for row in rows {
            let value: serde_json::Value = serde_json::from_str(&row?).unwrap_or_default();
            let item = value.get("item").and_then(serde_json::Value::as_i64);
            let summary = value.get("summary").and_then(serde_json::Value::as_str);
            if let (Some(item), Some(summary)) = (item, summary) {
                lines.push(format!("#{item}: {summary}"));
            }
        }
        Ok(lines)
    }

    /// Whether `backlog refine --apply` already changed `item` for `kind`, so a change the user undid is not made again.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn refined_before(&self, item: i64, kind: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1
                            AND json_extract(data, '$.item') = ?2 AND json_extract(data, '$.kind') = ?3)",
            params![EVENT_BACKLOG_REFINED, item, kind],
            |row| row.get(0),
        )?)
    }

    /// Whether the daily `backlog refine --apply` is due: the local hour is `hour` or later and no
    /// [`EVENT_REFINE_RAN`] event carries today's local date.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn refine_due(&self, hour: u8) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT CAST(strftime('%H', 'now', 'localtime') AS INTEGER) >= ?1
                AND NOT EXISTS (SELECT 1 FROM events WHERE type = ?2
                                AND date(at, 'localtime') = date('now', 'localtime'))",
            params![hour, EVENT_REFINE_RAN],
            |row| row.get(0),
        )?)
    }

    /// Whether no refinement read was logged in the last `days` days.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn refine_review_due(&self, days: u32) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM events WHERE type = ?1
                                AND CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', at) AS INTEGER) < ?2)",
            params![EVENT_REFINE_REVIEWED, i64::from(days) * 86_400],
            |row| row.get(0),
        )?)
    }

    /// The newest `limit` merged pull requests with the task each belongs to, newest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn merged_prs(&self, limit: u32) -> Result<Vec<(String, crate::TaskId)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT url, task_id FROM prs WHERE state = 'merged' ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit], |row| {
            Ok((row.get::<_, String>(0)?, crate::TaskId(row.get(1)?)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether the daily push is due: the local hour is `hour` or later and no `digest-pushed` event carries today's
    /// local date.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_push_due(&self, hour: u8) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT CAST(strftime('%H', 'now', 'localtime') AS INTEGER) >= ?1
                AND NOT EXISTS (SELECT 1 FROM events WHERE type = ?2
                                AND date(at, 'localtime') = date('now', 'localtime'))",
            params![hour, EVENT_DIGEST_PUSHED],
            |row| row.get(0),
        )?)
    }

    /// Whether the evening push of the night candidates is due: the local hour is from `from_hour` up to but not including
    /// `until_hour`, and no `night-candidates-pushed` event carries today's local date.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn night_candidates_push_due(
        &self,
        from_hour: u8,
        until_hour: u8,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT CAST(strftime('%H', 'now', 'localtime') AS INTEGER) >= ?1
                AND CAST(strftime('%H', 'now', 'localtime') AS INTEGER) < ?2
                AND NOT EXISTS (SELECT 1 FROM events WHERE type = ?3
                                AND date(at, 'localtime') = date('now', 'localtime'))",
            params![from_hour, until_hour, EVENT_NIGHT_CANDIDATES_PUSHED],
            |row| row.get(0),
        )?)
    }
}
