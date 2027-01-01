//! The history of the backlog: done and cancelled items, newest finish first, in keyset pages with filters in SQL.

use headwork_core::backlog::{BacklogItem, ItemStatus};
use rusqlite::named_params;
use serde::Serialize;

use crate::backlog::{COLUMNS, RawBacklogItem};
use crate::{Store, StoreError};

/// The most rows one page holds.
pub const HISTORY_LIMIT_MAX: usize = 200;

/// The finish date of the item aliased `t`: its `done_on` (stamped on a done and on a cancelled move alike), the local date
/// of its last update when that is missing.
const FINISHED: &str = "coalesce(t.done_on, date(t.updated_at, 'localtime'))";

/// Whether the item aliased `t` is left to its finished parent's row: the parent is listed under the same filters, so the
/// child is reachable through it. A child whose parent the filters leave out stays in the list.
const NESTED: &str = "(:top = 0 OR t.parent_id IS NULL OR NOT EXISTS (SELECT 1 FROM backlog_items p \
    WHERE p.id = t.parent_id AND p.status IN ('done', 'cancelled') AND (:outcome IS NULL OR p.status = :outcome) \
    AND (:project IS NULL OR p.project = :project) \
    AND (:from IS NULL OR coalesce(p.done_on, date(p.updated_at, 'localtime')) >= :from) \
    AND (:to IS NULL OR coalesce(p.done_on, date(p.updated_at, 'localtime')) <= :to) \
    AND (:within IS NULL OR coalesce(p.done_on, date(p.updated_at, 'localtime')) >= date('now', 'localtime', :within))))";

/// Where a page stops: the last row's finish date and id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryCursor {
    /// The last row's finish date, `YYYY-MM-DD`.
    pub finished: String,
    /// The last row's id.
    pub id: i64,
}

impl HistoryCursor {
    /// The cursor as the text the page sends back, `<date>:<id>`.
    #[must_use]
    pub fn encode(&self) -> String {
        format!("{}:{}", self.finished, self.id)
    }

    /// Reads [`HistoryCursor::encode`]'s text; `None` when it is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let (finished, id) = text.split_once(':')?;
        let well_formed = finished.len() == 10
            && finished.chars().enumerate().all(|(at, c)| {
                if matches!(at, 4 | 7) {
                    c == '-'
                } else {
                    c.is_ascii_digit()
                }
            });
        well_formed.then_some(())?;
        Some(Self {
            finished: finished.to_owned(),
            id: id.parse().ok()?,
        })
    }
}

/// Which finished items to list; an absent field matches everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryFilter {
    /// Only this project.
    pub project: Option<String>,
    /// Only the children of this epic.
    pub epic: Option<i64>,
    /// Only this outcome, [`ItemStatus::Done`] or [`ItemStatus::Cancelled`].
    pub outcome: Option<ItemStatus>,
    /// Finished on or after this date, `YYYY-MM-DD`.
    pub from: Option<String>,
    /// Finished on or before this date, `YYYY-MM-DD`.
    pub to: Option<String>,
    /// Finished within this many days of today, counting today as the first.
    pub within_days: Option<u32>,
    /// Text in the item's id (`#12`), text, done note or task name, in any case.
    pub text: Option<String>,
    /// The page after this row.
    pub after: Option<HistoryCursor>,
    /// Keeps the children of a finished epic in the list, which otherwise stand under their epic's row.
    pub flat: bool,
    /// At most this many rows, between 1 and [`HISTORY_LIMIT_MAX`].
    pub limit: usize,
}

impl Default for HistoryFilter {
    fn default() -> Self {
        Self {
            project: None,
            epic: None,
            outcome: None,
            from: None,
            to: None,
            within_days: None,
            text: None,
            after: None,
            flat: false,
            limit: 50,
        }
    }
}

/// One finished item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistoryRow {
    /// The item.
    pub item: BacklogItem,
    /// The day it finished, `YYYY-MM-DD`.
    pub finished: String,
    /// For an epic, how many of its children are finished.
    pub children: usize,
}

