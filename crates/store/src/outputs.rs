//! Outputs stored on a ticket (`item_outputs`): reports, plans, notes and links agents leave on a backlog item. Rows are
//! immutable; a new version inserts a row and points the one it replaces at it with `superseded_by`. The files under
//! `notes/` that carry a report are exports of these rows (`output_exports` keeps the hash last written to each path).

use headwork_core::Actor;
use headwork_core::backlog::{MAX_OUTPUT_TITLE, OutputDraft, OutputKind, check_output};
use headwork_core::config::REVIEW_KIND;
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};
use serde::Serialize;

use crate::queries::insert_event;
use crate::{NOW, Store, StoreError};

/// The event of an output stored on an item (`item`, `output`, `kind`, `title`, `supersedes`).
pub const EVENT_OUTPUT_ADDED: &str = "item-output-added";

/// The event of a Markdown or text file a task's session wrote in its scratchpad (`path`).
pub const EVENT_SCRATCH_TEXT: &str = "scratch-text";

/// An output about to be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutput<'a> {
    /// The item it belongs to.
    pub item_id: i64,
    /// The task that made it, when a task did.
    pub task_id: Option<i64>,
    /// Its kind.
    pub kind: OutputKind,
    /// Its one-line title.
    pub title: &'a str,
    /// Its body, empty when it only points somewhere.
    pub body: &'a str,
    /// The URL it points at.
    pub url: Option<&'a str>,
    /// The file it points at, or the file its body is exported to.
    pub path: Option<&'a str>,
    /// Free facts, a JSON object.
    pub meta: Option<&'a serde_json::Value>,
    /// Who stored it: a task name or `user`.
    pub created_by: &'a str,
}

/// The items a task works on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskItems {
    /// The items linked to it now.
    pub live: Vec<i64>,
    /// The items it was linked to before and is not now.
    pub past: Vec<i64>,
}

impl TaskItems {
    /// The one item the task works on: the one linked now, else, with none linked now, the one it was linked to; `None`
    /// when there is none or several.
    #[must_use]
    pub const fn single(&self) -> Option<i64> {
        match (self.live.as_slice(), self.past.as_slice()) {
            ([id], _) | ([], [id]) => Some(*id),
            _ => None,
        }
    }

    /// Whether `id` is one of them.
    #[must_use]
    pub fn contains(&self, id: i64) -> bool {
        self.live.contains(&id) || self.past.contains(&id)
    }
}

/// One stored output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemOutput {
    /// Its id.
    pub id: i64,
    /// The item it belongs to.
    pub item_id: i64,
    /// The id of the task that made it.
    pub task_id: Option<i64>,
    /// That task's name.
    pub task: Option<String>,
    /// Its kind word.
    pub kind: String,
    /// Its title.
    pub title: String,
    /// Its body.
    pub body: String,
    /// The URL it points at.
    pub url: Option<String>,
    /// The file it points at.
    pub path: Option<String>,
    /// Its facts, a JSON object.
    pub meta: serde_json::Value,
    /// Who stored it.
    pub created_by: String,
    /// When.
    pub created_at: String,
    /// The output that replaced it.
    pub superseded_by: Option<i64>,
    /// For a preview or render that points at a file: whether the file is gone. Filled in by the readers that look at the
    /// disk; the store never does, and a stored row carries `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<bool>,
}

/// The outputs of one item: the current ones, the replaced ones, and for an epic its children's current ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ItemOutputs {
    /// The outputs not replaced, newest first.
    pub current: Vec<ItemOutput>,
    /// The replaced outputs, newest first.
    pub history: Vec<ItemOutput>,
    /// For an epic, its children's current outputs, newest first.
    pub children: Vec<ItemOutput>,
}

impl ItemOutputs {
    /// Every output in it: the current ones, the replaced ones and the children's, for filling in what only the disk knows.
    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut ItemOutput> {
        self.current
            .iter_mut()
            .chain(self.history.iter_mut())
            .chain(self.children.iter_mut())
    }

    /// The newest current output of `kind`.
    #[must_use]
    pub fn newest(&self, kind: OutputKind) -> Option<&ItemOutput> {
        self.current
            .iter()
            .find(|output| output.kind == kind.as_str())
    }
}

