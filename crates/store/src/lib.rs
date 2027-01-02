//! The SQLite store: one file holding tasks, sessions, worktrees, pull requests, asks, rules, jobs and the event log.
//!
//! Every state change goes through [`Store`], which asks [`headwork_core`] for the decision and writes the result and
//! its event in one transaction. Refusals are logged as events too, so a wrong deny can be debugged from the log.

mod analyses;
mod backlog;
mod backup;
mod column_limits;
mod digest;
mod dispatch;
mod epics;
mod error;
mod grill;
mod history;
mod holds;
mod hooks;
mod items;
mod loop_cycles;
mod loop_spec;
mod migrate;
#[cfg(test)]
mod migration_names;
mod migrations;
mod needs_you;
mod numbers;
mod outputs;
mod park;
mod pr_comments;
mod proposals;
mod queries;
mod queue;
mod quiet;
mod records;
mod release;
mod reports;
mod review_yield;
mod reviews;
mod sessions;
mod stalled;
mod stalls;
mod starts;
#[cfg(test)]
mod test_tmp;
#[cfg(feature = "testing")]
pub mod testing;
mod tick;
mod ticket;
mod unread;
mod usage;
mod waiting;
mod waits;

use std::path::Path;

use headwork_core::{Actor, MachineMode};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

