//! The comments on a task's pull requests (`docs/internals.md`, "PR comments"): every comment the tick reads is stored,
//! the ones that count as the user's are marked by having no skip reason.

use headwork_core::Actor;
use headwork_core::digest::CommentFact;
use headwork_core::pr_comments::{
    CommentKind, CommentState, Counting, DeliveredVia, Dismissal, EVENT_PR_COMMENT_ANSWERED,
    EVENT_PR_COMMENT_BACK, EVENT_PR_COMMENT_DELIVERED, EVENT_PR_COMMENT_DISMISSED,
    EVENT_PR_COMMENT_FOLLOWUP, EVENT_PR_COMMENT_GONE, EVENT_PR_COMMENT_RECOUNTED,
    EVENT_PR_COMMENT_RELAUNCH, EVENT_PR_COMMENT_ROUTED, EVENT_PR_COMMENT_SEEN,
};
use rusqlite::{OptionalExtension, Row, params};

use crate::queries::insert_event;

/// The event logged when the host's word settles a closed task's pull request row.
pub const EVENT_PR_STATE_SETTLED: &str = "pr-state-settled";
use crate::{NOW, Store, StoreError, TaskId};

/// How many minutes before the watermark a listing still reaches, so an update the host stamped late is not missed.
const LISTING_OVERLAP_MINUTES: u32 = 10;

/// A pull request the tick reads the comments of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolledPr {
    /// The row of the pull request.
    pub pr_id: i64,
    /// The task it belongs to.
    pub task: TaskId,
    /// Its URL.
    pub url: String,
    /// The state the row stores: `open`, `merged` or `closed`.
    pub state: String,
    /// When it merged, as stored.
    pub merged_at: Option<String>,
    /// When the row's state was last checked, or settled to the close time.
    pub checked_at: Option<String>,
    /// The host's `updatedAt` at the last successful read of its comments.
    pub comments_updated_at: Option<String>,
    /// Whether its task is working, in review or merged.
    pub task_live: bool,
    /// Whether its task is closed.
    pub task_closed: bool,
}

/// What the host says a pull request's row should be settled to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled<'a> {
    /// `open`, `merged` or `closed`.
    pub state: &'a str,
    /// When it merged.
    pub merged_at: Option<&'a str>,
    /// When it closed.
    pub closed_at: Option<&'a str>,
}

/// A comment as the tick read it from the host, and whether it counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenComment<'a> {
    /// The host's global id of the comment.
    pub gh_id: &'a str,
    /// The number the host's REST interface knows it by.
    pub database_id: Option<i64>,
    /// Where on the pull request it sits.
    pub kind: CommentKind,
    /// The review thread it belongs to.
    pub thread_id: Option<&'a str>,
    /// Whether its thread is resolved.
    pub resolved: bool,
    /// The login of its author.
    pub author: &'a str,
    /// What it says.
    pub body: &'a str,
    /// The file it is on.
    pub path: Option<&'a str>,
    /// The line it is on.
    pub line: Option<i64>,
    /// When it was written.
    pub created_at: &'a str,
    /// When its author last edited it; none while it was never edited.
    pub edited_at: Option<&'a str>,
    /// The review a thread comment belongs to.
    pub review_id: Option<&'a str>,
    /// Whether it counts, or why it does not.
    pub counting: Counting,
}

/// A stored comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrCommentRow {
    /// The row.
    pub id: i64,
    /// The row of its pull request.
    pub pr_id: i64,
    /// The task the pull request belongs to.
    pub task: TaskId,
    /// The URL of the pull request.
    pub pr_url: String,
    /// The number of the pull request.
    pub pr_number: i64,
    /// The host's global id of the comment.
    pub gh_id: String,
    /// The number the host's REST interface knows it by.
    pub database_id: Option<i64>,
    /// Where on the pull request it sits.
    pub kind: CommentKind,
    /// The review thread it belongs to.
    pub thread_id: Option<String>,
    /// Whether its thread is resolved.
    pub resolved: bool,
    /// The login of its author.
    pub author: String,
    /// What it says.
    pub body: String,
    /// The file it is on.
    pub path: Option<String>,
    /// The line it is on.
    pub line: Option<i64>,
    /// When it was written.
    pub created_at: String,
    /// When the tick first saw it.
    pub seen_at: String,
    /// When it was delivered to the agent.
    pub delivered_at: Option<String>,
    /// When the agent answered it.
    pub answered_at: Option<String>,
    /// Whether headwork posted it itself.
    pub own: bool,
    /// Why it does not count; none for a comment that does.
    pub skipped: Option<String>,
    /// Why it no longer holds its task although it counts; none for a comment that holds.
    pub dismissed: Option<Dismissal>,
}

impl PrCommentRow {
    /// Whether the comment counts as the user's.
    #[must_use]
    pub const fn counts(&self) -> bool {
        self.skipped.is_none()
    }