const COLUMNS: &str =
    "o.id, o.item_id, o.task_id, k.project, k.slug, o.kind, o.title, o.body, o.url, o.path, o.meta,
     o.created_by, o.created_at, o.superseded_by";

fn output_row(row: &Row<'_>) -> rusqlite::Result<(ItemOutput, String)> {
    let project: Option<String> = row.get(3)?;
    let slug: Option<String> = row.get(4)?;
    Ok((
        ItemOutput {
            id: row.get(0)?,
            item_id: row.get(1)?,
            task_id: row.get(2)?,
            task: project
                .zip(slug)
                .map(|(project, slug)| format!("{project}-{slug}")),
            kind: row.get(5)?,
            title: row.get(6)?,
            body: row.get(7)?,
            url: row.get(8)?,
            path: row.get(9)?,
            meta: serde_json::Value::Null,
            created_by: row.get(11)?,
            created_at: row.get(12)?,
            superseded_by: row.get(13)?,
            missing: None,
        },
        row.get(10)?,
    ))
}

fn outputs_where(
    conn: &Connection,
    filter: &str,
    value: impl ToSql,
) -> Result<Vec<ItemOutput>, StoreError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM item_outputs o LEFT JOIN tasks k ON k.id = o.task_id WHERE {filter} ORDER BY o.id DESC"
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params![value], output_row)?;
    rows.map(|row| {
        let (mut output, meta) = row?;
        output.meta = serde_json::from_str(&meta)?;
        Ok(output)
    })
    .collect()
}

fn require_item(conn: &Connection, id: i64) -> Result<(), StoreError> {
    conn.query_row(
        "SELECT 1 FROM backlog_items WHERE id = ?1",
        params![id],
        |_| Ok(()),
    )
    .optional()?
    .ok_or(StoreError::UnknownBacklogItem(id))
}

pub(crate) fn outputs_of(conn: &Connection, item_id: i64) -> Result<ItemOutputs, StoreError> {
    let (current, history) = outputs_where(conn, "o.item_id = ?1", item_id)?
        .into_iter()
        .partition(|output| output.superseded_by.is_none());
    let children = outputs_where(
        conn,
        "o.superseded_by IS NULL AND o.item_id IN (SELECT id FROM backlog_items WHERE parent_id = ?1)",
        item_id,
    )?;
    Ok(ItemOutputs {
        current,
        history,
        children,
    })
}

