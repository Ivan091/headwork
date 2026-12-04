//! The read model of the release notes: which backlog items the merged pull requests of a release delivered.

use rusqlite::params;
use serde::Serialize;

use crate::{Store, StoreError};

/// A done backlog item that a merged pull request delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeliveredItem {
    /// The number of the pull request.
    pub pr: i64,
    /// The item's id.
    pub id: i64,
    /// The item's title; its text when no title is stored.
    pub title: String,
    /// The title of the epic the item belongs to, when it belongs to one.
    pub epic: Option<String>,
    /// The section of the backlog the item sits in.
    pub section: Option<String>,
}

impl Store {
    /// The done items that the merged pull requests numbered `numbers` in `repo` delivered, through the tasks that worked
    /// on the items (analyzers and reviewers excluded). A pull request that delivered several items appears once per
    /// item; one that no item links to does not appear. `repo` is matched without regard to case; an empty `repo`
    /// matches every repository.
    ///
    /// # Errors
    ///
    /// Returns the read error.
    pub fn delivered_items(
        &self,
        repo: &str,
        numbers: &[i64],
    ) -> Result<Vec<DeliveredItem>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT DISTINCT p.number, i.id, COALESCE(NULLIF(i.title, ''), i.text), e.title, e.text, i.section
             FROM prs p
             JOIN item_tasks t ON t.task_id = p.task_id AND t.role IN ('worker', 'respawn', 'replan')
             JOIN backlog_items i ON i.id = t.item_id AND i.status = 'done' AND i.kind = 'item'
             LEFT JOIN backlog_items e ON e.id = i.parent_id
             WHERE p.state = 'merged' AND p.number = ?1 AND (?2 = '' OR lower(p.repo) = lower(?2))
             ORDER BY i.id",
        )?;
        let mut delivered = Vec::new();
        for number in numbers {
            let rows = statement.query_map(params![number, repo], |row| {
                let epic_title: Option<String> = row.get(3)?;
                let epic_text: Option<String> = row.get(4)?;
                Ok(DeliveredItem {
                    pr: row.get(0)?,
                    id: row.get(1)?,
                    title: row.get(2)?,
                    epic: epic_title.filter(|title| !title.is_empty()).or(epic_text),
                    section: row.get(5)?,
                })
            })?;
            for row in rows {
                delivered.push(row?);
            }
        }
        Ok(delivered)
    }
}