    /// Where the comment stands with the agent.
    #[must_use]
    pub const fn state(&self) -> CommentState {
        CommentState::of(self.delivered_at.is_some(), self.answered_at.is_some())
    }
}

/// How many counting comments of a task stand in each state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct CommentCounts {
    /// Seen, not yet delivered.
    pub new: u32,
    /// Delivered, not yet answered.
    pub delivered: u32,
    /// Answered.
    pub answered: u32,
}

impl CommentCounts {
    /// Every counting comment.
    #[must_use]
    pub const fn total(self) -> u32 {
        self.new + self.delivered + self.answered
    }
}

pub(crate) const COLUMNS: &str = "c.id, c.pr_id, COALESCE(c.routed_task, p.task_id), p.url, p.number, c.gh_id, c.database_id,
    c.kind, c.thread_id, c.resolved,
    c.author, c.body, c.path, c.line, c.created_at, c.seen_at, c.delivered_at, c.answered_at, c.own, c.skipped, c.dismissed";

pub(crate) fn read_row(row: &Row<'_>) -> rusqlite::Result<PrCommentRow> {
    let kind: String = row.get(7)?;
    Ok(PrCommentRow {
        id: row.get(0)?,
        pr_id: row.get(1)?,
        task: TaskId(row.get(2)?),
        pr_url: row.get(3)?,
        pr_number: row.get(4)?,
        gh_id: row.get(5)?,
        database_id: row.get(6)?,
        kind: kind
            .parse()
            .map_err(|error: headwork_core::pr_comments::UnknownCommentKind| {
                rusqlite::Error::FromSqlConversionFailure(
                    7,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
        thread_id: row.get(8)?,
        resolved: row.get(9)?,
        author: row.get(10)?,
        body: row.get(11)?,
        path: row.get(12)?,
        line: row.get(13)?,
        created_at: row.get(14)?,
        seen_at: row.get(15)?,
        delivered_at: row.get(16)?,
        answered_at: row.get(17)?,
        own: row.get(18)?,
        skipped: row.get(19)?,
        dismissed: row
            .get::<_, Option<String>>(20)?
            .map(|text| text.parse())
            .transpose()
            .map_err(|error: headwork_core::pr_comments::UnknownDismissal| {
                rusqlite::Error::FromSqlConversionFailure(
                    20,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
    })
}

fn comment_task(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
) -> Result<(TaskId, String, i64), StoreError> {
    Ok(tx.query_row(
        "SELECT COALESCE(c.routed_task, p.task_id), p.url, p.number FROM pr_comments c JOIN prs p ON p.id = c.pr_id
         WHERE c.id = ?1",
        params![id],
        |row| Ok((TaskId(row.get(0)?), row.get(1)?, row.get(2)?)),
    )?)
}

fn mark_dismissed(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    reason: Dismissal,
    note: Option<&str>,
    event: &str,
    actor: Actor,
) -> Result<(), StoreError> {
    tx.execute(
        &format!("UPDATE pr_comments SET dismissed = ?2, dismissed_at = {NOW} WHERE id = ?1"),
        params![id, reason.as_str()],
    )?;
    let (task, url, number) = comment_task(tx, id)?;
    let data = serde_json::json!({
        "comment": id, "pr": url, "number": number, "reason": reason.as_str(), "note": note,
    });
    insert_event(tx, actor, Some(task), None, event, &data)?;
    Ok(())
}

fn mark_back(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    was: Dismissal,
    actor: Actor,
) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE pr_comments SET dismissed = NULL, dismissed_at = NULL WHERE id = ?1",
        params![id],
    )?;
    let (task, url, number) = comment_task(tx, id)?;
    let data =
        serde_json::json!({ "comment": id, "pr": url, "number": number, "was": was.as_str() });
    insert_event(tx, actor, Some(task), None, EVENT_PR_COMMENT_BACK, &data)?;
    Ok(())
}

fn verdict_word(skipped: Option<&str>) -> &str {
    skipped.unwrap_or("counts")
}

/// Brings a stored comment in line with a read of it, and returns whether it now counts and is delivered as new.
///
/// The text and the verdict of a stored comment change only for a comment that is not own, not answered and not dismissed
/// by the user, and only on an edit (the stored `edited_at` is not the empty sentinel of a row from before the column and
/// differs from the host's) or when a stored `unaddressed` comment now counts (an address it inherits). A row with the
/// sentinel adopts the host's value without a recount; a verdict that merely differs never recounts.
fn recount(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    comment: &SeenComment<'_>,
    actor: Actor,
) -> Result<bool, StoreError> {
    let (skipped, own, answered, dismissed, stored_edit, delivered, stored_body): (
        Option<String>,
        bool,
        bool,
        Option<String>,
        Option<String>,
        bool,
        String,
    ) = tx.query_row(
        "SELECT skipped, own, answered_at IS NOT NULL, dismissed, edited_at, delivered_at IS NOT NULL, body
         FROM pr_comments WHERE id = ?1",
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
    )?;
    tx.execute(
        "UPDATE pr_comments SET resolved = ?2, review_id = COALESCE(?3, review_id) WHERE id = ?1",
        params![id, comment.resolved, comment.review_id],
    )?;
    if stored_edit.as_deref() == Some("") {
        tx.execute(
            "UPDATE pr_comments SET edited_at = ?2 WHERE id = ?1",
            params![id, comment.edited_at],
        )?;
    }
    let settled = own || answered || dismissed.as_deref() == Some("user");
    let edited = stored_edit.as_deref() != Some("") && stored_edit.as_deref() != comment.edited_at;
    let promoted =
        skipped.as_deref() == Some("unaddressed") && comment.counting == Counting::Counts;
    if settled || !(edited || promoted) {
        return Ok(false);
    }
    let fresh = comment.counting.skip_reason();
    tx.execute(
        "UPDATE pr_comments SET body = ?2, edited_at = ?3, skipped = ?4 WHERE id = ?1",
        params![id, comment.body, comment.edited_at, fresh],
    )?;
    let retold =
        skipped.as_deref() == fresh && fresh.is_none() && delivered && stored_body != comment.body;
    if skipped.as_deref() == fresh && !retold {
        return Ok(false);
    }
    let (task, url, number) = comment_task(tx, id)?;
    let data = serde_json::json!({
        "comment": id, "pr": url, "number": number,
        "from": verdict_word(skipped.as_deref()), "to": verdict_word(fresh),
    });
    if !retold {
        insert_event(
            tx,
            actor,
            Some(task),
            None,
            EVENT_PR_COMMENT_RECOUNTED,
            &data,
        )?;
    }
    if fresh.is_some() {
        return Ok(false);
    }
    tx.execute(
        "UPDATE pr_comments SET delivered_at = NULL WHERE id = ?1",
        params![id],
    )?;
    let data = serde_json::json!({
        "comment": id, "pr": url, "number": number, "kind": comment.kind.as_str(),
        "author": comment.author, "path": comment.path, "line": comment.line,
    });
    insert_event(tx, actor, Some(task), None, EVENT_PR_COMMENT_SEEN, &data)?;
    Ok(true)
}

/// Brings the dismissal of the stored comment `id` in line with a read that saw it: a gone comment is back, a thread
/// resolved releases a counting, unanswered comment and a thread unresolved takes it back. A user dismissal stays.
fn follow_thread(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    comment: &SeenComment<'_>,
    actor: Actor,
) -> Result<(), StoreError> {
    let (skipped, answered, dismissed): (Option<String>, bool, Option<String>) = tx.query_row(
        "SELECT skipped, answered_at IS NOT NULL, dismissed FROM pr_comments WHERE id = ?1",
        params![id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if skipped.is_some() || answered {
        return Ok(());
    }
    let mut current = dismissed.and_then(|text| text.parse::<Dismissal>().ok());
    if current == Some(Dismissal::Gone) {
        mark_back(tx, id, Dismissal::Gone, actor)?;
        current = None;
    }
    let thread_resolved = comment.kind == CommentKind::Thread && comment.resolved;
    match current {
        None if thread_resolved => mark_dismissed(
            tx,
            id,
            Dismissal::Resolved,
            None,
            EVENT_PR_COMMENT_DISMISSED,
            actor,
        )?,
        Some(Dismissal::Resolved) if !thread_resolved => {
            mark_back(tx, id, Dismissal::Resolved, actor)?;
        }
        _ => {}
    }
    Ok(())
}

impl Store {
    /// The pull requests whose comments the tick reads, whatever state their task is in: every open one, and a merged
    /// or closed one for `after_merge_days` days after it merged (or, when the host gave no merge time, after it was
    /// last looked at). One row per recorded pull request, so a pull request two tasks name comes twice.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn prs_to_poll(&self, after_merge_days: u32) -> Result<Vec<PolledPr>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT p.id, p.task_id, p.url, p.state, p.merged_at, p.checked_at, p.comments_updated_at,
                    t.state IN ('working', 'in_review', 'merged'), t.state = 'closed'
             FROM prs p JOIN tasks t ON t.id = p.task_id
             WHERE p.state = 'open'
                OR COALESCE(p.merged_at, p.checked_at) IS NULL
                OR julianday('now') - julianday(COALESCE(p.merged_at, p.checked_at)) <= ?1
             ORDER BY p.id",
        )?;
        let rows = statement.query_map(params![i64::from(after_merge_days)], |row| {
            Ok(PolledPr {
                pr_id: row.get(0)?,
                task: TaskId(row.get(1)?),
                url: row.get(2)?,
                state: row.get(3)?,
                merged_at: row.get(4)?,
                checked_at: row.get(5)?,
                comments_updated_at: row.get(6)?,
                task_live: row.get(7)?,
                task_closed: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether the row `pr_id` is inside the window [`Self::prs_to_poll`] reads.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn pr_in_window(&self, pr_id: i64, after_merge_days: u32) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT state = 'open'
                OR COALESCE(merged_at, checked_at) IS NULL
                OR julianday('now') - julianday(COALESCE(merged_at, checked_at)) <= ?2
             FROM prs WHERE id = ?1",
            params![pr_id, i64::from(after_merge_days)],
            |row| row.get(0),
        )?)
    }

    /// Brings the row `pr_id` of a closed task to what the host says, with no task transition and no finding: its state,
    /// its merge time and, for a pull request that is over, its close time as the time the window counts from. Returns
    /// whether anything changed; that is logged as `pr-state-settled` with the old and new state.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn settle_pr(
        &mut self,
        pr_id: i64,
        task: TaskId,
        host: &Settled<'_>,
        actor: Actor,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let (state, merged_at, checked_at, lost): (String, Option<String>, Option<String>, bool) =
            tx.query_row(
                "SELECT state, merged_at, checked_at, lost_at IS NOT NULL OR written_off_at IS NOT NULL
                 FROM prs WHERE id = ?1",
                params![pr_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        let over = host.state != "open";
        let over_at = host.merged_at.or(host.closed_at);
        let merged_differs = host.state == "merged" && merged_at.as_deref() != host.merged_at;
        let undated = over && checked_at.is_none() && over_at.is_some();
        if state == host.state && !merged_differs && !undated && !lost {
            return Ok(false);
        }
        tx.execute(
            "UPDATE prs SET state = ?2, merged_at = COALESCE(?3, merged_at), lost_at = NULL, written_off_at = NULL,
                 checked_at = CASE WHEN ?4 IS NULL THEN checked_at ELSE ?4 END WHERE id = ?1",
            params![
                pr_id,
                host.state,
                host.merged_at,
                over.then_some(over_at).flatten()
            ],
        )?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_PR_STATE_SETTLED,
            &serde_json::json!({ "pr": pr_id, "from": state, "to": host.state, "merged_at": host.merged_at }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Stamps the pull request at `url`, on every row that names it, with the host's `updatedAt` at a successful read of its
    /// comments.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_comments_stamp(&mut self, url: &str, updated_at: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE prs SET comments_updated_at = ?2 WHERE url = ?1",
            params![url, updated_at],
        )?;
        Ok(())
    }

    /// How far back the next listing of the repository at `repo` has to reach: the newest host `updatedAt` the last fully
    /// successful listing and reads of it saw, less ten minutes; none when there was none yet.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn listing_watermark(&self, repo: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', datetime(listed_through, '-{LISTING_OVERLAP_MINUTES} minutes'))
                     FROM pr_listing_marks WHERE repo = ?1"
                ),
                params![repo],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Records that the listing and the reads of the repository at `repo` succeeded through `updated_at`; an older time
    /// than the one kept leaves it alone.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_listing_watermark(
        &mut self,
        repo: &str,
        updated_at: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO pr_listing_marks (repo, listed_through) VALUES (?1, ?2)
             ON CONFLICT(repo) DO UPDATE SET listed_through = MAX(listed_through, excluded.listed_through)",
            params![repo, updated_at],
        )?;
        Ok(())
    }

    /// Whether the whole window is due its daily re-read: it was never read, or last more than a day ago.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn pr_window_due(&self) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT pr_window_read_at IS NULL OR julianday('now') - julianday(pr_window_read_at) >= 1
             FROM machine WHERE id = 1",
            [],
            |row| row.get(0),
        )?)
    }

    /// Records that the whole window was just re-read.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn mark_pr_window_read(&mut self) -> Result<(), StoreError> {
        self.conn.execute(
            &format!("UPDATE machine SET pr_window_read_at = {NOW} WHERE id = 1"),
            [],
        )?;
        Ok(())
    }

    /// Whether headwork posted the comment `gh_id` on the pull request `pr_id` itself.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn comment_is_own(&self, pr_id: i64, gh_id: &str) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT own FROM pr_comments WHERE pr_id = ?1 AND gh_id = ?2",
                params![pr_id, gh_id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Stores a comment the tick read. A comment already stored keeps its states and learns whether its thread is
    /// resolved; its text and verdict change only on an edit or a promotion by inheritance (`recount`);
    /// a placeholder [`Self::mark_comment_own`] left is filled in. Returns whether the comment is new
    /// and counts; that one is logged as `pr-comment-seen`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_pr_comment(
        &mut self,
        pr_id: i64,
        comment: &SeenComment<'_>,
        actor: Actor,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let existing: Option<(i64, String)> = tx
            .query_row(
                "SELECT id, author FROM pr_comments WHERE pr_id = ?1 AND gh_id = ?2",
                params![pr_id, comment.gh_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let skipped = comment.counting.skip_reason();
        let row_id = match existing {
            Some((id, author)) if author.is_empty() => {
                tx.execute(
                    "UPDATE pr_comments SET database_id = ?2, kind = ?3, thread_id = ?4, resolved = ?5, author = ?6,
                         body = ?7, path = ?8, line = ?9, created_at = ?10, edited_at = ?11, review_id = ?12 WHERE id = ?1",
                    params![
                        id,
                        comment.database_id,
                        comment.kind.as_str(),
                        comment.thread_id,
                        comment.resolved,
                        comment.author,
                        comment.body,
                        comment.path,
                        comment.line,
                        comment.created_at,
                        comment.edited_at,
                        comment.review_id
                    ],
                )?;
                id
            }
            Some((id, _)) => {
                let promoted = recount(&tx, id, comment, actor)?;
                follow_thread(&tx, id, comment, actor)?;
                tx.commit()?;
                return Ok(promoted);
            }
            None => {
                tx.execute(
                    &format!(
                        "INSERT INTO pr_comments (pr_id, gh_id, database_id, kind, thread_id, resolved, author, body, path,
                             line, created_at, seen_at, own, skipped, edited_at, review_id)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, {NOW}, ?12, ?13, ?14, ?15)"
                    ),
                    params![
                        pr_id,
                        comment.gh_id,
                        comment.database_id,
                        comment.kind.as_str(),
                        comment.thread_id,
                        comment.resolved,
                        comment.author,
                        comment.body,
                        comment.path,
                        comment.line,
                        comment.created_at,
                        comment.counting == Counting::Own,
                        skipped,
                        comment.edited_at,
                        comment.review_id
                    ],
                )?;
                tx.last_insert_rowid()
            }
        };
        let fresh = skipped.is_none();
        if fresh {
            let (task, url, number): (i64, String, i64) = tx.query_row(
                "SELECT task_id, url, number FROM prs WHERE id = ?1",
                params![pr_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            let data = serde_json::json!({
                "comment": row_id, "pr": url, "number": number, "kind": comment.kind.as_str(),
                "author": comment.author, "path": comment.path, "line": comment.line,
            });
            insert_event(
                &tx,
                actor,
                Some(TaskId(task)),
                None,
                EVENT_PR_COMMENT_SEEN,
                &data,
            )?;
        }
        if fresh {
            follow_thread(&tx, row_id, comment, actor)?;
        }
        tx.commit()?;
        Ok(fresh)
    }

    /// Settles the counting, unanswered comments of the pull request `pr_id` a complete, successful read of it did not
    /// list (`seen`, their host ids): each is marked [`Dismissal::Gone`] and logged as `pr-comment-gone`. A comment
    /// headwork posted itself, one that does not count and one already answered or dismissed are left alone. Returns the
    /// row ids marked.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn reconcile_pr_comments(
        &mut self,
        pr_id: i64,
        seen: &[&str],
        actor: Actor,
    ) -> Result<Vec<i64>, StoreError> {
        let tx = self.conn.transaction()?;
        let mut statement = tx.prepare(
            "SELECT c.id, c.gh_id FROM pr_comments c
             WHERE c.pr_id = ?1 AND c.skipped IS NULL AND c.own = 0 AND c.answered_at IS NULL AND c.dismissed IS NULL
             ORDER BY c.id",
        )?;
        let candidates: Vec<(i64, String)> = statement
            .query_map(params![pr_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        drop(statement);
        let mut gone = Vec::new();
        for (id, gh_id) in candidates {
            if seen.contains(&gh_id.as_str()) {
                continue;
            }
            mark_dismissed(&tx, id, Dismissal::Gone, None, EVENT_PR_COMMENT_GONE, actor)?;
            gone.push(id);
        }
        tx.commit()?;
        Ok(gone)
    }

    /// Dismisses by the user's hand the counting, unanswered comments among `ids` that still hold: each is marked
    /// [`Dismissal::User`] and logged as `pr-comment-dismissed` with `note`. Returns the row ids marked.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn dismiss_pr_comments(
        &mut self,
        ids: &[i64],
        note: &str,
        actor: Actor,
    ) -> Result<Vec<i64>, StoreError> {
        let tx = self.conn.transaction()?;
        let mut done = Vec::new();
        for &id in ids {
            let holds: bool = tx
                .query_row(
                    "SELECT skipped IS NULL AND answered_at IS NULL AND dismissed IS NULL FROM pr_comments WHERE id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .optional()?
                .unwrap_or(false);
            if !holds {
                continue;
            }
            mark_dismissed(
                &tx,
                id,
                Dismissal::User,
                Some(note),
                EVENT_PR_COMMENT_DISMISSED,
                actor,
            )?;
            done.push(id);
        }
        tx.commit()?;
        Ok(done)
    }

    /// The comments of the user's on the pull requests of `task` (every task when none), dismissed ones included, oldest
    /// first; with `all` also those that do not count.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn listed_pr_comments(
        &self,
        task: Option<TaskId>,
        all: bool,
    ) -> Result<Vec<PrCommentRow>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pr_comments c JOIN prs p ON p.id = c.pr_id
             WHERE (?1 IS NULL OR COALESCE(c.routed_task, p.task_id) = ?1) AND (?2 OR c.skipped IS NULL)
             ORDER BY c.created_at, c.id"
        ))?;
        let rows = statement.query_map(params![task.map(|task| task.0), all], read_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Marks the comment `gh_id` of pull request `pr_id` as posted by headwork itself, so it never counts. A comment
    /// the tick has not read yet gets a placeholder row the next read fills in.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn mark_comment_own(&mut self, pr_id: i64, gh_id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            &format!(
                "INSERT INTO pr_comments (pr_id, gh_id, kind, author, body, created_at, seen_at, own, skipped)
                 VALUES (?1, ?2, 'issue', '', '', {NOW}, {NOW}, 1, 'own')
                 ON CONFLICT (pr_id, gh_id) DO UPDATE SET own = 1, skipped = 'own'"
            ),
            params![pr_id, gh_id],
        )?;
        Ok(())
    }

    /// The comments of a task's pull requests that count as the user's, oldest first, each with its pull request; only
    /// those in `state` when given.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_pr_comments(
        &self,
        task: TaskId,
        state: Option<CommentState>,
    ) -> Result<Vec<PrCommentRow>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pr_comments c JOIN prs p ON p.id = c.pr_id
             WHERE COALESCE(c.routed_task, p.task_id) = ?1 AND c.skipped IS NULL AND c.dismissed IS NULL
             ORDER BY c.created_at, c.id"
        ))?;
        let rows = statement.query_map(params![task.0], read_row)?;
        let mut found = Vec::new();
        for row in rows {
            let row = row?;
            if state.is_none_or(|wanted| row.state() == wanted) {
                found.push(row);
            }
        }
        Ok(found)
    }

    /// The counting comments of a task that no `pr_reply` answered yet, oldest first: the new ones and the delivered ones.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn unanswered_pr_comments(&self, task: TaskId) -> Result<Vec<PrCommentRow>, StoreError> {
        Ok(self
            .task_pr_comments(task, None)?
            .into_iter()
            .filter(|row| row.answered_at.is_none())
            .collect())
    }

    /// The counting comments of a task that were not delivered yet, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn new_pr_comments(&self, task: TaskId) -> Result<Vec<PrCommentRow>, StoreError> {
        self.task_pr_comments(task, Some(CommentState::New))
    }

    /// The tasks that have a counting comment not delivered yet, in the order of their oldest one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn tasks_with_new_pr_comments(&self) -> Result<Vec<TaskId>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT COALESCE(c.routed_task, p.task_id) FROM pr_comments c JOIN prs p ON p.id = c.pr_id
             WHERE c.skipped IS NULL AND c.dismissed IS NULL AND c.delivered_at IS NULL AND c.answered_at IS NULL
             GROUP BY COALESCE(c.routed_task, p.task_id) ORDER BY MIN(c.created_at), MIN(c.id)",
        )?;
        let rows = statement.query_map([], |row| Ok(TaskId(row.get(0)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The counting comments on the pull request at `url` that were not delivered yet, oldest first; only those of `task`
    /// when given.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn new_pr_comments_on(
        &self,
        url: &str,
        task: Option<TaskId>,
    ) -> Result<Vec<PrCommentRow>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pr_comments c JOIN prs p ON p.id = c.pr_id
             WHERE p.url = ?1 AND c.skipped IS NULL AND c.dismissed IS NULL AND c.delivered_at IS NULL AND c.answered_at IS NULL
               AND (?2 IS NULL OR COALESCE(c.routed_task, p.task_id) = ?2)
             ORDER BY c.created_at, c.id"
        ))?;
        let rows = statement.query_map(params![url, task.map(|task| task.0)], read_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One stored comment by its row.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn pr_comment(&self, id: i64) -> Result<Option<PrCommentRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM pr_comments c JOIN prs p ON p.id = c.pr_id WHERE c.id = ?1"
                ),
                params![id],
                read_row,
            )
            .optional()?)
    }

    /// Marks comments as delivered to the task's agent, logging `pr-comment-delivered` for each that was not yet; a
    /// comment already delivered keeps its first time. `via` names the channel.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn mark_pr_comments_delivered(
        &mut self,
        comments: &[PrCommentRow],
        via: DeliveredVia,
        session: Option<&str>,
        actor: Actor,
    ) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let mut marked = 0;
        for comment in comments {
            let changed = tx.execute(
                &format!("UPDATE pr_comments SET delivered_at = {NOW} WHERE id = ?1 AND delivered_at IS NULL"),
                params![comment.id],
            )?;
            if changed == 0 {
                continue;
            }
            marked += 1;
            let data = serde_json::json!({
                "comment": comment.id, "pr": comment.pr_url, "number": comment.pr_number, "via": via.as_str(),
            });
            insert_event(
                &tx,
                actor,
                Some(comment.task),
                session,
                EVENT_PR_COMMENT_DELIVERED,
                &data,
            )?;
        }
        tx.commit()?;
        Ok(marked)
    }

    /// Records that the agent answered a comment with the host comment `reply_gh_id`: the comment is answered (and
    /// delivered, when it never was), the reply is stored as headwork's own so it never counts, and
    /// `pr-comment-answered` is logged. When several tasks record the same pull request URL, the one host comment is
    /// stored once per row; every such row is answered, so no task stays waiting on a reply another task gave.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn answer_pr_comment(
        &mut self,
        comment: &PrCommentRow,
        reply_gh_id: &str,
        session: Option<&str>,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let mut statement = tx.prepare(&format!(
            "SELECT {COLUMNS} FROM pr_comments c JOIN prs p ON p.id = c.pr_id
             WHERE c.id = ?1 OR (p.url = ?2 AND c.gh_id = ?3 AND c.skipped IS NULL AND c.answered_at IS NULL)
             ORDER BY c.id"
        ))?;
        let rows: Vec<PrCommentRow> = statement
            .query_map(params![comment.id, comment.pr_url, comment.gh_id], read_row)?
            .collect::<Result<_, _>>()?;
        drop(statement);
        for row in rows {
            tx.execute(
                &format!(
                    "INSERT INTO pr_comments (pr_id, gh_id, kind, author, body, created_at, seen_at, own, skipped)
                     VALUES (?1, ?2, 'issue', '', '', {NOW}, {NOW}, 1, 'own')
                     ON CONFLICT (pr_id, gh_id) DO UPDATE SET own = 1, skipped = 'own'"
                ),
                params![row.pr_id, reply_gh_id],
            )?;
            tx.execute(
                &format!(
                    "UPDATE pr_comments SET answered_at = {NOW}, delivered_at = COALESCE(delivered_at, {NOW}) WHERE id = ?1"
                ),
                params![row.id],
            )?;
            let data = serde_json::json!({
                "comment": row.id, "pr": row.pr_url, "number": row.pr_number, "reply": reply_gh_id,
            });
            insert_event(
                &tx,
                actor,
                Some(row.task),
                session,
                EVENT_PR_COMMENT_ANSWERED,
                &data,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// How many counting comments each task has in each state; tasks without any are left out.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn pr_comment_counts(
        &self,
    ) -> Result<std::collections::BTreeMap<TaskId, CommentCounts>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT COALESCE(c.routed_task, p.task_id), c.delivered_at IS NOT NULL, c.answered_at IS NOT NULL, COUNT(*)
             FROM pr_comments c JOIN prs p ON p.id = c.pr_id WHERE c.skipped IS NULL AND c.dismissed IS NULL
             GROUP BY COALESCE(c.routed_task, p.task_id), c.delivered_at IS NOT NULL, c.answered_at IS NOT NULL",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                TaskId(row.get(0)?),
                row.get::<_, bool>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, u32>(3)?,
            ))
        })?;
        let mut counts = std::collections::BTreeMap::<TaskId, CommentCounts>::new();
        for row in rows {
            let (task, delivered, answered, count) = row?;
            let entry = counts.entry(task).or_default();
            match CommentState::of(delivered, answered) {
                CommentState::New => entry.new += count,
                CommentState::Delivered => entry.delivered += count,
                CommentState::Answered => entry.answered += count,
            }
        }
        Ok(counts)
    }

    /// The counting comments nobody handles: not delivered, not routed (or routed to a task that is over), on a merged or
    /// closed pull request whose task is closed and was not dropped. Oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn orphaned_pr_comments(&self) -> Result<Vec<PrCommentRow>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pr_comments c JOIN prs p ON p.id = c.pr_id JOIN tasks t ON t.id = p.task_id
             LEFT JOIN tasks r ON r.id = c.routed_task
             WHERE c.skipped IS NULL AND c.dismissed IS NULL AND c.delivered_at IS NULL AND c.answered_at IS NULL
               AND (c.routed_task IS NULL OR r.state IN ('dropped', 'failed', 'closed'))
               AND p.state != 'open' AND t.state = 'closed'
               AND NOT EXISTS (SELECT 1 FROM events d WHERE d.task_id = t.id AND d.type = 'transition' AND json_valid(d.data)
                               AND json_extract(d.data, '$.to') = 'dropped')
             ORDER BY c.created_at, c.id"
        ))?;
        let rows = statement.query_map([], read_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Hands counting comments to `to`: from now on the comments belong to that task, whichever task the pull request
    /// belongs to. Logs `pr-comment-routed` once for the whole call.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn route_pr_comments(
        &mut self,
        comments: &[PrCommentRow],
        to: TaskId,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for comment in comments {
            tx.execute(
                "UPDATE pr_comments SET routed_task = ?2 WHERE id = ?1",
                params![comment.id, to.0],
            )?;
        }
        let ids: Vec<i64> = comments.iter().map(|comment| comment.id).collect();
        let data = serde_json::json!({ "comments": ids, "to": to.0 });
        insert_event(&tx, actor, Some(to), None, EVENT_PR_COMMENT_ROUTED, &data)?;
        tx.commit()?;
        Ok(())
    }

    /// The backlog item of the newest follow-up filed for the pull request at `url`, if any was.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn pr_followup_item(&self, url: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT json_extract(data, '$.item') FROM events
                 WHERE type = ?1 AND json_extract(data, '$.pr') = ?2 ORDER BY id DESC LIMIT 1",
                params![EVENT_PR_COMMENT_FOLLOWUP, url],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Whether the task has a pull request that is still open.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_has_open_pr(&self, task: TaskId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM prs WHERE task_id = ?1 AND state = 'open')",
            params![task.0],
            |row| row.get(0),
        )?)
    }

    /// Whether the tick may relaunch the task's session for its undelivered comments: fewer than `per_day`
    /// `pr-comment-relaunch` events in the last day, and none since the newest undelivered comment was seen (one
    /// relaunch per burst).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn pr_comment_relaunch_allowed(
        &self,
        task: TaskId,
        per_day: u32,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM events WHERE task_id = ?1 AND type = ?2
                       AND julianday('now') - julianday(at) <= 1.0) < ?3
                AND NOT EXISTS (
                    SELECT 1 FROM events e WHERE e.task_id = ?1 AND e.type = ?2
                      AND e.at >= (SELECT MAX(c.seen_at) FROM pr_comments c JOIN prs p ON p.id = c.pr_id
                                   WHERE COALESCE(c.routed_task, p.task_id) = ?1 AND c.skipped IS NULL
                                     AND c.dismissed IS NULL AND c.delivered_at IS NULL AND c.answered_at IS NULL))",
            params![task.0, EVENT_PR_COMMENT_RELAUNCH, per_day],
            |row| row.get(0),
        )?)
    }

    /// The tasks with counting comments that were not delivered or answered for more than `minutes`, each with how many
    /// and how long the oldest has waited. A dropped task is left out.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_pr_comments(&self, minutes: u32) -> Result<Vec<CommentFact>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT t.project || '-' || t.slug, COUNT(*),
                    CAST((julianday('now') - julianday(MIN(c.seen_at))) * 86400 AS INTEGER),
                    (SELECT json_extract(h.data, '$.reason') FROM events h
                     WHERE h.task_id = t.id AND h.type = 'pr-comment-held' AND json_valid(h.data)
                     ORDER BY h.id DESC LIMIT 1)
             FROM pr_comments c JOIN prs p ON p.id = c.pr_id
             JOIN tasks t ON t.id = COALESCE(c.routed_task, p.task_id)
             WHERE c.skipped IS NULL AND c.dismissed IS NULL AND c.delivered_at IS NULL AND c.answered_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM events d WHERE d.task_id = t.id AND d.type = 'transition' AND json_valid(d.data)
                               AND json_extract(d.data, '$.to') = 'dropped')
               AND julianday('now') - julianday(c.seen_at) > ?1 / 1440.0
             GROUP BY t.id ORDER BY MIN(c.seen_at), t.id",
        )?;
        let rows = statement.query_map(params![minutes], |row| {
            Ok(CommentFact {
                task: row.get(0)?,
                count: row.get::<_, i64>(1)?.try_into().unwrap_or(0),
                waiting_s: row.get::<_, i64>(2)?.try_into().unwrap_or(0),
                reason: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The GitHub login of the signed-in account, as kept by [`Self::set_gh_login`].
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn gh_login(&self) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT gh_login FROM machine WHERE id = 1", [], |row| {
                row.get(0)
            })?)
    }

    /// Keeps the login of the signed-in account.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_gh_login(&mut self, login: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE machine SET gh_login = ?1 WHERE id = 1",
            params![login],
        )?;
        Ok(())
    }
}
