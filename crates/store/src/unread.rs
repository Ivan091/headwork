//! Unread results (`docs/backlog.md`, "Unread results"): the mark `backlog_items.results_read_at`, the query that lists the
//! done items whose result the user has not looked at, and the commands that mark a result read or unread.

use headwork_core::backlog::{
    BacklogItem, ItemKind, ItemStatus, OutputKind, ResultOutput, UnreadResult, unread_count,
    unread_items,
};
use headwork_core::digest::UnreadFact;
use headwork_core::{Actor, EXPLORE_KIND};
use rusqlite::{Connection, params};

use crate::queries::insert_event;
use crate::{BacklogFilter, NOW, Store, StoreError};

/// The event of a result marked read (`item`).
pub const EVENT_ITEM_READ: &str = "item-read";

/// The event of a result marked unread (`item`).
pub const EVENT_ITEM_UNREAD: &str = "item-unread";

fn result_outputs(conn: &Connection) -> Result<Vec<ResultOutput>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT o.item_id, o.kind, o.created_at, COALESCE(k.kind = ?1, 0), o.created_by = 'orchestrator'
         FROM item_outputs o LEFT JOIN tasks k ON k.id = o.task_id
         WHERE o.superseded_by IS NULL AND o.kind IN ('report', 'plan', 'decision')
           AND o.item_id IN (SELECT id FROM backlog_items WHERE status = 'done')",
    )?;
    let rows = statement.query_map(params![EXPLORE_KIND], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, bool>(3)?,
            row.get::<_, bool>(4)?,
        ))
    })?;
    let mut outputs = Vec::new();
    for row in rows {
        let (item, kind, created_at, by_explore_task, by_orchestrator) = row?;
        outputs.push(ResultOutput {
            item,
            kind: kind.parse::<OutputKind>()?,
            created_at,
            by_explore_task,
            by_orchestrator,
        });
    }
    Ok(outputs)
}

/// Marks `item` read because the user answered `ask`, at the answer time or the decision's own time when that is later (the
/// rule is strict `created_at > results_read_at`); logs [`EVENT_ITEM_READ`] with `by: "ask"`.
pub(crate) fn mark_read_by_answer(
    conn: &Connection,
    item: i64,
    decision_at: &str,
    ask: i64,
    actor: Actor,
) -> Result<(), StoreError> {
    conn.execute(
        &format!(
            "UPDATE backlog_items SET results_read_at = max({NOW}, ?2), updated_at = {NOW} WHERE id = ?1"
        ),
        params![item, decision_at],
    )?;
    insert_event(
        conn,
        actor,
        None,
        None,
        EVENT_ITEM_READ,
        &serde_json::json!({ "item": item, "by": "ask", "ask": ask }),
    )
}

impl Store {
    /// The done items whose result waits unread, ordered by item id, each with its newest unread result.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn unread_results(&self) -> Result<Vec<UnreadResult>, StoreError> {
        let items = self.backlog_items(&BacklogFilter {
            statuses: vec![ItemStatus::Done],
            ..BacklogFilter::default()
        })?;
        Ok(unread_items(&items, &result_outputs(&self.conn)?))
    }

    /// How many unread results `id` stands for: its own, and for an epic its children's too.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] for an unknown item, or a read error.
    pub fn unread_count_of(&self, id: i64) -> Result<usize, StoreError> {
        let item = self.backlog_item(id)?;
        let items = self.backlog_items(&BacklogFilter::default())?;
        Ok(unread_count(&item, &items, &self.unread_results()?))
    }

    /// The unread results as the digest's facts, with their title and age.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn digest_unread(&self) -> Result<Vec<UnreadFact>, StoreError> {
        let mut facts = Vec::new();
        for result in self.unread_results()? {
            let item = self.backlog_item(result.item)?;
            let age: i64 = self.conn.query_row(
                "SELECT CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', ?1) AS INTEGER)",
                params![result.created_at],
                |row| row.get(0),
            )?;
            facts.push(UnreadFact {
                item: result.item,
                title: item.title,
                kind: result.kind,
                age_s: u64::try_from(age).unwrap_or(0),
            });
        }
        Ok(facts)
    }

    /// Marks the result of `id` read, and for an epic its children's too; returns the items whose mark changed. Logs
    /// [`EVENT_ITEM_READ`] for each.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] for an unknown item, or a write error.
    pub fn mark_results_read(&mut self, id: i64, actor: Actor) -> Result<Vec<i64>, StoreError> {
        let item = self.backlog_item(id)?;
        let mut targets = vec![id];
        if item.kind == ItemKind::Epic {
            targets.extend(self.child_ids(id)?);
        }
        self.mark_read_items(&targets, actor)
    }

    /// Marks every unread result read; returns the items. Logs [`EVENT_ITEM_READ`] for each.
    ///
    /// # Errors
    ///
    /// Returns a read or write error.
    pub fn mark_all_results_read(&mut self, actor: Actor) -> Result<Vec<i64>, StoreError> {
        let targets: Vec<i64> = self
            .unread_results()?
            .into_iter()
            .map(|result| result.item)
            .collect();
        self.mark_read_items(&targets, actor)
    }

    /// Marks the result of `id` unread: the item stands unread again while it holds a qualifying result. Logs
    /// [`EVENT_ITEM_UNREAD`].
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] for an unknown item, or a write error.
    pub fn mark_results_unread(
        &mut self,
        id: i64,
        actor: Actor,
    ) -> Result<BacklogItem, StoreError> {
        self.backlog_item(id)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            &format!(
                "UPDATE backlog_items SET results_read_at = NULL, updated_at = {NOW} WHERE id = ?1"
            ),
            params![id],
        )?;
        insert_event(
            &tx,
            actor,
            None,
            None,
            EVENT_ITEM_UNREAD,
            &serde_json::json!({ "item": id }),
        )?;
        tx.commit()?;
        self.backlog_item(id)
    }

    fn child_ids(&self, epic: i64) -> Result<Vec<i64>, StoreError> {
        let mut statement = self
            .conn
            .prepare("SELECT id FROM backlog_items WHERE parent_id = ?1 ORDER BY id")?;
        let rows = statement.query_map(params![epic], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn mark_read_items(&mut self, ids: &[i64], actor: Actor) -> Result<Vec<i64>, StoreError> {
        let tx = self.conn.transaction()?;
        for id in ids {
            tx.execute(
                &format!("UPDATE backlog_items SET results_read_at = {NOW}, updated_at = {NOW} WHERE id = ?1"),
                params![id],
            )?;
            insert_event(
                &tx,
                actor,
                None,
                None,
                EVENT_ITEM_READ,
                &serde_json::json!({ "item": id }),
            )?;
        }
        tx.commit()?;
        Ok(ids.to_vec())
    }
}
