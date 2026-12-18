//! What each review caught, kept per review so the levels can be compared by count (`headwork review yield`).
//!
//! The row is made when the review starts, with the state of its pull request's checks then, and filled when the review
//! ends. Rows of reviews that ran before migration 0069 are backfilled from the findings and usage the store held, with
//! the checks state unknown.

use headwork_core::review::Level;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::reviews::ReviewRow;
use crate::{NOW, Store, StoreError};

/// The checks of a review's pull request, as they stood when the review started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CiAtStart {
    /// Every check passed or was skipped.
    Green,
    /// At least one check failed.
    Red,
    /// At least one check had not finished.
    Pending,
    /// The pull request had no checks, or the task had no pull request yet.
    None,
}

impl CiAtStart {
    /// The word stored and printed.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Red => "red",
            Self::Pending => "pending",
            Self::None => "none",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        match word {
            "green" => Some(Self::Green),
            "red" => Some(Self::Red),
            "pending" => Some(Self::Pending),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// One review's yield record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct YieldRow {
    /// The review.
    pub review: i64,
    /// The level it ran at.
    pub level: Level,
    /// When it was asked for.
    pub requested_at: String,
    /// The checks of the pull request when it started; `None` for a backfilled row, which cannot tell.
    pub ci: Option<CiAtStart>,
    /// The fresh tokens its reviewer part spent.
    pub tokens: u64,
    /// Important findings it raised.
    pub important: u32,
    /// Nits it raised.
    pub nit: u32,
    /// Doubts it raised.
    pub doubt: u32,
    /// Important findings that were fixed (the fix accepted or awaiting its verdict).
    pub fixed_important: u32,
    /// When it ended; `None` while it runs.
    pub ended_at: Option<String>,
    /// The row was rebuilt from what the store held, not recorded as the review ran.
    pub backfilled: bool,
}

fn ci_of_task(conn: &Connection, task: i64) -> Result<CiAtStart, StoreError> {
    let state: Option<Option<String>> = conn
        .query_row(
            "SELECT checks_state FROM prs WHERE task_id = ?1 ORDER BY (state = 'open') DESC, id DESC LIMIT 1",
            params![task],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match state.flatten().as_deref() {
        Some("passing") => CiAtStart::Green,
        Some("failing") => CiAtStart::Red,
        Some("pending") => CiAtStart::Pending,
        _ => CiAtStart::None,
    })
}

pub(crate) fn note_yield_start_in(conn: &Connection, review: &ReviewRow) -> Result<(), StoreError> {
    let ci = ci_of_task(conn, review.task_id.0)?;
    conn.execute(
        "INSERT OR IGNORE INTO review_yield (review_id, level, ci_state) VALUES (?1, ?2, ?3)",
        params![review.id, review.level.number(), ci.as_str()],
    )?;
    Ok(())
}

pub(crate) fn note_yield_end_in(conn: &Connection, review: &ReviewRow) -> Result<(), StoreError> {
    let count = |severity: &str, fixed_only: bool| -> Result<i64, StoreError> {
        let fixed = if fixed_only {
            " AND resolution IN ('fixed', 'fix-accepted')"
        } else {
            ""
        };
        Ok(conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND severity = ?2{fixed}"
            ),
            params![review.id, severity],
            |row| row.get(0),
        )?)
    };
    let tokens: i64 = match review.part_id {
        Some(part) => conn.query_row(
            "SELECT COALESCE(SUM(input + cache_write_5m + cache_write_1h + output), 0) FROM (
                 SELECT task_id, input, cache_write_5m, cache_write_1h, output FROM usage
                 UNION ALL
                 SELECT task_id, input, cache_write_5m, cache_write_1h, output FROM usage_daily
             ) WHERE task_id = ?1",
            params![part.0],
            |row| row.get(0),
        )?,
        None => 0,
    };
    conn.execute(
        &format!(
            "INSERT INTO review_yield (review_id, level, tokens, important, nit, doubt, fixed_important, ended_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, {NOW})
             ON CONFLICT(review_id) DO UPDATE SET tokens = excluded.tokens, important = excluded.important,
                 nit = excluded.nit, doubt = excluded.doubt, fixed_important = excluded.fixed_important,
                 ended_at = excluded.ended_at"
        ),
        params![
            review.id,
            review.level.number(),
            tokens,
            count("important", false)?,
            count("nit", false)?,
            count("doubt", false)?,
            count("important", true)?,
        ],
    )?;
    Ok(())
}

pub(crate) fn note_yield_reopened_in(conn: &Connection, review: i64) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE review_yield SET ended_at = NULL WHERE review_id = ?1",
        params![review],
    )?;
    Ok(())
}

fn small(value: i64) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| StoreError::OutOfRange(value))
}

impl Store {
    /// The yield record of every review asked for at or after `since` (an instant as the store writes them; empty for
    /// all), oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error, or a stored value this build does not know.
    pub fn review_yield(&self, since: &str) -> Result<Vec<YieldRow>, StoreError> {
        let raws = self
            .conn
            .prepare(
                "SELECT y.review_id, y.level, r.requested_at, y.ci_state, y.tokens, y.important, y.nit, y.doubt,
                        y.fixed_important, y.ended_at, y.backfilled
                 FROM review_yield y JOIN reviews r ON r.id = y.review_id
                 WHERE r.requested_at >= ?1 ORDER BY y.review_id",
            )?
            .query_map(params![since], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    [
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, i64>(8)?,
                    ],
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, bool>(10)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter()
            .map(
                |(
                    review,
                    level,
                    requested_at,
                    ci,
                    [tokens, important, nit, doubt, fixed],
                    ended_at,
                    backfilled,
                )| {
                    Ok(YieldRow {
                        review,
                        level: u8::try_from(level)
                            .ok()
                            .and_then(Level::from_number)
                            .ok_or(StoreError::OutOfRange(level))?,
                        requested_at,
                        ci: ci.as_deref().and_then(CiAtStart::parse),
                        tokens: u64::try_from(tokens)
                            .map_err(|_| StoreError::OutOfRange(tokens))?,
                        important: small(important)?,
                        nit: small(nit)?,
                        doubt: small(doubt)?,
                        fixed_important: small(fixed)?,
                        ended_at,
                        backfilled,
                    })
                },
            )
            .collect()
    }
}
