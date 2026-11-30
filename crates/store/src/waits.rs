//! The `headwork wait` commands a task has running, kept in the event log: no table, so no migration.

use headwork_core::Actor;
use headwork_core::process::{ProcessIdentity, RecordedPid};
use rusqlite::params;

use crate::records::TaskId;
use crate::{Store, StoreError};

/// The event a `headwork wait` appends when it starts.
pub const EVENT_WAIT_STARTED: &str = "wait-started";
/// The event a `headwork wait` appends when it ends, whatever the exit code.
pub const EVENT_WAIT_ENDED: &str = "wait-ended";

impl Store {
    /// Records that a `headwork wait` of the task started: its pid, its identity (image and start time) and the target
    /// it waits on, as the command line spells it.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn wait_started(
        &self,
        task: TaskId,
        session: Option<&str>,
        pid: u32,
        identity: Option<&ProcessIdentity>,
        target: &str,
    ) -> Result<(), StoreError> {
        self.append_event(
            Actor::Worker,
            Some(task),
            session,
            EVENT_WAIT_STARTED,
            &serde_json::json!({ "pid": pid, "identity": identity, "target": target }),
        )
    }

    /// Records that the `headwork wait` with this pid ended with this exit code.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn wait_ended(
        &self,
        task: TaskId,
        session: Option<&str>,
        pid: u32,
        code: u8,
    ) -> Result<(), StoreError> {
        self.append_event(
            Actor::Worker,
            Some(task),
            session,
            EVENT_WAIT_ENDED,
            &serde_json::json!({ "pid": pid, "code": code }),
        )
    }

    /// The `headwork wait` processes of the task that started and never recorded an end, oldest first. A wait that was
    /// killed leaves no end, so the caller judges each record by what runs under its pid now.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_wait_records(&self, task: TaskId) -> Result<Vec<RecordedPid>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT json_extract(s.data, '$.pid'), json_extract(s.data, '$.identity.image'),
                    json_extract(s.data, '$.identity.started')
             FROM events s
             WHERE s.task_id = ?1 AND s.type = ?2
               AND NOT EXISTS (
                   SELECT 1 FROM events e
                   WHERE e.task_id = ?1 AND e.type = ?3 AND e.id > s.id
                     AND json_extract(e.data, '$.pid') = json_extract(s.data, '$.pid'))
             ORDER BY s.id",
        )?;
        let rows = statement.query_map(
            params![task.0, EVENT_WAIT_STARTED, EVENT_WAIT_ENDED],
            |row| {
                let pid: Option<u32> = row.get(0)?;
                let image: Option<String> = row.get(1)?;
                let started: Option<i64> = row.get(2)?;
                Ok(pid.map(|pid| RecordedPid {
                    pid,
                    identity: image
                        .zip(started.and_then(|started| u64::try_from(started).ok()))
                        .map(|(image, started)| ProcessIdentity { image, started }),
                    recorded_at: None,
                }))
            },
        )?;
        Ok(rows
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect())
    }
}