pub use analyses::{
    AnalysisClaim, CLAIM_HOLD_S as ANALYSIS_CLAIM_HOLD_S, EVENT_ANALYSIS_CLAIM_RELEASED,
    EVENT_ANALYSIS_CLAIMED, EVENT_ANALYSIS_RUNNER_ERROR, EVENT_ANALYSIS_RUNNER_OK,
    EVENT_ANALYSIS_START_FAILED, RETRY_AFTER_S as ANALYSIS_RETRY_AFTER_S,
};
pub use backlog::{
    AnalysisFinish, AnalysisGo, BacklogEdit, BacklogFilter, BacklogMove, DeskPlan, DeskPlanRequest,
    EVENT_BACKLOG_ADDED, EVENT_BACKLOG_DEPENDED, EVENT_BACKLOG_DONE, EVENT_BACKLOG_DROPPED,
    EVENT_BACKLOG_EDITED, EVENT_BACKLOG_KIND, EVENT_BACKLOG_MOVE_REFUSED, EVENT_BACKLOG_MOVED,
    EVENT_BACKLOG_ORDERED, EVENT_BACKLOG_PICKED, EVENT_BACKLOG_REPARENTED, EVENT_BACKLOG_RESPAWNED,
    EVENT_BACKLOG_UNDEPENDED, EVENT_ITEM_PROPOSED, EVENT_TASK_EPIC, FinishedAnalysis, ItemPlan,
    ItemShape, LostItem, PendingInstall, PlannedAdd, PlannedItem, Proposal,
};
pub use backup::{BACKUP_DIR, BACKUPS_KEPT, Backup, migration_copies, migration_copy_made_at};
pub use column_limits::{
    EVENT_COLUMN_LIMIT_CLEARED, EVENT_COLUMN_LIMIT_SET, EVENT_WIP_FULL, EVENT_WIP_OVER, WipFull,
};
pub use digest::{
    CLOSED_FOR_YOU_HOURS, EVENT_ANALYSIS_CLOSED, EVENT_AUTO_CLOSED, EVENT_DIGEST_PUSHED,
    EVENT_REVIEW_UNSETTLED, MERGED_FOR_YOU_HOURS,
};
pub use dispatch::{
    Dispatch, DispatchChange, DispatchWaiting, EVENT_DISPATCH_OVERRIDE, EVENT_DISPATCH_PAUSED,
    EVENT_DISPATCH_RESUMED,
};
pub use epics::{
    EVENT_EPIC_CHURN, EVENT_EPIC_REPLAN, EVENT_EPIC_REPLAN_LOST, EVENT_EPIC_REPLAN_REFUSED,
    EVENT_EPIC_RUNNER_ERROR, EVENT_EPIC_RUNNER_OK, EpicClaim, NewReplan, ReplanRow,
};
pub use error::{StoreError, TooNew};
pub use grill::{
    EVENT_ANALYSIS_ANSWERED, EVENT_ANALYSIS_PARK_REQUESTED, EVENT_ANALYSIS_PICKED, GoAnswer,
    GrillReply,
};
pub use history::{HISTORY_LIMIT_MAX, HistoryCursor, HistoryFilter, HistoryPage, HistoryRow};
pub use holds::EVENT_ITEM_HELD;
pub use hooks::{
    BACKGROUND_MAX_AGE, BackgroundWork, EVENT_DENY, EVENT_FABLE_ALLOWED, EVENT_PROMPT,
    EVENT_RELEASE_TRIGGERED, EVENT_RULES_INJECTED, EVENT_SESSION_END, EVENT_STOP, EVENT_TOOL,
    EVENT_TOOL_PRE, EVENT_USER_ONLY_ALLOWED, EVENT_WOULD_DENY, HookSession, Injection, RulesSent,
    RulesVersion, SupersedeReason, TurnSoFar,
};
pub use items::{EVENT_ITEM_RUNNER_ERROR, EVENT_ITEM_RUNNER_OK, ITEM_CLAIM_REASON, ItemClaim};
pub use loop_cycles::{
    Continued, CycleEnd, CycleStart, EVENT_LOOP_CONTINUED, EVENT_LOOP_CYCLE,
    EVENT_LOOP_CYCLE_REFUSED, EVENT_LOOP_GOAL_WANTED, EVENT_LOOP_PR_CLOSED, LoopCycle, LoopRow,
    LostHold, StandingStop, StartOutcome, StopBlock,
};
pub use migrate::{MIGRATIONS, Migration, migrate};
pub use migrations::{EVENT_MIGRATION_APPLIED, EVENT_MIGRATION_SKIPPED, MigrationRow};
pub use needs_you::{
    EVENT_ASK_RESTORED, EVENT_DESK_TOLD, LastingError, NeedsYouAsk, Solved, TopicState,
};
pub use numbers::{
    EVENT_ITEM_TOOL_CALL, EVENT_TICKET_DB_READ, EndedCycle, LongWait, Loss, MergedItem, TickPass,
    ToolCounts,
};
pub use outputs::{
    EVENT_OUTPUT_ADDED, EVENT_SCRATCH_TEXT, ItemOutput, ItemOutputs, NewOutput, Replaces, TaskItems,
};
pub use park::{JobRow, LOST_NOTE_PREFIX, NewJob, NewRecap, ParkRow, RecapRow};
pub use pr_comments::{
    CommentCounts, EVENT_PR_STATE_SETTLED, PolledPr, PrCommentRow, SeenComment, Settled,
};
pub use proposals::{EVENT_PROPOSALS_DECIDED, EVENT_PROPOSALS_ROUND, ProposalsOwner, StoredRound};
pub use queries::{
    EVENT_FLAGS_REFUSED, EVENT_FLAGS_SET, EVENT_KEEP_CLEARED, EVENT_KEEP_SET, EVENT_LAUNCH_RETRY,
    EventFilter, FABLE_ALLOW, NewAsk, NewSession, NewTask,
};
pub use quiet::{EVENT_NUDGE, stuck_key};
pub use records::{
    AskId, AskRow, Board, BoardTask, EventRecord, KeptWorktree, PrRow, ProjectRow, RemovalAttempts,
    SessionRow, Task, TaskId, WorktreeRow,
};
pub use release::DeliveredItem;
pub use reports::{EVENT_REPORT, NewPr, RecordedPr};
pub use review_yield::{CiAtStart, YieldRow};
pub use reviews::{
    EVENT_REVIEW_FINDING, EVENT_REVIEW_QUEUED, EVENT_REVIEW_REQUESTED, FindingBy, FindingCounts,
    FindingEvent, FindingRow, NewFinding, ReviewError, ReviewRow, ReviewSummary,
};
pub use sessions::{EVENT_PLACE_TAKEN, EndedSession, Launched, LivePids, LivePlace, Place};
pub use stalled::{EVENT_CHILD_SKIPPED, StalledItem};
pub use starts::{TaskItem, TaskStart};
pub use tick::{
    EVENT_FINDING_TOLD, KindEvent, OpenFinding, PrSeen, RecentEvent, SessionClock, StoredAsk,
    TopicAsk, WaitingAsk,
};
pub use ticket::{
    DecidedFinding, ItemAsk, ItemComment, ItemPr, ItemRecap, ItemRef, ItemReport, ItemReview,
    ItemTaskView, ItemView,
};
pub use unread::{EVENT_ITEM_READ, EVENT_ITEM_UNREAD};
pub use usage::{
    ByModel, EVENT_HELPER_SESSION, EVENT_USAGE_ROLLED_UP, FileMark, RoleDelegation, RolledUp,
    TaskTokens, UsageBatch, UsageQuery, UsageTag, UsageTotal, all_models,
};
pub use waiting::{EVENT_SESSION_IDLE, EVENT_SESSION_WAITING, WaitingCandidate};
pub use waits::{EVENT_WAIT_ENDED, EVENT_WAIT_STARTED, LiveWait};

