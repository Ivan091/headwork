//! Sessions as the launcher sees them, and task worktrees.

use std::path::Path;

use headwork_core::process::{ProcessIdentity, RecordedPid};
use headwork_core::test_guard::Spawned;
use headwork_core::{Actor, PermissionMode, PlaceKind, Role, SessionState};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

/// The event of a session whose recorded place a newer one took.
pub const EVENT_PLACE_TAKEN: &str = "session-place-taken";

/// A session that has not ended, with where it was last put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePlace {
    /// The name it is shown under.
    pub name: String,
    /// Its workspace.
    pub workspace: Option<String>,
    /// Its surface.
    pub surface: Option<String>,
}

/// Where the host put a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place<'a> {
    /// The workspace.
    pub workspace: &'a str,
    /// The surface.
    pub surface: &'a str,
    /// The pane holding the surface, when known.
    pub pane: Option<&'a str>,
    /// A pane of its own or a tab, when known.
    pub kind: Option<PlaceKind>,
}

use crate::park::{identity, identity_columns};
use crate::queries::insert_event;
use crate::records::{KeptWorktree, RemovalAttempts, SessionRow, TaskId, WorktreeRow};
use crate::{NOW, Store, StoreError, read_only};

const MADE_BY_TOOL: &str = "tool";
const MADE_BY_WORKER: &str = "worker";

const NEWEST_WORKTREE: &str =
    "(SELECT id FROM worktrees WHERE task_id = ?1 AND helper = 0 ORDER BY id DESC LIMIT 1)";

const SESSION_COLUMNS: &str = "id, state, rc_name, host_workspace, host_surface, launcher_pid, claude_pid, last_event_at, exit_code, \
                               host_pane, host_place, permission_mode, launcher_image, launcher_started, claude_image, \
                               claude_started, pids_at";

type RawSession = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<i64>,
    (Option<String>, Option<String>, Option<String>),
    (
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<i64>,
        Option<i64>,
    ),
);

const SESSION_WIDTH: usize = 17;

/// A process the launcher is or started, with the identity read right after: what
/// [`Store::session_launched_identified`] records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Launched<'a> {
    /// The process id.
    pub pid: u32,
    /// Its image and start time; absent when it could not be read.
    pub identity: Option<&'a ProcessIdentity>,
}

/// A live session's id, `claude` process and launcher process.
pub type LivePids = (String, Option<u32>, Option<u32>);

fn read_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSession> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        (row.get(9)?, row.get(10)?, row.get(11)?),
        (
            row.get(12)?,
            row.get(13)?,
            row.get(14)?,
            row.get(15)?,
            row.get(16)?,
        ),
    ))
}

fn seconds(value: Option<i64>) -> Result<Option<u64>, StoreError> {
    value
        .map(|n| u64::try_from(n).map_err(|_| StoreError::OutOfRange(n)))
        .transpose()
}

fn recorded_processes(conn: &Connection) -> Result<Vec<Spawned>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT launcher_pid, launcher_started FROM sessions
         UNION SELECT claude_pid, claude_started FROM sessions
         UNION SELECT pid, pid_started FROM jobs",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut found = Vec::new();
    for (id, started) in rows {
        if let (Some(pid), Some(started)) = (pid(id)?, seconds(started)?) {
            found.push(Spawned { pid, started });
        }
    }
    Ok(found)
}

/// A session that ended, as `reap` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedSession {
    /// Its Remote Control name: the shown name its task started with.
    pub name: String,
    /// The task it belongs to.
    pub task: Option<i64>,
    /// The launcher process.
    pub launcher_pid: Option<u32>,
    /// The `claude` process.
    pub claude_pid: Option<u32>,
    /// When the launcher started, as recorded with its pid.
    pub launcher_started: Option<u64>,
    /// When `claude` started, as recorded with its pid.
    pub claude_started: Option<u64>,
    /// When it started, in seconds since the unix epoch.
    pub started: Option<u64>,
    /// When it ended, in seconds since the unix epoch.
    pub ended: Option<u64>,
    /// Its last recorded event, in seconds since the unix epoch.
    pub last_seen: Option<u64>,
    /// The worktree folders of its task, the task's own and its helpers'; none for a main-only task.
    pub folders: Vec<String>,
}

fn pid(value: Option<i64>) -> Result<Option<u32>, StoreError> {
    value
        .map(|n| u32::try_from(n).map_err(|_| StoreError::OutOfRange(n)))
        .transpose()
}

