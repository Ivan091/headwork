//! The `headwork wait` commands a task has running, kept in the event log: no table, so no migration.

use headwork_core::Actor;
use headwork_core::process::{ProcessIdentity, RecordedPid};
use headwork_core::wait::{PrRef, WaitedOn};
use rusqlite::params;

use crate::records::TaskId;
use crate::{Store, StoreError};

/// The event a `headwork wait` appends when it starts.
pub const EVENT_WAIT_STARTED: &str = "wait-started";
/// The event a `headwork wait` appends when it ends, whatever the exit code.
pub const EVENT_WAIT_ENDED: &str = "wait-ended";

/// A `headwork wait` that started and never recorded an end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveWait {
    /// Its process.
    pub pid: RecordedPid,
    /// What it waits on; `None` for a record that does not say.
    pub waits_on: Option<WaitedOn>,
}

const fn target_parts(target: &WaitedOn) -> (&'static str, Option<i64>, Option<&str>) {
    match target {
        WaitedOn::Pr(PrRef::Number(number)) => ("pr", Some(*number), None),
        WaitedOn::Pr(PrRef::Url(url)) => ("pr", None, Some(url.as_str())),
        WaitedOn::Review(id) => ("review", Some(*id), None),
        WaitedOn::Job(id) => ("job", Some(*id), None),
        WaitedOn::Task => ("task", None, None),
    }
}

fn target_of(kind: Option<&str>, number: Option<i64>, url: Option<String>) -> Option<WaitedOn> {
    match (kind?, number, url) {
        ("pr", _, Some(url)) => Some(WaitedOn::Pr(PrRef::Url(url))),
        ("pr", Some(number), None) => Some(WaitedOn::Pr(PrRef::Number(number))),
        ("review", Some(id), _) => Some(WaitedOn::Review(id)),
        ("job", Some(id), _) => Some(WaitedOn::Job(id)),
        ("task", _, _) => Some(WaitedOn::Task),
        _ => None,
    }
}

impl Store {
    /// Records that a `headwork wait` of the task started: its pid, its identity (image and start time), the target it
    /// waits on in structured form and the arguments as the command line spells them.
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
        target: &WaitedOn,
        args: &str,
    ) -> Result<(), StoreError> {
        let (kind, number, url) = target_parts(target);
        self.append_event(
            Actor::Worker,
            Some(task),
            session,
            EVENT_WAIT_STARTED,
            &serde_json::json!({
                "pid": pid, "identity": identity, "target": args,
                "kind": kind, "number": number, "url": url,
            }),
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
    pub fn live_wait_records(&self, task: TaskId) -> Result<Vec<LiveWait>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT json_extract(s.data, '$.pid'), json_extract(s.data, '$.identity.image'),
                    json_extract(s.data, '$.identity.started'), json_extract(s.data, '$.kind'),
                    json_extract(s.data, '$.number'), json_extract(s.data, '$.url')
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
                let kind: Option<String> = row.get(3)?;
                let number: Option<i64> = row.get(4)?;
                let url: Option<String> = row.get(5)?;
                Ok(pid.map(|pid| LiveWait {
                    pid: RecordedPid {
                        pid,
                        identity: image
                            .zip(started.and_then(|started| u64::try_from(started).ok()))
                            .map(|(image, started)| ProcessIdentity { image, started }),
                        recorded_at: None,
                    },
                    waits_on: target_of(kind.as_deref(), number, url),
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