impl Store {
    /// Stores an output on its item and, in the same transaction, marks the current output it replaces: the one of the
    /// same item and kind with the same `path` when the new one has a path, else the same title; the writing task's own
    /// comes first, and a review task replaces no other than its own. Logs [`EVENT_OUTPUT_ADDED`].
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] for an unknown item, [`StoreError::OutputRefused`] when the draft
    /// breaks [`check_output`], or a write error.
    pub fn add_output(
        &mut self,
        new: &NewOutput<'_>,
        actor: Actor,
    ) -> Result<ItemOutput, StoreError> {
        self.add_output_replacing(new, Replaces::ByKind, actor)
    }

    /// As [`Store::add_output`], with `replaces` saying which current output without a path the new one replaces.
    ///
    /// # Errors
    ///
    /// As [`Store::add_output`].
    pub fn add_output_replacing(
        &mut self,
        new: &NewOutput<'_>,
        replaces: Replaces,
        actor: Actor,
    ) -> Result<ItemOutput, StoreError> {
        let tx = self.conn.transaction()?;
        let output = add_output_with(&tx, new, replaces, actor)?;
        tx.commit()?;
        Ok(output)
    }

    /// The outputs of item `item_id`: current and replaced, and for an epic its children's current ones.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] for an unknown item, or a read error.
    pub fn item_outputs(&self, item_id: i64) -> Result<ItemOutputs, StoreError> {
        require_item(&self.conn, item_id)?;
        outputs_of(&self.conn, item_id)
    }

    /// Whether the task stored an output with a file path within the last `seconds`: the file a session without
    /// `SendUserFile` shows the user.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn path_output_within(
        &self,
        task: crate::TaskId,
        seconds: u32,
    ) -> Result<bool, StoreError> {
        let since = format!("-{seconds} seconds");
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM item_outputs WHERE task_id = ?1 AND path IS NOT NULL
                 AND created_at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?2))",
            params![task.0, since],
            |row| row.get(0),
        )?)
    }

    /// One output by id.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownOutput`] when there is none, or a read error.
    pub fn output(&self, id: i64) -> Result<ItemOutput, StoreError> {
        output_by_id(&self.conn, id)
    }

    /// The items task `task_id` works on: those linked to it now, then the others `item_tasks` links it to, each by id.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_items(&self, task_id: i64) -> Result<TaskItems, StoreError> {
        task_items_in(&self.conn, task_id)
    }

    /// Every link of a task to an item as `(item id, task id)`, oldest link first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn task_item_links(&self) -> Result<Vec<(i64, i64)>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT item_id, task_id FROM item_tasks ORDER BY linked_at, item_id, task_id",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }

    /// The path of the newest file session `session` sent with `SendUserFile` within the last `seconds`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn latest_sent_path(
        &self,
        session: &str,
        seconds: u32,
    ) -> Result<Option<String>, StoreError> {
        let since = format!("-{seconds} seconds");
        Ok(self
            .conn
            .query_row(
                "SELECT json_extract(data, '$.paths[0]') FROM events
                 WHERE session_id = ?1 AND type = ?2 AND json_extract(data, '$.tool') = 'SendUserFile'
                   AND json_extract(data, '$.paths[0]') IS NOT NULL
                   AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?3)
                 ORDER BY id DESC LIMIT 1",
                params![session, crate::EVENT_TOOL, since],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Records that task `task` wrote the scratchpad text file `path` in session `session`, once per session and path;
    /// only the path is kept.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn record_scratch_text(
        &self,
        actor: Actor,
        task: crate::TaskId,
        session: &str,
        path: &str,
    ) -> Result<(), StoreError> {
        let known: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND type = ?2 AND task_id = ?3
                 AND json_extract(data, '$.path') = ?4)",
            params![session, EVENT_SCRATCH_TEXT, task.0, path],
            |row| row.get(0),
        )?;
        if !known {
            self.append_event(
                actor,
                Some(task),
                Some(session),
                EVENT_SCRATCH_TEXT,
                &serde_json::json!({ "path": path }),
            )?;
        }
        Ok(())
    }

    /// The scratchpad text files task `task` wrote, in any of its sessions, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn scratch_texts(&self, task: crate::TaskId) -> Result<Vec<String>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT json_extract(data, '$.path') FROM events
                 WHERE task_id = ?1 AND type = ?2 ORDER BY id",
            )?
            .query_map(params![task.0, EVENT_SCRATCH_TEXT], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// The current outputs of any item whose path is `path`, newest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn current_outputs_at(&self, path: &str) -> Result<Vec<ItemOutput>, StoreError> {
        outputs_where(&self.conn, "o.superseded_by IS NULL AND o.path = ?1", path)
    }

    /// The output headwork last wrote to the export file `path`, when it wrote one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_exported_output(&self, path: &str) -> Result<Option<ItemOutput>, StoreError> {
        Ok(outputs_where(
            &self.conn,
            "o.id = (SELECT output_id FROM output_exports WHERE path = ?1)",
            path,
        )?
        .into_iter()
        .next())
    }

    /// The hash headwork last wrote to the export file `path`, when it wrote one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn output_export_hash(&self, path: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT sha256 FROM output_exports WHERE path = ?1",
                params![path],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Records that output `output_id` was written to `path` with content hash `sha256`.
    ///
    /// # Errors
    ///
    /// Returns a write error.
    pub fn record_output_export(
        &self,
        path: &str,
        output_id: i64,
        sha256: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            &format!(
                "INSERT INTO output_exports (path, output_id, sha256, written_at) VALUES (?1, ?2, ?3, {NOW})
                 ON CONFLICT (path) DO UPDATE SET output_id = excluded.output_id, sha256 = excluded.sha256,
                 written_at = excluded.written_at"
            ),
            params![path, output_id, sha256],
        )?;
        Ok(())
    }
}