fn into_row(raw: RawSession) -> Result<SessionRow, StoreError> {
    let (
        id,
        state,
        rc_name,
        host_workspace,
        host_surface,
        launcher,
        claude,
        last_event_at,
        exit,
        (host_pane, host_place, permission_mode),
        (launcher_image, launcher_started, claude_image, claude_started, pids_at),
    ) = raw;
    Ok(SessionRow {
        id,
        state: state.parse()?,
        rc_name,
        host_workspace,
        host_surface,
        host_pane,
        host_place: host_place.map(|word| word.parse()).transpose()?,
        launcher_pid: pid(launcher)?,
        claude_pid: pid(claude)?,
        launcher_identity: identity(launcher_image, launcher_started)?,
        claude_identity: identity(claude_image, claude_started)?,
        pids_at: seconds(pids_at)?,
        last_event_at,
        exit_code: exit
            .map(|n| i32::try_from(n).map_err(|_| StoreError::OutOfRange(n)))
            .transpose()?,
        permission_mode: permission_mode.map(|word| word.parse()).transpose()?,
    })
}

impl Store {
    /// Records the permission mode a session is in; an event marks a change.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_session_mode(
        &mut self,
        id: &str,
        mode: PermissionMode,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE sessions SET permission_mode = ?1 WHERE id = ?2 AND permission_mode IS NOT ?1",
            params![mode.as_str(), id],
        )?;
        if changed > 0 {
            let task: Option<i64> = tx.query_row(
                "SELECT task_id FROM sessions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )?;
            insert_event(
                &tx,
                actor,
                task.map(TaskId),
                Some(id),
                "session-mode",
                &serde_json::json!({ "mode": mode.as_str() }),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A task's latest session.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn session_of(&self, task: TaskId) -> Result<Option<SessionRow>, StoreError> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {SESSION_COLUMNS} FROM sessions WHERE task_id = ?1 ORDER BY started_at DESC, rowid DESC
                     LIMIT 1"
                ),
                params![task.0],
                read_session,
            )
            .optional()?
            .map(into_row)
            .transpose()
    }

    /// Every session of a task, in any state, newest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn sessions_of_task(&self, task: TaskId) -> Result<Vec<SessionRow>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM sessions WHERE task_id = ?1
             ORDER BY started_at DESC, rowid DESC"
        ))?;
        let raws = statement
            .query_map(params![task.0], read_session)?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter().map(into_row).collect()
    }

    /// The session with this id and its task.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn session(&self, id: &str) -> Result<Option<(SessionRow, Option<TaskId>)>, StoreError> {
        let found: Option<(RawSession, Option<i64>)> = self
            .conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS}, task_id FROM sessions WHERE id = ?1"),
                params![id],
                |row| Ok((read_session(row)?, row.get(SESSION_WIDTH)?)),
            )
            .optional()?;
        found
            .map(|(raw, task)| Ok((into_row(raw)?, task.map(TaskId))))
            .transpose()
    }

    /// Every console session that has not ended, newest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_console_sessions(&self) -> Result<Vec<SessionRow>, StoreError> {
        self.live_sessions_of(Role::Console)
    }

    /// Every session of a task-less `role` that has not ended, newest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_sessions_of(&self, role: Role) -> Result<Vec<SessionRow>, StoreError> {
        self.sessions_of_where(role, "state IN ('starting', 'live')")
    }

    /// The console's newest session in any state.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_console_session(&self) -> Result<Option<SessionRow>, StoreError> {
        Ok(self
            .sessions_of_where(Role::Console, "1")?
            .into_iter()
            .next())
    }

    /// The newest console session that ended: the conversation `headwork console --continue` resumes.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_ended_console_session(&self) -> Result<Option<SessionRow>, StoreError> {
        self.last_ended_session_of(Role::Console)
    }

    /// The newest session of `role` that ended: the conversation a `--continue` resumes.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn last_ended_session_of(&self, role: Role) -> Result<Option<SessionRow>, StoreError> {
        Ok(self
            .sessions_of_where(role, "state IN ('ended', 'gone')")?
            .into_iter()
            .next())
    }

    fn sessions_of_where(&self, role: Role, filter: &str) -> Result<Vec<SessionRow>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM sessions WHERE role = ?1 AND {filter}
             ORDER BY started_at DESC, rowid DESC"
        ))?;
        let raws = statement
            .query_map(params![role.as_str()], read_session)?
            .collect::<Result<Vec<_>, _>>()?;
        raws.into_iter().map(into_row).collect()
    }

    /// The processes of every session that has not ended: `(session id, claude pid, launcher pid)`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_session_pids(&self) -> Result<Vec<LivePids>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, claude_pid, launcher_pid FROM sessions WHERE state IN ('starting', 'live') ORDER BY started_at",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(id, claude, launcher)| Ok((id, pid(claude)?, pid(launcher)?)))
            .collect()
    }

    /// Every process this store recorded with its start time: each session's launcher and `claude`, and each job's.
    ///
    /// A pid recorded without a start time is left out, since nothing tells its process from a later one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn recorded_processes(&self) -> Result<Vec<Spawned>, StoreError> {
        recorded_processes(&self.conn)
    }

    /// [`Store::recorded_processes`] of the store file at `path`, whatever its schema: a store about to be thrown away may be
    /// behind or ahead of this build.
    ///
    /// # Errors
    ///
    /// Returns a read error, also for a file that is no store.
    pub fn recorded_processes_at(path: &Path) -> Result<Vec<Spawned>, StoreError> {
        recorded_processes(&read_only(path)?)
    }

    /// The `claude` recorded for a task's latest session in the store file at `path`, whatever its schema, like
    /// [`Store::recorded_processes_at`]: the headwork that keeps the store may be an older or a newer one than this.
    ///
    /// # Errors
    ///
    /// Returns a read error, also for a file that is no store.
    pub fn task_claude_at(path: &Path, task: TaskId) -> Result<Option<RecordedPid>, StoreError> {
        let found = read_only(path)?
            .query_row(
                "SELECT claude_pid, claude_image, claude_started, pids_at FROM sessions WHERE task_id = ?1
                 ORDER BY started_at DESC, rowid DESC LIMIT 1",
                params![task.0],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((claude, image, started, pids_at)) = found else {
            return Ok(None);
        };
        let Some(claude) = pid(claude)? else {
            return Ok(None);
        };
        Ok(Some(RecordedPid {
            pid: claude,
            identity: identity(image, started)?,
            recorded_at: seconds(pids_at)?,
        }))
    }

    /// Every session that ended or was found gone, oldest first, with its processes and times, for `reap`.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn ended_sessions(&self) -> Result<Vec<EndedSession>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT rc_name, launcher_pid, claude_pid, CAST(strftime('%s', started_at) AS INTEGER),
                    CAST(strftime('%s', ended_at) AS INTEGER), task_id, CAST(strftime('%s', last_event_at) AS INTEGER),
                    launcher_started, claude_started
             FROM sessions WHERE state IN ('ended', 'gone') ORDER BY started_at, rowid",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    (row.get::<_, Option<i64>>(7)?, row.get::<_, Option<i64>>(8)?),
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut folders = self
            .conn
            .prepare("SELECT path FROM worktrees WHERE task_id = ?1 ORDER BY id")?;
        rows.into_iter()
            .map(
                |(
                    name,
                    launcher,
                    claude,
                    started,
                    ended,
                    task,
                    last_seen,
                    (launcher_started, claude_started),
                )| {
                    let folders = match task {
                        Some(task) => folders
                            .query_map(params![task], |row| row.get::<_, String>(0))?
                            .collect::<Result<Vec<_>, _>>()?,
                        None => Vec::new(),
                    };
                    Ok(EndedSession {
                        name,
                        task,
                        launcher_pid: pid(launcher)?,
                        claude_pid: pid(claude)?,
                        launcher_started: seconds(launcher_started)?,
                        claude_started: seconds(claude_started)?,
                        started: seconds(started)?,
                        ended: seconds(ended)?,
                        last_seen: seconds(last_seen)?,
                        folders,
                    })
                },
            )
            .collect()
    }

    /// Every session that has not ended, by Remote Control name, with the data of its newest event of `kind`.
    ///
    /// # Errors
    ///
    /// Returns a read error, or a JSON error for an event whose data is not JSON.
    pub fn live_sessions_with_event(
        &self,
        kind: &str,
    ) -> Result<Vec<(String, Option<serde_json::Value>)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT s.rc_name,
                 (SELECT e.data FROM events e WHERE e.session_id = s.id AND e.type = ?1 ORDER BY e.id DESC LIMIT 1)
             FROM sessions s WHERE s.state IN ('starting', 'live') ORDER BY s.started_at",
        )?;
        let rows = statement
            .query_map(params![kind], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(name, data)| {
                Ok((
                    name,
                    data.map(|data| serde_json::from_str(&data)).transpose()?,
                ))
            })
            .collect()
    }

    /// The data of a session's newest event of `kind`.
    ///
    /// # Errors
    ///
    /// Returns a read error, or a JSON error for an event whose data is not JSON.
    pub fn session_event(
        &self,
        session: &str,
        kind: &str,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM events WHERE session_id = ?1 AND type = ?2 ORDER BY id DESC LIMIT 1",
                params![session, kind],
                |row| row.get(0),
            )
            .optional()?;
        Ok(data.map(|data| serde_json::from_str(&data)).transpose()?)
    }

    /// The id of the session's newest event of this type.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn session_event_id(&self, session: &str, kind: &str) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM events WHERE session_id = ?1 AND type = ?2 ORDER BY id DESC LIMIT 1",
                params![session, kind],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Seconds since the session started; 0 for an unknown session.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn session_age_s(&self, session: &str) -> Result<u64, StoreError> {
        let age: Option<i64> = self
            .conn
            .query_row(
                "SELECT CAST(strftime('%s', 'now') AS INTEGER) - CAST(strftime('%s', started_at) AS INTEGER)
                 FROM sessions WHERE id = ?1",
                params![session],
                |row| row.get(0),
            )
            .optional()?;
        Ok(age.and_then(|age| u64::try_from(age).ok()).unwrap_or(0))
    }

    /// Seconds since the session's last hook event, or since it started when it had none; 0 for an unknown session.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn session_quiet_s(&self, session: &str) -> Result<u64, StoreError> {
        let quiet: Option<i64> = self
            .conn
            .query_row(
                "SELECT CAST(strftime('%s', 'now') AS INTEGER)
                        - CAST(strftime('%s', COALESCE(last_event_at, started_at)) AS INTEGER)
                 FROM sessions WHERE id = ?1",
                params![session],
                |row| row.get(0),
            )
            .optional()?;
        Ok(quiet
            .and_then(|quiet| u64::try_from(quiet).ok())
            .unwrap_or(0))
    }

    /// Records where the host put a session.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_session_place(
        &mut self,
        id: &str,
        place: &Place<'_>,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let task: Option<i64> = tx.query_row(
            "SELECT task_id FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        let kind = place.kind.map(PlaceKind::as_str);
        tx.execute(
            "UPDATE sessions SET host_workspace = ?1, host_surface = ?2, host_pane = ?3, host_place = ?4 WHERE id = ?5",
            params![place.workspace, place.surface, place.pane, kind, id],
        )?;
        let displaced: Vec<(String, Option<i64>)> = tx
            .prepare(
                "SELECT id, task_id FROM sessions
                 WHERE id <> ?1 AND host_surface = ?2 AND state IN ('starting', 'live')",
            )?
            .query_map(params![id, place.surface], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        tx.execute(
            "UPDATE sessions SET host_workspace = NULL, host_surface = NULL, host_pane = NULL, host_place = NULL
             WHERE id <> ?1 AND host_surface = ?2",
            params![id, place.surface],
        )?;
        for (older, task) in displaced {
            insert_event(
                &tx,
                actor,
                task.map(TaskId),
                Some(&older),
                EVENT_PLACE_TAKEN,
                &serde_json::json!({ "surface": place.surface, "by": id }),
            )?;
        }
        let data = serde_json::json!({
            "workspace": place.workspace,
            "surface": place.surface,
            "pane": place.pane,
            "place": kind,
        });
        insert_event(
            &tx,
            actor,
            task.map(TaskId),
            Some(id),
            "session-placed",
            &data,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Forgets the places of every session that is not `starting` or `live` and sat in the host session `name`: the
    /// host numbers surfaces from 0 again in a session it created anew, so those places name other panes now. Returns
    /// how many sessions forgot theirs.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn forget_gone_places_in(&self, name: &str) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "UPDATE sessions SET host_workspace = NULL, host_surface = NULL, host_pane = NULL, host_place = NULL
             WHERE state NOT IN ('starting', 'live')
               AND (substr(host_surface, 1, length(?1) + 1) = ?1 || ':'
                    OR host_workspace = ?1
                    OR substr(host_workspace, 1, length(?1) + 1) = ?1 || '#')",
            params![name],
        )?)
    }

    /// Records the host workspace a session is about to open in, before its surface is known.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_session_workspace(
        &mut self,
        id: &str,
        workspace: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let task: Option<i64> = tx.query_row(
            "UPDATE sessions SET host_workspace = ?1 WHERE id = ?2 RETURNING task_id",
            params![workspace, id],
            |row| row.get(0),
        )?;
        insert_event(
            &tx,
            actor,
            task.map(TaskId),
            Some(id),
            "session-workspace",
            &serde_json::json!({ "workspace": workspace }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Seconds since the last sign of life of the start of session `session`: it was recorded, the host answered (its workspace,
    /// its pane or an error), or its launcher started. `None` for a session never recorded.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn start_silent_s(&self, session: &str) -> Result<Option<u64>, StoreError> {
        let sql = format!(
            "SELECT {} FROM events WHERE session_id = ?1
             AND type IN ('session-recorded', 'session-workspace', 'session-placed', 'session-surface', 'launch-error', 'launched')
             ORDER BY id DESC LIMIT 1",
            crate::tick::age_of("at")
        );
        let age: Option<i64> = self
            .conn
            .query_row(&sql, params![session], |row| row.get(0))
            .optional()?;
        Ok(age.map(crate::tick::seconds))
    }

    /// Records the host surface a session runs in when only the surface is known, such as a session started by
    /// hand in a pane the host told it about. The workspace and pane stay as they were.
    ///
    /// A surface a newer `starting` or `live` session holds stays with it; older ones lose it.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_session_surface(
        &mut self,
        id: &str,
        surface: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let task: Option<i64> = tx.query_row(
            "SELECT task_id FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        let held_by_newer: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM sessions WHERE host_surface = ?1 AND state IN ('starting', 'live')
             AND (started_at, rowid) > (SELECT started_at, rowid FROM sessions WHERE id = ?2))",
            params![surface, id],
            |row| row.get(0),
        )?;
        if held_by_newer {
            return Ok(());
        }
        tx.execute(
            "UPDATE sessions SET host_workspace = NULL, host_surface = NULL, host_pane = NULL, host_place = NULL
             WHERE id <> ?1 AND host_surface = ?2",
            params![id, surface],
        )?;
        tx.execute(
            "UPDATE sessions SET host_surface = ?1 WHERE id = ?2",
            params![surface, id],
        )?;
        insert_event(
            &tx,
            actor,
            task.map(TaskId),
            Some(id),
            "session-surface",
            &serde_json::json!({ "surface": surface }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Each session that has not ended and has a recorded place: its name, workspace and surface, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_places(&self) -> Result<Vec<LivePlace>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT rc_name, host_workspace, host_surface FROM sessions
             WHERE state IN ('starting', 'live') AND (host_workspace IS NOT NULL OR host_surface IS NOT NULL)
             ORDER BY started_at, rowid",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(LivePlace {
                    name: row.get(0)?,
                    workspace: row.get(1)?,
                    surface: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The host surfaces of every session that has not ended.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_session_surfaces(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT host_surface FROM sessions WHERE state IN ('starting', 'live') AND host_surface IS NOT NULL",
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The tasks whose sessions have not ended and sit in a host surface, with that surface, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_task_surfaces(&self) -> Result<Vec<(TaskId, String)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT task_id, host_surface FROM sessions
             WHERE state IN ('starting', 'live') AND host_surface IS NOT NULL AND task_id IS NOT NULL
             ORDER BY started_at",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .map(|(id, surface)| (TaskId(id), surface))
            .collect())
    }

    /// Records that the launcher started `claude`: both process ids, and how the launcher holds the tree, without
    /// identities; each pid is then judged by its start against the time recorded here
    /// ([`headwork_core::process::RecordedPid`]).
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn session_launched(
        &mut self,
        id: &str,
        launcher_pid: u32,
        claude_pid: u32,
        ownership: &str,
    ) -> Result<(), StoreError> {
        self.session_launched_identified(
            id,
            Launched {
                pid: launcher_pid,
                identity: None,
            },
            Launched {
                pid: claude_pid,
                identity: None,
            },
            ownership,
        )
    }

    /// Records only the launcher process of a session, with its identity and the time, before `claude` starts, so a
    /// launcher that dies early is told apart from one that never recorded.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn session_launcher_recorded(
        &mut self,
        id: &str,
        launcher: Launched<'_>,
    ) -> Result<(), StoreError> {
        let (image, started) = identity_columns(launcher.identity)?;
        self.conn.execute(
            "UPDATE sessions SET launcher_pid = ?1, launcher_image = ?2, launcher_started = ?3,
                 pids_at = CAST(strftime('%s', 'now') AS INTEGER)
             WHERE id = ?4",
            params![i64::from(launcher.pid), image, started, id],
        )?;
        Ok(())
    }

    /// Records that the launcher started `claude`: both processes with the identities read right then, when they were
    /// recorded, and how the launcher holds the tree. Every later kill of a session process checks that identity.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn session_launched_identified(
        &mut self,
        id: &str,
        launcher: Launched<'_>,
        claude: Launched<'_>,
        ownership: &str,
    ) -> Result<(), StoreError> {
        let (launcher_image, launcher_started) = identity_columns(launcher.identity)?;
        let (claude_image, claude_started) = identity_columns(claude.identity)?;
        let tx = self.conn.transaction()?;
        let task: Option<i64> = tx.query_row(
            "SELECT task_id FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        tx.execute(
            &format!(
                "UPDATE sessions SET launcher_pid = ?1, claude_pid = ?2, launcher_image = ?3, launcher_started = ?4,
                     claude_image = ?5, claude_started = ?6, pids_at = CAST(strftime('%s', 'now') AS INTEGER),
                     state = 'live', last_event_at = {NOW}
                 WHERE id = ?7"
            ),
            params![
                i64::from(launcher.pid),
                i64::from(claude.pid),
                launcher_image,
                launcher_started,
                claude_image,
                claude_started,
                id
            ],
        )?;
        let data = serde_json::json!({
            "launcher_pid": launcher.pid, "claude_pid": claude.pid, "tree": ownership,
            "launcher": launcher.identity, "claude": claude.identity,
        });
        insert_event(
            &tx,
            Actor::Worker,
            task.map(TaskId),
            Some(id),
            "launched",
            &data,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Records that `claude` exited and the session ended.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn session_ended(&mut self, id: &str, exit_code: Option<i32>) -> Result<(), StoreError> {
        self.session_exited(id, exit_code, SessionState::Ended)
    }

    /// Records that `claude` exited with `exit_code` and leaves the session in `state`: `ended` when the user ended it,
    /// `gone` when it was killed under `claude`. A `gone` written here replaces an earlier `ended`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn session_exited(
        &mut self,
        id: &str,
        exit_code: Option<i32>,
        state: SessionState,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let task: Option<i64> = tx.query_row(
            "SELECT task_id FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        tx.execute(
            &format!(
                "UPDATE sessions SET state = ?3, exit_code = ?1, ended_at = {NOW}, last_event_at = {NOW}
                 WHERE id = ?2"
            ),
            params![exit_code, id, state.as_str()],
        )?;
        let data = serde_json::json!({ "exit_code": exit_code });
        insert_event(
            &tx,
            Actor::Worker,
            task.map(TaskId),
            Some(id),
            "exited",
            &data,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Ends every session of a task that is still `starting` or `live`, as a close does once its processes are gone;
    /// returns how many it ended.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn end_task_sessions(&mut self, task: TaskId, actor: Actor) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let ended = end_sessions_in(&tx, task, actor)?;
        tx.commit()?;
        Ok(ended)
    }

    /// Records a task's worktree as present.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_worktree(
        &mut self,
        task: TaskId,
        path: &str,
        branch: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO worktrees (task_id, path, branch, state) VALUES (?1, ?2, ?3, 'present')
             ON CONFLICT(path) DO UPDATE SET task_id = excluded.task_id, branch = excluded.branch, state = 'present',
               helper = 0, removal_failures = 0, removal_last_at = NULL, removal_last_error = NULL",
            params![task.0, path, branch],
        )?;
        let data = serde_json::json!({ "path": path, "branch": branch });
        insert_event(&tx, actor, Some(task), None, "worktree-recorded", &data)?;
        tx.commit()?;
        Ok(())
    }

    /// A task's worktree.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn worktree_of(&self, task: TaskId) -> Result<Option<WorktreeRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT path, branch, state, made_by FROM worktrees WHERE task_id = ?1 AND helper = 0
                 ORDER BY id DESC LIMIT 1",
                params![task.0],
                |row| {
                    Ok(WorktreeRow {
                        path: row.get(0)?,
                        branch: row.get(1)?,
                        state: row.get(2)?,
                        self_made: row.get::<_, String>(3)? == MADE_BY_WORKER,
                    })
                },
            )
            .optional()?)
    }

    /// Sets the state of a task's worktree: `removing`, `removed` or `kept`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_worktree_state(
        &mut self,
        task: TaskId,
        state: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE worktrees SET state = ?1,
               removal_failures = CASE WHEN ?1 IN ('removed', 'kept') THEN 0 ELSE removal_failures END,
               removal_last_at = CASE WHEN ?1 IN ('removed', 'kept') THEN NULL ELSE removal_last_at END,
               removal_last_error = CASE WHEN ?1 IN ('removed', 'kept') THEN NULL ELSE removal_last_error END
             WHERE task_id = ?2 AND helper = 0",
            params![state, task.0],
        )?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            "worktree-state",
            &serde_json::json!({ "state": state }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// How often removing a task's worktree failed, how long ago the last attempt was and what it said.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn removal_attempts(&self, task: TaskId) -> Result<RemovalAttempts, StoreError> {
        let row = self
            .conn
            .query_row(
                &format!(
                    "SELECT removal_failures, removal_last_error,
                        CAST(strftime('%s', 'now') AS INTEGER) - removal_last_at, removal_last_at
                 FROM worktrees WHERE id = {NEWEST_WORKTREE}"
                ),
                params![task.0],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((failures, last_error, since, last_at)) = row else {
            return Ok(RemovalAttempts::default());
        };
        Ok(RemovalAttempts {
            failures: u32::try_from(failures).map_err(|_| StoreError::OutOfRange(failures))?,
            since_last_s: since.map(|n| u64::try_from(n).unwrap_or(0)),
            last_error,
            last_at: last_at.and_then(|at| u64::try_from(at).ok()),
        })
    }

    /// Records a refused removal of a task's worktree in one transaction: the `worktree-refused` event, and one more
    /// failure, now, with the error, on the row `worktree_of` returns.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_removal_failure(
        &mut self,
        task: TaskId,
        error: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        self.record_refusal(task, error, None, actor)
    }

    /// [`Self::record_removal_failure`] for an attempt that started at `started`, in seconds since 1970: the time stored
    /// is that one, so whatever changed while the attempt ran counts as changed since it.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_removal_failure_since(
        &mut self,
        task: TaskId,
        error: &str,
        started: u64,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let started = i64::try_from(started).unwrap_or(i64::MAX);
        self.record_refusal(task, error, Some(started), actor)
    }

    fn record_refusal(
        &mut self,
        task: TaskId,
        error: &str,
        at: Option<i64>,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            "worktree-refused",
            &serde_json::json!({ "error": error }),
        )?;
        tx.execute(
            &format!(
                "UPDATE worktrees SET removal_failures = removal_failures + 1,
                   removal_last_at = COALESCE(?3, CAST(strftime('%s', 'now') AS INTEGER)), removal_last_error = ?2
                 WHERE id = {NEWEST_WORKTREE}"
            ),
            params![task.0, error, at],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Forgets the failed removals of a task's worktree, so the next attempt runs at once.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn clear_removal_attempts(&mut self, task: TaskId) -> Result<(), StoreError> {
        self.conn.execute(
            &format!(
                "UPDATE worktrees SET removal_failures = 0, removal_last_at = NULL, removal_last_error = NULL
                 WHERE id = {NEWEST_WORKTREE}"
            ),
            params![task.0],
        )?;
        Ok(())
    }

    /// Records a helper worktree a task made for a part of its work, writable for that task and removed when it
    /// closes.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_helper_worktree(
        &mut self,
        task: TaskId,
        path: &str,
        branch: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        self.record_helper(task, path, branch, MADE_BY_TOOL, actor)
    }

    /// Records a worktree a worker made itself with `git worktree add` as a helper of `task`. `branch` is the branch
    /// the add created, empty when it created none: only such a branch is the worktree's to delete.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_self_made_worktree(
        &mut self,
        task: TaskId,
        path: &str,
        branch: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        self.record_helper(task, path, branch, MADE_BY_WORKER, actor)
    }

    fn record_helper(
        &mut self,
        task: TaskId,
        path: &str,
        branch: &str,
        made_by: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO worktrees (task_id, path, branch, state, helper, made_by) VALUES (?1, ?2, ?3, 'present', 1, ?4)
             ON CONFLICT(path) DO UPDATE SET task_id = excluded.task_id, branch = excluded.branch, state = 'present',
               helper = 1, made_by = excluded.made_by, removal_failures = 0, removal_last_at = NULL,
               removal_last_error = NULL",
            params![task.0, path, branch, made_by],
        )?;
        let data = serde_json::json!({ "path": path, "branch": branch, "made_by": made_by });
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            "helper-worktree-recorded",
            &data,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A task's helper worktrees that are not removed, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn helper_worktrees(&self, task: TaskId) -> Result<Vec<WorktreeRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT path, branch, state, made_by FROM worktrees WHERE task_id = ?1 AND helper = 1
             AND state != 'removed' ORDER BY id",
        )?;
        let rows = statement
            .query_map(params![task.0], |row| {
                Ok(WorktreeRow {
                    path: row.get(0)?,
                    branch: row.get(1)?,
                    state: row.get(2)?,
                    self_made: row.get::<_, String>(3)? == MADE_BY_WORKER,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every worktree recorded for a task, its own and helpers, in any state, newest first: the task, the row, and
    /// whether it is a helper.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn recorded_worktrees(&self) -> Result<Vec<(TaskId, WorktreeRow, bool)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT task_id, path, branch, state, helper, made_by FROM worktrees ORDER BY id DESC",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    TaskId(row.get(0)?),
                    WorktreeRow {
                        path: row.get(1)?,
                        branch: row.get(2)?,
                        state: row.get(3)?,
                        self_made: row.get::<_, String>(5)? == MADE_BY_WORKER,
                    },
                    row.get::<_, i64>(4)? != 0,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every worktree recorded `kept`, a task's own and helpers, newest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn kept_worktrees(&self) -> Result<Vec<KeptWorktree>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT task_id, path, branch, helper, CAST(strftime('%s', 'now') AS INTEGER) - removal_last_at,
                    removal_last_error
             FROM worktrees WHERE state = 'kept' ORDER BY id DESC",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(KeptWorktree {
                    task: TaskId(row.get(0)?),
                    path: row.get(1)?,
                    branch: row.get(2)?,
                    helper: row.get::<_, i64>(3)? != 0,
                    since_try_s: row
                        .get::<_, Option<i64>>(4)?
                        .map(|since| u64::try_from(since).unwrap_or(0)),
                    last_error: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Records that a try to remove the kept worktree at `path` left it, now and why. It stays `kept`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_kept_try(&self, path: &str, error: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE worktrees SET removal_failures = removal_failures + 1,
               removal_last_at = CAST(strftime('%s', 'now') AS INTEGER), removal_last_error = ?2
             WHERE path = ?1 AND state = 'kept'",
            params![path, error],
        )?;
        Ok(())
    }

    /// Records the kept worktree `kept` as `removed`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn record_kept_removed(
        &mut self,
        kept: &KeptWorktree,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE worktrees SET state = 'removed', removal_failures = 0, removal_last_at = NULL,
               removal_last_error = NULL
             WHERE path = ?1 AND task_id = ?2 AND state = 'kept'",
            params![kept.path, kept.task.0],
        )?;
        let event = if kept.helper {
            "helper-worktree-state"
        } else {
            "worktree-state"
        };
        let data = serde_json::json!({ "path": kept.path, "state": "removed" });
        insert_event(&tx, actor, Some(kept.task), None, event, &data)?;
        tx.commit()?;
        Ok(())
    }

    /// The branches closed tasks of `project` left behind: each `(task, branch)` a close logged `branch-kept` for,
    /// newest first and once per branch.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn kept_branches(&self, project: &str) -> Result<Vec<(TaskId, String)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT e.task_id, json_extract(e.data, '$.branch') FROM events e JOIN tasks t ON t.id = e.task_id \
             WHERE e.type = 'branch-kept' AND t.project = ?1 AND t.state = 'closed' ORDER BY e.id DESC",
        )?;
        let rows = statement
            .query_map(params![project], |row| {
                Ok((TaskId(row.get(0)?), row.get::<_, Option<String>>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut seen = std::collections::HashSet::new();
        Ok(rows
            .into_iter()
            .filter_map(|(task, branch)| branch.map(|branch| (task, branch)))
            .filter(|(_, branch)| seen.insert(branch.clone()))
            .collect())
    }

    /// Sets the state of one helper worktree of a task: `removed` or `kept`.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_helper_worktree_state(
        &mut self,
        task: TaskId,
        path: &str,
        state: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE worktrees SET state = ?1 WHERE task_id = ?2 AND path = ?3 AND helper = 1",
            params![state, task.0, path],
        )?;
        let data = serde_json::json!({ "path": path, "state": state });
        insert_event(&tx, actor, Some(task), None, "helper-worktree-state", &data)?;
        tx.commit()?;
        Ok(())
    }
}

/// Ends every session of `task` that is still `starting` or `live` inside `tx`, logging each; returns how many.
pub(crate) fn end_sessions_in(
    tx: &Transaction<'_>,
    task: TaskId,
    actor: Actor,
) -> Result<usize, StoreError> {
    let ids: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT id FROM sessions WHERE task_id = ?1 AND state IN ('starting', 'live')",
        )?;
        let rows = stmt.query_map(params![task.0], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for id in &ids {
        tx.execute(
            &format!(
                "UPDATE sessions SET state = 'ended', ended_at = COALESCE(ended_at, {NOW}), last_event_at = {NOW}
                 WHERE id = ?1"
            ),
            params![id],
        )?;
        insert_event(
            tx,
            actor,
            Some(task),
            Some(id),
            "session-state",
            &serde_json::json!({ "state": "ended", "why": "the task closed" }),
        )?;
    }
    Ok(ids.len())
}
