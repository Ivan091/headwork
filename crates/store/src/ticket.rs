//! The ticket page's read model: one backlog item with every task that worked on it and what those tasks left behind
//! (pull requests, reviews and their findings, asks, recaps and reports), through the `item_tasks` links.

use std::collections::BTreeMap;

use headwork_core::backlog::DepAction;
use headwork_core::{ChecksState, Mergeable, ReviewDecision};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::outputs::{ItemOutputs, outputs_of};
use crate::pr_comments::COLUMNS;
use crate::reports::EVENT_REPORT;
use crate::{Store, StoreError};

const REPORTS_SHOWN: i64 = 50;

/// An item the ticket points at: a dependency, a dependant or a child.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemRef {
    /// The item's id.
    pub id: i64,
    /// Its text.
    pub text: String,
    /// Its status word.
    pub status: String,
    /// The name of the task linked to it now, when there is one.
    pub task: Option<String>,
    /// That task's state word.
    pub task_state: Option<String>,
    /// For a dependency: where it stands in a few words, filled by the server.
    pub label: Option<String>,
    /// For a dependency: what starts it, filled by the server.
    pub action: Option<DepAction>,
    /// For a dependency: why "start all" leaves it out, filled by the server.
    pub skip: Option<String>,
}

/// A task that worked on the ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemTaskView {
    /// The task's id.
    pub task_id: i64,
    /// `<project>-<slug>`.
    pub name: String,
    /// The task kind.
    pub kind: String,
    /// The lifecycle state word.
    pub state: String,
    /// The model word.
    pub model: String,
    /// `analyzer`, `worker`, `reviewer`, `respawn` or `replan`.
    pub role: String,
    /// When the task was linked to the item.
    pub linked_at: String,
    /// Whether it is the task the item is linked to now.
    pub is_live: bool,
}

/// A pull request of a task that worked on the ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemPr {
    /// The task's name.
    pub task: String,
    /// `owner/name`.
    pub repo: String,
    /// The number.
    pub number: i64,
    /// The URL.
    pub url: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    /// When it was last checked.
    pub checked_at: Option<String>,
    /// The title the host gave it.
    pub title: Option<String>,
    /// Its head branch.
    pub branch: Option<String>,
    /// Its head commit.
    pub head_sha: Option<String>,
    /// How its checks stood when last checked.
    pub checks_state: Option<ChecksState>,
    /// The page of its checks.
    pub checks_url: Option<String>,
    /// Its review decision.
    pub review_state: Option<ReviewDecision>,
    /// Whether it merges cleanly.
    pub mergeable: Option<Mergeable>,
    /// When it was merged.
    pub merged_at: Option<String>,
}

/// A comment of the user's on a pull request of a task that worked on the ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemComment {
    /// The task's name.
    pub task: String,
    /// The number of the pull request.
    pub pr_number: i64,
    /// The URL of the pull request.
    pub pr_url: String,
    /// `issue`, `review` or `thread`.
    pub kind: String,
    /// The login of its author.
    pub author: String,
    /// What it says.
    pub body: String,
    /// The file it is on, in a review thread.
    pub path: Option<String>,
    /// The line it is on.
    pub line: Option<i64>,
    /// When it was written.
    pub created_at: String,
    /// `new`, `delivered` or `answered`.
    pub state: String,
}

/// A review of a task that worked on the ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemReview {
    /// The review's id.
    pub id: i64,
    /// The implementing task's name.
    pub task: String,
    /// The reviewer part's name, once started.
    pub part: Option<String>,
    /// The flow's name.
    pub flow: String,
    /// The level.
    pub level: i64,
    /// The round.
    pub round: i64,
    /// The state word.
    pub state: String,
    /// When it was requested.
    pub requested_at: String,
    /// When it finished.
    pub finished_at: Option<String>,
    /// How it ended: `approved`, `fixed`, `dropped` or `failed`; none while it runs.
    pub outcome: Option<String>,
    /// Its final text; empty while it runs.
    pub summary: String,
    /// How many findings carry each resolution word.
    pub findings: BTreeMap<String, u32>,
    /// All findings.
    pub findings_total: u32,
    /// The findings decided without a fix: kept, accepted or dropped.
    pub decided: Vec<DecidedFinding>,
}

