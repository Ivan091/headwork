//! What the MCP tools write: child reports and the pull requests of a task.

use headwork_core::Actor;
use rusqlite::params;

use crate::queries::insert_event;
use crate::records::TaskId;
use crate::{NOW, Store, StoreError};

/// The event a `report` call records.
pub const EVENT_REPORT: &str = "report";

/// A pull request a report names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPr {
    /// `owner/name`.
    pub repo: String,
    /// The pull request number.
    pub number: i64,
    /// The URL.
    pub url: String,
}

/// A pull request recorded for a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedPr {
    /// `owner/name`.
    pub repo: String,
    /// The pull request number.
    pub number: i64,
    /// The URL.
    pub url: String,
    /// `open`, `merged` or `closed`, as last seen.
    pub state: String,
    /// How its checks stood when last checked; none before the tick first looked.
    pub checks_state: Option<headwork_core::ChecksState>,
    /// Whether it merged cleanly when last checked; none before the tick first looked.
    pub mergeable: Option<headwork_core::Mergeable>,
}

impl Store {
    /// Records a report: an event, the task's last report, and the pull request it names.
    ///
    /// A pull request already recorded for the task keeps the state last seen: a report never takes a merged one back
    /// to `open`. A pull request another task recorded gets a row of this task's own.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_report(
        &mut self,
        task: TaskId,
        session: &str,
        status: &str,
        summary: &str,
        links: &[String],
        pr: Option<&NewPr>,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            &format!("UPDATE tasks SET last_report = ?1, updated_at = {NOW} WHERE id = ?2"),
            params![summary, task.0],
        )?;
        if let Some(pr) = pr {
            tx.execute(
                "INSERT INTO prs (task_id, repo, number, url, state) VALUES (?1, ?2, ?3, ?4, 'open')
                 ON CONFLICT (task_id, url) DO UPDATE SET repo = excluded.repo, number = excluded.number",
                params![task.0, pr.repo, pr.number, pr.url],
            )?;
        }
        let data = serde_json::json!({
            "status": status, "summary": summary, "links": links, "pr": pr.map(|pr| pr.url.clone()),
        });
        insert_event(
            &tx,
            Actor::Worker,
            Some(task),
            Some(session),
            EVENT_REPORT,
            &data,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every pull request recorded for the task, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn recorded_prs(&self, task: TaskId) -> Result<Vec<RecordedPr>, StoreError> {
        let mut statement = self
            .conn
            .prepare("SELECT repo, number, url, state, checks_state, mergeable FROM prs WHERE task_id = ?1 ORDER BY id")?;
        let rows = statement.query_map(params![task.0], |row| {
            Ok(RecordedPr {
                repo: row.get(0)?,
                number: row.get(1)?,
                url: row.get(2)?,
                state: row.get(3)?,
                checks_state: row
                    .get::<_, Option<String>>(4)?
                    .and_then(|text| text.parse().ok()),
                mergeable: row
                    .get::<_, Option<String>>(5)?
                    .and_then(|text| text.parse().ok()),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