fn output_by_id(conn: &Connection, id: i64) -> Result<ItemOutput, StoreError> {
    outputs_where(conn, "o.id = ?1", id)?
        .into_iter()
        .next()
        .ok_or(StoreError::UnknownOutput(id))
}

/// How a new output without a path replaces an older one of its item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Replaces {
    /// As its kind says: the current one of the same kind and title, except a `decision` or a `review_summary`, logs of
    /// what happened, which never replace one.
    #[default]
    ByKind,
    /// The current one of the same kind and title, whatever the kind: a rendering its caller rebuilds, such as an
    /// analyzer's grill answers.
    SameTitle,
    /// As [`Replaces::ByKind`], but only the writing task's own: a note a child's task leaves on its epic.
    Own,
}

/// Whether an output of `kind` without a path replaces an earlier one of the same title under `replaces`.
const fn supersedes_by_title(kind: OutputKind, replaces: Replaces) -> bool {
    match replaces {
        Replaces::SameTitle => true,
        Replaces::ByKind | Replaces::Own => {
            !matches!(kind, OutputKind::Decision | OutputKind::ReviewSummary)
        }
    }
}

fn is_review_task(conn: &Connection, task_id: Option<i64>) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM tasks WHERE id = ?1 AND kind = ?2)",
        params![task_id, REVIEW_KIND],
        |row| row.get(0),
    )?)
}

pub(crate) fn add_output_in(
    tx: &Connection,
    new: &NewOutput<'_>,
    actor: Actor,
) -> Result<ItemOutput, StoreError> {
    add_output_with(tx, new, Replaces::ByKind, actor)
}

pub(crate) fn add_output_with(
    tx: &Connection,
    new: &NewOutput<'_>,
    rule: Replaces,
    actor: Actor,
) -> Result<ItemOutput, StoreError> {
    let meta_is_object = new.meta.is_none_or(serde_json::Value::is_object);
    check_output(&OutputDraft {
        title: new.title,
        body: new.body,
        path: new.path,
        url: new.url,
        meta_is_object,
    })
    .map_err(StoreError::OutputRefused)?;
    let meta = new
        .meta
        .map_or_else(|| "{}".to_owned(), ToString::to_string);
    let path = new.path.map(str::trim).filter(|path| !path.is_empty());
    let url = new.url.map(str::trim).filter(|url| !url.is_empty());
    let title = new.title.trim();
    require_item(tx, new.item_id)?;
    let own_only = rule == Replaces::Own || is_review_task(tx, new.task_id)?;
    let replaced: Option<i64> = match path {
        None if !supersedes_by_title(new.kind, rule) => None,
        _ => tx
            .query_row(
                "SELECT id FROM item_outputs
                 WHERE item_id = ?1 AND kind = ?2 AND superseded_by IS NULL
                   AND CASE WHEN ?3 IS NULL THEN path IS NULL AND title = ?4 ELSE path = ?3 END
                   AND (NOT ?6 OR task_id IS ?5)
                 ORDER BY task_id IS ?5 DESC, id DESC LIMIT 1",
                params![
                    new.item_id,
                    new.kind.as_str(),
                    path,
                    title,
                    new.task_id,
                    own_only
                ],
                |row| row.get(0),
            )
            .optional()?,
    };
    tx.execute(
        &format!(
            "INSERT INTO item_outputs (item_id, task_id, kind, title, body, url, path, meta, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, {NOW})"
        ),
        params![new.item_id, new.task_id, new.kind.as_str(), title, new.body, url, path, meta, new.created_by],
    )?;
    let id = tx.last_insert_rowid();
    if let Some(old) = replaced {
        tx.execute(
            "UPDATE item_outputs SET superseded_by = ?1 WHERE id = ?2",
            params![id, old],
        )?;
    }
    insert_event(
        tx,
        actor,
        None,
        None,
        EVENT_OUTPUT_ADDED,
        &serde_json::json!({
            "item": new.item_id,
            "output": id,
            "kind": new.kind.as_str(),
            "title": title,
            "task": new.task_id,
            "supersedes": replaced,
        }),
    )?;
    let output = output_by_id(tx, id)?;
    Ok(output)
}