/// A finding a review decided without a fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecidedFinding {
    /// The finding's id.
    pub finding: i64,
    /// The resolution word.
    pub resolution: String,
    /// What is wrong.
    pub summary: String,
    /// The note on the resolution.
    pub note: Option<String>,
    /// The `file:line` a confirmed citation gave.
    pub citation: Option<String>,
}

/// An ask of a task that worked on the ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemAsk {
    /// The ask's id.
    pub id: i64,
    /// The task's name.
    pub task: Option<String>,
    /// The kind word.
    pub kind: String,
    /// The topic.
    pub topic: Option<String>,
    /// The question.
    pub question: String,
    /// The options, as stored (a JSON array).
    pub options: serde_json::Value,
    /// The state word.
    pub state: String,
    /// The answer.
    pub answer: Option<String>,
    /// When it was asked.
    pub created_at: String,
    /// When it was answered.
    pub answered_at: Option<String>,
}

/// The newest recap of a task that worked on the ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemRecap {
    /// The task's name.
    pub task: String,
    /// The recap kind word.
    pub kind: String,
    /// The text.
    pub body: String,
    /// When it was written.
    pub created_at: String,
}

/// A report a task that worked on the ticket sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemReport {
    /// When it was sent.
    pub at: String,
    /// The task's name.
    pub task: String,
    /// The status the report named.
    pub status: Option<String>,
    /// The summary.
    pub summary: Option<String>,
    /// The pull request URL it named.
    pub pr: Option<String>,
    /// The links it carried.
    pub links: Vec<String>,
}

/// One backlog item with its history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemView {
    /// The item's id.
    pub id: i64,
    /// Its project.
    pub project: String,
    /// Its section.
    pub section: Option<String>,
    /// Its short title.
    pub title: String,
    /// Its text.
    pub text: String,
    /// Its notes.
    pub notes: Option<String>,
    /// The day it was added.
    pub added: Option<String>,
    /// The status word.
    pub status: String,
    /// The block reason word of a blocked item.
    pub blocked_reason: Option<String>,
    /// The block's note.
    pub blocked_note: Option<String>,
    /// `user` or `agent`.
    pub owner: String,
    /// The date before which it is not started.
    pub not_before: Option<String>,
    /// The due date.
    pub due: Option<String>,
    /// The day it was done.
    pub done_on: Option<String>,
    /// The note of its finish.
    pub done_note: Option<String>,
    /// `item` or `epic`.
    pub kind: String,
    /// The epic it belongs to.
    pub parent_id: Option<i64>,
    /// The stored plan.
    pub brief: Option<String>,
    /// The kind its task should have.
    pub task_kind: Option<String>,
    /// The model it should run on.
    pub model: Option<String>,
    /// The review level planned for it.
    pub review: Option<i64>,
    /// How many times its task was respawned.
    pub respawns: u32,
    /// Whether the task spawned for the item is a standing session.
    pub keep: bool,
    /// What the item's improvement loop works towards, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_goal: Option<String>,
    /// The most cycles that loop runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_max_cycles: Option<u32>,
    /// The command that measures its goal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_metric: Option<String>,
    /// The id of the task linked now.
    pub task_id: Option<i64>,
    /// The name of the task linked now.
    pub task: Option<String>,
    /// The items it waits for.
    pub deps: Vec<ItemRef>,
    /// The ready frontier of its dependencies: the transitive ones not done that wait for nothing open themselves, filled
    /// by the server.
    pub frontier: Vec<ItemRef>,
    /// The items that wait for it.
    pub dependents: Vec<ItemRef>,
    /// The children of an epic.
    pub children: Vec<ItemRef>,
    /// Every task that worked on it, by link time.
    pub tasks: Vec<ItemTaskView>,
    /// The pull requests of those tasks.
    pub prs: Vec<ItemPr>,
    /// The comments the user left on those pull requests that count, oldest first.
    pub comments: Vec<ItemComment>,
    /// The reviews of those tasks.
    pub reviews: Vec<ItemReview>,
    /// The asks of those tasks.
    pub asks: Vec<ItemAsk>,
    /// The newest recap of each of those tasks.
    pub recaps: Vec<ItemRecap>,
    /// The last reports of those tasks, oldest first.
    pub reports: Vec<ItemReport>,
    /// The outputs stored on it, and for an epic its children's.
    pub outputs: ItemOutputs,
    /// When its results were last marked read; none when never.
    pub results_read_at: Option<String>,
    /// How many unread results it stands for: its own, and an epic's children's (`docs/backlog.md`, "Unread results").
    pub unread: usize,
    /// Why the epic runner skipped this child while it still has no task, so the user starts it by hand; none otherwise.
    pub stalled: Option<String>,
}