/// The event `headwork gate run` logs when it gives its slot back, with the command's `exit`, under the task that ran it.
pub const EVENT_GATE_RELEASED: &str = "gate-released";

/// The SQL expression for the current time, UTC, with milliseconds.
pub(crate) const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ', 'now')";

/// How long a connection waits for another writer before giving up with `database is locked`.
pub const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The local time now as `%Y-%m-%d %H:%M:%S`, by SQLite's own time zone handling, as a gate's owner file records it;
/// `None` when SQLite fails.
#[must_use]
pub fn local_time_now() -> Option<String> {
    let conn = Connection::open_in_memory().ok()?;
    conn.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M:%S', 'now', 'localtime')",
        [],
        |row| row.get(0),
    )
    .ok()
}

/// Switches the connection's database to WAL, retrying while another connection holds the lock.
///
/// SQLite does not call the busy handler for this switch: when several processes create a new store at once, all but
/// one get `SQLITE_BUSY` immediately. Once the file is in WAL mode the switch is a no-op that takes no lock.
fn enter_wal(conn: &Connection) -> Result<(), StoreError> {
    let deadline = std::time::Instant::now() + BUSY_TIMEOUT;
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Err(rusqlite::Error::SqliteFailure(failure, _))
                if failure.code == rusqlite::ErrorCode::DatabaseBusy
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            outcome => return Ok(outcome?),
        }
    }
}

/// Whether opening a store may migrate it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Migrate {
    /// A store behind this build is backed up and migrated.
    Allow,
    /// A store behind this build is refused with [`StoreError::MigrationRefused`] before anything is written.
    Refuse,
}

/// A connection to the store file at `path` that cannot write it.
fn read_only(path: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    Ok(conn)
}

/// An open store.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
    backup: Option<Backup>,
    despite_pause: bool,
}