pub(crate) fn task_items_in(conn: &Connection, task_id: i64) -> Result<TaskItems, StoreError> {
    let ids = |sql: &str| -> Result<Vec<i64>, StoreError> {
        Ok(conn
            .prepare(sql)?
            .query_map(params![task_id], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    };
    let live = ids("SELECT id FROM backlog_items WHERE task_id = ?1 ORDER BY id")?;
    let past = ids("SELECT item_id FROM item_tasks WHERE task_id = ?1
         AND item_id NOT IN (SELECT id FROM backlog_items WHERE task_id = ?1) ORDER BY item_id")?;
    Ok(TaskItems { live, past })
}

/// The decision an answered ask leaves on the item its task works on: the question, its options, the chosen answer, the
/// channel that answered and when, in `meta`. Nothing for permission and tool asks, for a task linked to no single item,
/// or for an ask that already has its row.
pub(crate) fn record_decision(
    tx: &Connection,
    ask: i64,
    actor: Actor,
) -> Result<Option<ItemOutput>, StoreError> {
    type RawAsk = (
        Option<i64>,
        Option<String>,
        String,
        Option<String>,
        String,
        String,
        Option<String>,
        Option<String>,
    );
    let raw: RawAsk = tx.query_row(
        "SELECT task_id, session_id, kind, topic, question, options, answer, answered_at FROM asks WHERE id = ?1",
        params![ask],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        },
    )?;
    let (Some(task), session, kind, topic, question, options, Some(answer), answered_at) = raw
    else {
        return Ok(None);
    };
    if !matches!(kind.as_str(), "question" | "review") || answer.starts_with("headwork:") {
        return Ok(None);
    }
    let Some(item) = task_items_in(tx, task)?.single() else {
        return Ok(None);
    };
    let stored: Option<i64> = tx
        .query_row(
            "SELECT max(id) FROM item_outputs WHERE item_id = ?1 AND kind = 'decision' AND json_extract(meta, '$.ask') = ?2",
            params![item, ask],
            |row| row.get(0),
        )?;
    if stored.is_some() {
        return Ok(None);
    }
    let facts = DecisionFacts {
        ask,
        kind: &kind,
        topic: topic.as_deref(),
        question: &question,
        options: &options,
        answer: &answer,
        answered_at: answered_at.as_deref(),
        channel: if session.is_some() {
            "dialog"
        } else {
            actor.as_str()
        },
    };
    let (title, body, meta) = facts.render();
    let created_by = actor.as_str();
    add_output_in(
        tx,
        &NewOutput {
            item_id: item,
            task_id: Some(task),
            kind: OutputKind::Decision,
            title: &title,
            body: &body,
            url: None,
            path: None,
            meta: Some(&meta),
            created_by,
        },
        actor,
    )
    .map(Some)
}

struct DecisionFacts<'a> {
    ask: i64,
    kind: &'a str,
    topic: Option<&'a str>,
    question: &'a str,
    options: &'a str,
    answer: &'a str,
    answered_at: Option<&'a str>,
    channel: &'a str,
}

impl DecisionFacts<'_> {
    fn render(&self) -> (String, String, serde_json::Value) {
        let options: serde_json::Value =
            serde_json::from_str(self.options).unwrap_or(serde_json::Value::Null);
        let listed = options
            .as_array()
            .map(|all| {
                all.iter()
                    .map(|option| {
                        format!(
                            "- {}",
                            option
                                .as_str()
                                .map_or_else(|| option.to_string(), str::to_owned)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let title: String = self
            .question
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(MAX_OUTPUT_TITLE)
            .collect();
        let title = if title.is_empty() {
            format!("Ask {}", self.ask)
        } else {
            title
        };
        let meta = serde_json::json!({
            "ask": self.ask,
            "kind": self.kind,
            "topic": self.topic,
            "options": options,
            "answer": self.answer,
            "channel": self.channel,
            "answered_at": self.answered_at,
        });
        let body = format!(
            "{}\n\nOptions:\n{listed}\n\nAnswer: {}",
            self.question, self.answer
        );
        (title, body, meta)
    }
}