pub(crate) const LINKED_IDS: &str = "SELECT task_id FROM item_tasks WHERE item_id = ?1
     UNION SELECT r.part_id FROM reviews r JOIN item_tasks l ON l.task_id = r.task_id
           WHERE l.item_id = ?1 AND r.part_id IS NOT NULL";

fn task_name(project: &str, slug: &str) -> String {
    format!("{project}-{slug}")
}

fn optional_name(project: Option<String>, slug: Option<String>) -> Option<String> {
    project
        .zip(slug)
        .map(|(project, slug)| task_name(&project, &slug))
}

fn item_refs(conn: &Connection, sql: &str, id: i64) -> Result<Vec<ItemRef>, StoreError> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map(params![id], |row| {
        Ok(ItemRef {
            id: row.get(0)?,
            text: row.get(1)?,
            status: row.get(2)?,
            task_state: row.get(3)?,
            task: optional_name(row.get(4)?, row.get(5)?),
            label: None,
            action: None,
            skip: None,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn tasks_of(
    conn: &Connection,
    id: i64,
    live: Option<i64>,
) -> Result<Vec<ItemTaskView>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT t.id, t.project, t.slug, t.kind, t.state, t.model, l.role, l.linked_at
         FROM item_tasks l JOIN tasks t ON t.id = l.task_id WHERE l.item_id = ?1 ORDER BY l.linked_at, t.id",
    )?;
    let mut tasks = statement
        .query_map(params![id], |row| {
            let task_id: i64 = row.get(0)?;
            Ok(ItemTaskView {
                task_id,
                name: task_name(&row.get::<_, String>(1)?, &row.get::<_, String>(2)?),
                kind: row.get(3)?,
                state: row.get(4)?,
                model: row.get(5)?,
                role: row.get(6)?,
                linked_at: row.get(7)?,
                is_live: live == Some(task_id),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut statement = conn.prepare(
        "SELECT t.id, t.project, t.slug, t.kind, t.state, t.model, min(r.requested_at)
         FROM reviews r JOIN item_tasks l ON l.task_id = r.task_id JOIN tasks t ON t.id = r.part_id
         WHERE l.item_id = ?1 AND r.part_id IS NOT NULL
           AND r.part_id NOT IN (SELECT task_id FROM item_tasks WHERE item_id = ?1)
         GROUP BY t.id ORDER BY min(r.requested_at), t.id",
    )?;
    let reviewers = statement.query_map(params![id], |row| {
        Ok(ItemTaskView {
            task_id: row.get(0)?,
            name: task_name(&row.get::<_, String>(1)?, &row.get::<_, String>(2)?),
            kind: row.get(3)?,
            state: row.get(4)?,
            model: row.get(5)?,
            role: "reviewer".to_owned(),
            linked_at: row.get(6)?,
            is_live: false,
        })
    })?;
    for reviewer in reviewers {
        tasks.push(reviewer?);
    }
    Ok(tasks)
}

impl Store {
    /// The pull requests of the tasks linked to the item, open or merged, in the order they were recorded.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn item_pr_urls(&self, id: i64) -> Result<Vec<String>, StoreError> {
        Ok(prs_of(&self.conn, id)?
            .into_iter()
            .filter(|pr| pr.state != "closed")
            .map(|pr| pr.url)
            .collect())
    }
}

fn prs_of(conn: &Connection, id: i64) -> Result<Vec<ItemPr>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT t.project, t.slug, p.repo, p.number, p.url, p.state, p.checked_at,
                p.title, p.branch, p.head_sha, p.checks_state, p.checks_url, p.review_state, p.mergeable, p.merged_at
         FROM prs p JOIN tasks t ON t.id = p.task_id WHERE p.task_id IN ({LINKED_IDS}) ORDER BY p.id"
    ))?;
    let rows = statement.query_map(params![id], |row| {
        Ok(ItemPr {
            task: task_name(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?),
            repo: row.get(2)?,
            number: row.get(3)?,
            url: row.get(4)?,
            state: row.get(5)?,
            checked_at: row.get(6)?,
            title: row.get(7)?,
            branch: row.get(8)?,
            head_sha: row.get(9)?,
            checks_state: parsed(row.get(10)?),
            checks_url: row.get(11)?,
            review_state: parsed(row.get(12)?),
            mergeable: parsed(row.get(13)?),
            merged_at: row.get(14)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn comments_of(conn: &Connection, id: i64) -> Result<Vec<ItemComment>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS}, t.project, t.slug FROM pr_comments c JOIN prs p ON p.id = c.pr_id JOIN tasks t ON t.id = p.task_id
         WHERE p.task_id IN ({LINKED_IDS}) AND c.skipped IS NULL ORDER BY c.created_at, c.id"
    ))?;
    let rows = statement.query_map(params![id], |row| {
        let comment = crate::pr_comments::read_row(row)?;
        let task = task_name(&row.get::<_, String>(21)?, &row.get::<_, String>(22)?);
        Ok((comment, task))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (comment, task) = row?;
        found.push(ItemComment {
            task,
            pr_number: comment.pr_number,
            pr_url: comment.pr_url.clone(),
            kind: comment.kind.as_str().to_owned(),
            state: comment.dismissed.map_or_else(
                || comment.state().as_str().to_owned(),
                |reason| format!("dismissed ({reason})"),
            ),
            author: comment.author,
            body: comment.body,
            path: comment.path,
            line: comment.line,
            created_at: comment.created_at,
        });
    }
    Ok(found)
}

fn reviews_of(conn: &Connection, id: i64) -> Result<Vec<ItemReview>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT r.id, t.project, t.slug, pt.project, pt.slug, r.flow, r.level, r.round, r.state, r.requested_at, r.finished_at,
                r.outcome, r.summary
         FROM reviews r JOIN item_tasks l ON l.task_id = r.task_id AND l.item_id = ?1
         JOIN tasks t ON t.id = r.task_id LEFT JOIN tasks pt ON pt.id = r.part_id ORDER BY r.id",
    )?;
    let mut reviews = statement
        .query_map(params![id], |row| {
            Ok(ItemReview {
                id: row.get(0)?,
                task: task_name(&row.get::<_, String>(1)?, &row.get::<_, String>(2)?),
                part: optional_name(row.get(3)?, row.get(4)?),
                flow: row.get(5)?,
                level: row.get(6)?,
                round: row.get(7)?,
                state: row.get(8)?,
                requested_at: row.get(9)?,
                finished_at: row.get(10)?,
                outcome: row.get(11)?,
                summary: row.get(12)?,
                findings: BTreeMap::new(),
                findings_total: 0,
                decided: Vec::new(),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut counts = conn.prepare(
        "SELECT COALESCE(resolution, 'open'), count(*) FROM review_findings WHERE review_id = ?1 GROUP BY 1",
    )?;
    for review in &mut reviews {
        let rows = counts.query_map(params![review.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?))
        })?;
        for row in rows {
            let (resolution, count) = row?;
            review.findings_total += count;
            review.findings.insert(resolution, count);
        }
        review.decided = decided_of(conn, review.id)?;
    }
    Ok(reviews)
}

const DECIDED_WORDS: [&str; 5] = [
    "reviewer-kept",
    "user-kept",
    "cited-accepted",
    "dispute-accepted",
    "user-dropped",
];

fn citation_of(conn: &Connection, review: i64, finding: i64) -> Result<Option<String>, StoreError> {
    let found = conn
        .query_row(
            concat!(
                "SELECT json_extract(data, '$.citation') FROM events WHERE type = ?1 ",
                "AND json_extract(data, '$.review') = ?2 AND json_extract(data, '$.finding') = ?3 ",
                "ORDER BY id DESC LIMIT 1"
            ),
            params![crate::digest::EVENT_REVIEW_UNSETTLED, review, finding],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?;
    Ok(found.flatten())
}

fn decided_of(conn: &Connection, review: i64) -> Result<Vec<DecidedFinding>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, resolution, summary, note FROM review_findings WHERE review_id = ?1 AND resolution IS NOT NULL ORDER BY id",
    )?;
    let rows = statement.query_map(params![review], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
        ))
    })?;
    let mut decided = Vec::new();
    for row in rows {
        let (finding, resolution, summary, note) = row?;
        if !DECIDED_WORDS.contains(&resolution.as_str()) {
            continue;
        }
        decided.push(DecidedFinding {
            finding,
            citation: if resolution == "cited-accepted" {
                citation_of(conn, review, finding)?
            } else {
                None
            },
            resolution,
            summary,
            note,
        });
    }
    Ok(decided)
}