impl Store {
    /// Opens or creates the store at `path`, in WAL mode, and migrates it.
    ///
    /// A store with a migration this build does not know is refused before anything is written, the copy below included.
    ///
    /// Before migrating an existing store older than this build, it copies it to [`BACKUP_DIR`] beside `path`
    /// (`state-<from>-to-<to>-<millis>-<pid>.db`, the newest [`BACKUPS_KEPT`] kept); [`Store::backup`] tells what
    /// happened. A failed copy does not stop the migration: a store this build cannot open would stop every hook.
    ///
    /// Many processes share one file (the CLI, launchers, hooks, MCP servers, the tick), so a writer waits up to
    /// [`BUSY_TIMEOUT`] for another instead of failing, and every transaction starts `IMMEDIATE`: it takes the write
    /// lock up front, so a transaction that reads and then writes never has to upgrade a read snapshot, which SQLite
    /// refuses at once with `SQLITE_BUSY` whatever the timeout.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be opened, a migration fails, the store has a migration this build
    /// does not know ([`StoreError::SchemaTooNew`]), or its version and names disagree
    /// ([`StoreError::SchemaNamesDisagree`]).
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::open_with(path, Migrate::Allow)
    }

    /// [`Store::open`] with a migration policy.
    ///
    /// With [`Migrate::Refuse`] an existing store behind this build is refused with
    /// [`StoreError::MigrationRefused`] after one read-only look at its version: no backup, no WAL switch, no write. A
    /// store at this build's schema opens as it is: when it has only the count of its migrations, the build it belongs to
    /// records their names. One with a migration this build does not know fails with [`StoreError::SchemaTooNew`], and a
    /// missing or empty file is created as a new store.
    ///
    /// # Errors
    ///
    /// As [`Store::open`], and [`StoreError::MigrationRefused`] under [`Migrate::Refuse`].
    pub fn open_with(path: &Path, policy: Migrate) -> Result<Self, StoreError> {
        let refuse_behind = |found| {
            if policy == Migrate::Refuse && found > 0 && migrate::is_behind(found) {
                return Err(StoreError::MigrationRefused {
                    found,
                    known: MIGRATIONS.len(),
                });
            }
            Ok(())
        };
        if policy == Migrate::Refuse && path.is_file() {
            refuse_behind(Self::schema_of(path)?)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let found = migrate::schema_version(&conn)?;
        refuse_behind(found)?;
        enter_wal(&conn)?;
        if policy == Migrate::Refuse && found > 0 {
            return Self::over(conn);
        }
        let backup = backup::before_migrating(&conn, path, found);
        let mut store = Self::prepare(conn)?;
        store.backup = backup;
        Ok(store)
    }

    /// Opens an existing store for reading only: the connection is read-only and `query_only`, so nothing written
    /// through it can change the store, and it never migrates.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be opened, the store has a migration this build does not know
    /// ([`StoreError::SchemaTooNew`]) or lacks one it knows ([`StoreError::SchemaBehind`]), or its version and names
    /// disagree ([`StoreError::SchemaNamesDisagree`]).
    pub fn open_read_only(path: &Path) -> Result<Self, StoreError> {
        let conn = read_only(path)?;
        conn.pragma_update(None, "query_only", true)?;
        let found = migrate::schema_version(&conn)?;
        if migrate::is_behind(found) {
            return Err(StoreError::SchemaBehind {
                found,
                known: MIGRATIONS.len(),
            });
        }
        Ok(Self {
            conn,
            backup: None,
            despite_pause: false,
        })
    }

    /// The schema version of the store file at `path`, read without migrating or writing it; a copy taken before a
    /// migration reports its older version.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be opened as a store, or it has a migration this build does not know
    /// ([`StoreError::SchemaTooNew`]), or its version and names disagree ([`StoreError::SchemaNamesDisagree`]).
    pub fn schema_of(path: &Path) -> Result<i64, StoreError> {
        migrate::schema_version(&read_only(path)?)
    }

    /// Opens a fresh store in memory, for tests.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when SQLite or a migration fails.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(conn: Connection) -> Result<Self, StoreError> {
        let mut store = Self::over(conn)?;
        migrate(&mut store.conn)?;
        Ok(store)
    }

    /// A store over a connection to write with, as it is.
    fn over(mut conn: Connection) -> Result<Self, StoreError> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        Ok(Self {
            conn,
            backup: None,
            despite_pause: false,
        })
    }

    /// The copy [`Store::open`] took before migrating, or why it could not; `None` when nothing was migrated.
    #[must_use]
    pub const fn backup(&self) -> Option<&Backup> {
        self.backup.as_ref()
    }

    /// Copies the whole store to a new file at `path` with `VACUUM INTO`, consistent while other processes write it;
    /// `headwork update` smoke-tests a release against such a copy.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error, such as when `path` already exists.
    pub fn copy_to(&self, path: &Path) -> Result<(), StoreError> {
        self.conn
            .execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        Ok(())
    }

    /// The schema version: how many migrations the store has.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn schema_version(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    /// The machine mode.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the row is missing or holds an unknown mode.
    pub fn machine_mode(&self) -> Result<MachineMode, StoreError> {
        let mode: String =
            self.conn
                .query_row("SELECT mode FROM machine WHERE id = 1", [], |row| {
                    row.get(0)
                })?;
        Ok(mode.parse()?)
    }

    /// Sets the machine mode and logs it.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn set_machine_mode(&mut self, mode: MachineMode, actor: Actor) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let before: String = tx.query_row("SELECT mode FROM machine WHERE id = 1", [], |row| {
            row.get(0)
        })?;
        tx.execute(
            &format!("UPDATE machine SET mode = ?1, updated_at = {NOW} WHERE id = 1"),
            params![mode.as_str()],
        )?;
        let data = serde_json::json!({ "from": before, "to": mode });
        queries::insert_event(&tx, actor, None, None, "machine-mode", &data)?;
        tx.commit()?;
        Ok(())
    }

    /// Appends an event that is not a transition, such as a hook decision.
    ///
    /// # Errors
    ///
    /// Returns the SQLite error.
    pub fn append_event(
        &self,
        actor: Actor,
        task: Option<TaskId>,
        session: Option<&str>,
        kind: &str,
        data: &serde_json::Value,
    ) -> Result<(), StoreError> {
        queries::insert_event(&self.conn, actor, task, session, kind, data)
    }
}
