//! The queue order.

use headwork_core::{Actor, QueueEntry, QueueKey, queue_order};
use rusqlite::params;

use crate::queries::{insert_event, load_task};
use crate::records::TaskId;
use crate::{Store, StoreError};

impl Store {
    /// The queued tasks, in queue order: ranked ones first by rank, then the rest oldest first; a part waits at its
    /// lead's place, right behind the lead, ahead of tasks queued after the lead ([`queue_order`]).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn queued(&self) -> Result<Vec<TaskId>, StoreError> {
        let entries = self
            .conn
            .prepare(
                "SELECT t.id, t.queue_rank, t.queued_at, l.id, l.queue_rank, l.queued_at
                 FROM tasks t LEFT JOIN tasks l ON l.id = t.parent_id WHERE t.state = 'queued'",
            )?
            .query_map([], |row| {
                let id = TaskId(row.get(0)?);
                let lead = row.get::<_, Option<i64>>(3)?.map(TaskId);
                Ok(QueueEntry {
                    id,
                    key: QueueKey {
                        rank: row.get(1)?,
                        queued_at: row.get(2)?,
                        id,
                    },
                    lead: match lead {
                        Some(lead) => Some(QueueKey {
                            rank: row.get(4)?,
                            queued_at: row.get(5)?,
                            id: lead,
                        }),
                        None => None,
                    },
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(queue_order(entries))
    }

    /// The tasks in one state, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn tasks_in(&self, state: headwork_core::TaskState) -> Result<Vec<TaskId>, StoreError> {
        Ok(self
            .conn
            .prepare("SELECT id FROM tasks WHERE state = ?1 ORDER BY id")?
            .query_map(params![state.as_str()], |row| row.get(0).map(TaskId))?
            .collect::<Result<_, _>>()?)
    }

    /// Puts these queued tasks first, in this order; the other queued tasks follow, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotQueued`] when one of them is not queued, or a write error.
    pub fn set_queue_order(&mut self, order: &[TaskId], actor: Actor) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for id in order {
            let task = load_task(&tx, *id)?;
            if task.state != headwork_core::TaskState::Queued {
                return Err(StoreError::NotQueued(task.name.to_string()));
            }
        }
        tx.execute(
            "UPDATE tasks SET queue_rank = NULL WHERE state = 'queued'",
            [],
        )?;
        for (rank, id) in (1_i64..).zip(order) {
            tx.execute(
                "UPDATE tasks SET queue_rank = ?1 WHERE id = ?2",
                params![rank, id.0],
            )?;
        }
        let ids: Vec<i64> = order.iter().map(|id| id.0).collect();
        insert_event(
            &tx,
            actor,
            None,
            None,
            "queue-ordered",
            &serde_json::json!({ "order": ids }),
        )?;
        tx.commit()?;
        Ok(())
    }
}