fn asks_of(conn: &Connection, id: i64) -> Result<Vec<ItemAsk>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT a.id, t.project, t.slug, a.kind, a.topic, a.question, a.options, a.state, a.answer, a.created_at, a.answered_at
         FROM asks a LEFT JOIN tasks t ON t.id = a.task_id WHERE a.task_id IN ({LINKED_IDS}) ORDER BY a.id"
    ))?;
    let rows = statement.query_map(params![id], |row| {
        let options: String = row.get(6)?;
        Ok(ItemAsk {
            id: row.get(0)?,
            task: optional_name(row.get(1)?, row.get(2)?),
            kind: row.get(3)?,
            topic: row.get(4)?,
            question: row.get(5)?,
            options: serde_json::from_str(&options).unwrap_or(serde_json::Value::String(options)),
            state: row.get(7)?,
            answer: row.get(8)?,
            created_at: row.get(9)?,
            answered_at: row.get(10)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn recaps_of(conn: &Connection, id: i64) -> Result<Vec<ItemRecap>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT t.project, t.slug, r.kind, r.body, r.created_at
         FROM recaps r JOIN tasks t ON t.id = r.task_id
         WHERE r.task_id IN ({LINKED_IDS})
           AND r.id = (SELECT max(n.id) FROM recaps n WHERE n.task_id = r.task_id)
         ORDER BY r.id"
    ))?;
    let rows = statement.query_map(params![id], |row| {
        Ok(ItemRecap {
            task: task_name(&row.get::<_, String>(0)?, &row.get::<_, String>(1)?),
            kind: row.get(2)?,
            body: row.get(3)?,
            created_at: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn reports_of(conn: &Connection, id: i64) -> Result<Vec<ItemReport>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT * FROM (
             SELECT e.id, e.at, t.project, t.slug, e.data
             FROM events e JOIN tasks t ON t.id = e.task_id
             WHERE e.type = ?2 AND e.task_id IN ({LINKED_IDS}) ORDER BY e.id DESC LIMIT ?3
         ) ORDER BY id"
    ))?;
    let rows = statement.query_map(params![id, EVENT_REPORT, REPORTS_SHOWN], |row| {
        let data: String = row.get(4)?;
        let data: serde_json::Value = serde_json::from_str(&data).unwrap_or_default();
        let text = |key: &str| {
            data.get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let links = data
            .get("links")
            .and_then(serde_json::Value::as_array)
            .map(|links| {
                links
                    .iter()
                    .filter_map(|link| link.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Ok(ItemReport {
            at: row.get(1)?,
            task: task_name(&row.get::<_, String>(2)?, &row.get::<_, String>(3)?),
            status: text("status"),
            summary: text("summary"),
            pr: text("pr"),
            links,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn refs_sql(join: &str, filter: &str) -> String {
    format!(
        "SELECT i.id, i.text, i.status, k.state, k.project, k.slug FROM backlog_items i
         {join} LEFT JOIN tasks k ON k.id = i.task_id WHERE {filter} ORDER BY i.position, i.id"
    )
}

impl Store {
    /// The ticket page's view of item `id`: its own fields, its dependencies, dependants and children, and everything the
    /// tasks linked to it through `item_tasks` (and the reviewer parts of their reviews) left behind.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is none, or a read error.
    pub fn item_view(&self, id: i64) -> Result<ItemView, StoreError> {
        let conn = &self.conn;
        let mut view = conn
            .query_row(
                "SELECT i.id, i.project, i.section, i.text, i.notes, i.status, i.blocked_reason, i.blocked_note, i.owner,
                        i.not_before, i.due, i.done_on, i.done_note, i.kind, i.parent_id, i.brief, i.task_kind, i.model,
                        i.review, i.respawns, i.task_id, k.project, k.slug, COALESCE(i.title, ''), i.added, i.results_read_at, i.keep,
                        i.loop_goal, i.loop_max_cycles, i.loop_metric
                 FROM backlog_items i LEFT JOIN tasks k ON k.id = i.task_id WHERE i.id = ?1",
                params![id],
                |row| {
                    Ok(ItemView {
                        id: row.get(0)?,
                        project: row.get(1)?,
                        section: row.get(2)?,
                        title: row.get(23)?,
                        text: row.get(3)?,
                        notes: row.get(4)?,
                        added: row.get(24)?,
                        status: row.get(5)?,
                        blocked_reason: row.get(6)?,
                        blocked_note: row.get(7)?,
                        owner: row.get(8)?,
                        not_before: row.get(9)?,
                        due: row.get(10)?,
                        done_on: row.get(11)?,
                        done_note: row.get(12)?,
                        kind: row.get(13)?,
                        parent_id: row.get(14)?,
                        brief: row.get(15)?,
                        task_kind: row.get(16)?,
                        model: row.get(17)?,
                        review: row.get(18)?,
                        respawns: row.get(19)?,
                        task_id: row.get(20)?,
                        task: optional_name(row.get(21)?, row.get(22)?),
                        deps: Vec::new(),
                        frontier: Vec::new(),
                        dependents: Vec::new(),
                        children: Vec::new(),
                        tasks: Vec::new(),
                        prs: Vec::new(),
                        comments: Vec::new(),
                        reviews: Vec::new(),
                        asks: Vec::new(),
                        recaps: Vec::new(),
                        reports: Vec::new(),
                        outputs: ItemOutputs::default(),
                        results_read_at: row.get(25)?,
                        keep: row.get(26)?,
                        loop_goal: row.get(27)?,
                        loop_max_cycles: row.get(28)?,
                        loop_metric: row.get(29)?,
                        unread: 0,
                        stalled: None,
                    })
                },
            )
            .optional()?
            .ok_or(StoreError::UnknownBacklogItem(id))?;
        view.deps = item_refs(
            conn,
            &refs_sql(
                "JOIN backlog_deps d ON d.depends_on_id = i.id",
                "d.item_id = ?1",
            ),
            id,
        )?;
        view.dependents = item_refs(
            conn,
            &refs_sql(
                "JOIN backlog_deps d ON d.item_id = i.id",
                "d.depends_on_id = ?1",
            ),
            id,
        )?;
        view.children = item_refs(conn, &refs_sql("", "i.parent_id = ?1"), id)?;
        view.tasks = tasks_of(conn, id, view.task_id)?;
        view.prs = prs_of(conn, id)?;
        view.comments = comments_of(conn, id)?;
        view.reviews = reviews_of(conn, id)?;
        view.asks = asks_of(conn, id)?;
        view.recaps = recaps_of(conn, id)?;
        view.reports = reports_of(conn, id)?;
        view.outputs = outputs_of(conn, id)?;
        view.unread = self.unread_count_of(id)?;
        view.stalled = self
            .skipped_epic_children()?
            .into_iter()
            .find(|skipped| skipped.item == id)
            .map(|skipped| skipped.reason);
        Ok(view)
    }
}

fn parsed<T: std::str::FromStr>(text: Option<String>) -> Option<T> {
    text.and_then(|text| text.parse().ok())
}