/// A page of the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistoryPage {
    /// The rows, newest finish first, ties by the larger id.
    pub items: Vec<HistoryRow>,
    /// The cursor of the next page, `None` at the end.
    pub next: Option<String>,
    /// How many rows match the filters, whatever the page.
    pub total: usize,
}

impl Store {
    /// A page of the finished items matching `filter`.
    ///
    /// Without an epic or text filter, the children of an epic that is itself finished are left out, since their epic's
    /// row expands to them.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error or a row that does not parse.
    pub fn backlog_history(&self, filter: &HistoryFilter) -> Result<HistoryPage, StoreError> {
        let limit = filter.limit.clamp(1, HISTORY_LIMIT_MAX);
        let text = filter
            .text
            .as_deref()
            .map(|text| text.trim().trim_start_matches('#').to_lowercase())
            .filter(|text| !text.is_empty());
        let top = i64::from(!filter.flat && filter.epic.is_none() && text.is_none());
        let outcome = filter.outcome.map(|outcome| outcome.to_string());
        let within = filter
            .within_days
            .map(|days| format!("-{} days", days.saturating_sub(1)));
        let (after_date, after_id) = filter.after.as_ref().map_or((None, None), |cursor| {
            (Some(cursor.finished.as_str()), Some(cursor.id))
        });
        let wanted = format!(
            "t.status IN ('done', 'cancelled') AND (:outcome IS NULL OR t.status = :outcome) \
             AND (:project IS NULL OR t.project = :project) AND (:epic IS NULL OR t.parent_id = :epic) \
             AND (:from IS NULL OR {FINISHED} >= :from) AND (:to IS NULL OR {FINISHED} <= :to) \
             AND (:within IS NULL OR {FINISHED} >= date('now', 'localtime', :within)) \
             AND (:text IS NULL OR instr(lower('#' || t.id || ' ' || t.text || ' ' || coalesce(t.done_note, '') || ' ' \
                 || coalesce(k.project || '-' || k.slug, '')), :text) > 0) AND {NESTED}"
        );
        let total: i64 = self.conn.query_row(
            &format!(
                "SELECT count(*) FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id WHERE {wanted}"
            ),
            named_params! {
                ":outcome": outcome, ":project": filter.project, ":epic": filter.epic, ":from": filter.from,
                ":to": filter.to, ":within": within, ":text": text, ":top": top,
            },
            |row| row.get(0),
        )?;
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS}, {FINISHED} AS finished, \
             (SELECT count(*) FROM backlog_items c WHERE c.parent_id = t.id AND c.status IN ('done', 'cancelled')) \
             FROM backlog_items t LEFT JOIN tasks k ON k.id = t.task_id \
             WHERE {wanted} AND (:after_date IS NULL OR {FINISHED} < :after_date \
                 OR ({FINISHED} = :after_date AND t.id < :after_id)) \
             ORDER BY finished DESC, t.id DESC LIMIT :limit"
        ))?;
        let rows = statement.query_map(
            named_params! {
                ":outcome": outcome, ":project": filter.project, ":epic": filter.epic, ":from": filter.from,
                ":to": filter.to, ":within": within, ":text": text, ":top": top, ":after_date": after_date,
                ":after_id": after_id, ":limit": i64::try_from(limit + 1).unwrap_or(i64::MAX),
            },
            |row| {
                let item = RawBacklogItem::read(row)?;
                let finished: String = row.get(28)?;
                let children: i64 = row.get(29)?;
                Ok((item, finished, children))
            },
        )?;
        let mut items = Vec::new();
        for row in rows {
            let (raw, finished, children) = row?;
            items.push(HistoryRow {
                item: raw.into_backlog_item(&self.conn)?,
                finished,
                children: usize::try_from(children).unwrap_or(0),
            });
        }
        let next = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|row| {
                HistoryCursor {
                    finished: row.finished.clone(),
                    id: row.item.id,
                }
                .encode()
            })
        } else {
            None
        };
        Ok(HistoryPage {
            items,
            next,
            total: usize::try_from(total).unwrap_or(0),
        })
    }
}
