//! The store's error type.

use headwork_core::{AdmissionRefusal, NameError, Refusal, ShapeError, UnknownWord};

/// Everything that can go wrong in the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite failed.
    #[error("database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The database has a migration this build does not know, as `cause` says.
    #[error("{}", too_new(*.found, *.known, .cause))]
    SchemaTooNew {
        /// The database's version.
        found: i64,
        /// The newest version this build knows.
        known: usize,
        /// How that shows.
        cause: TooNew,
    },
    /// The database's version is lower than the names of its migrations explain, which no headwork leaves behind.
    #[error(
        "the database schema is version {version}, but it names {names} migrations; put a copy back with `headwork restore`"
    )]
    SchemaNamesDisagree {
        /// The database's version.
        version: i64,
        /// How many migrations it names.
        names: usize,
    },
    /// A migration failed; it was rolled back.
    #[error("migration {migration} failed and was rolled back: {source}")]
    MigrationFailed {
        /// The migration's name.
        migration: &'static str,
        /// What SQLite said.
        #[source]
        source: rusqlite::Error,
    },
    /// A read-only open found a database older than this build, which only a writable open migrates.
    #[error(
        "the database schema is version {found}, older than the {known} this headwork knows; run `headwork board` once to migrate it"
    )]
    SchemaBehind {
        /// The database's version.
        found: i64,
        /// The newest version this build knows.
        known: usize,
    },
    /// The store is behind this build and the open was not allowed to migrate it.
    #[error(
        "the database schema is version {found}, behind the {known} this headwork knows, and this open may not migrate it"
    )]
    MigrationRefused {
        /// The database's version.
        found: i64,
        /// The newest version this build knows.
        known: usize,
    },
    /// A migration that rebuilds a table left rows of it pointing at nothing; it was rolled back.
    #[error(
        "migration {migration}: the rebuilt table {table} has {dangling} rows that point at nothing"
    )]
    DanglingRows {
        /// The migration's name.
        migration: &'static str,
        /// The rebuilt table.
        table: &'static str,
        /// How many of its rows point at nothing.
        dangling: i64,
    },
    /// The lifecycle refused a transition.
    #[error("task `{task}`: {refusal}")]
    Refused {
        /// The task's name.
        task: String,
        /// Why.
        #[source]
        refusal: Refusal,
    },
    /// An ask no longer waits: it was answered (or closed) before.
    #[error("ask {ask} no longer waits: it is {state}{}", answered(.answer.as_deref(), .at.as_deref()))]
    AskNotWaiting {
        /// The ask.
        ask: i64,
        /// Its state.
        state: String,
        /// The answer it got, when it has one.
        answer: Option<String>,
        /// When it was answered.
        at: Option<String>,
    },
    /// A new task was refused.
    #[error(transparent)]
    NotAdmitted(#[from] AdmissionRefusal),
    /// No task with this id.
    #[error("no task with id {0}")]
    UnknownTask(i64),
    /// A stored word is not one this build knows.
    #[error("stored value: {0}")]
    UnknownWord(#[from] UnknownWord),
    /// A stored word in a named row is not one this build knows.
    #[error("{row}: {source}")]
    BadRow {
        /// The row, such as `task 12` or `event 345`.
        row: String,
        /// The word.
        #[source]
        source: UnknownWord,
    },
    /// A stored name is not valid.
    #[error("stored name: {0}")]
    BadName(#[from] NameError),
    /// A stored number does not fit.
    #[error("stored number {0} is out of range")]
    OutOfRange(i64),
    /// A park cannot begin: the machine is not `normal`.
    #[error("a park cannot begin: the machine is {0}")]
    ParkRefused(String),
    /// A task meant to be queued is not.
    #[error("task `{0}` is not queued")]
    NotQueued(String),
    /// A live task already has the name.
    #[error("a live task `{0}` already exists")]
    NameTaken(String),
    /// A bare slug names tasks of several projects.
    #[error("the slug `{slug}` is ambiguous: {candidates}; name one as <project>-<slug>")]
    AmbiguousSlug {
        /// The slug.
        slug: String,
        /// The full names it could mean, comma separated.
        candidates: String,
    },
    /// No active rule has this id.
    #[error("no active rule with id {0}")]
    UnknownRule(i64),
    /// A stored task's `parent_id` and `lead` do not make a shape.
    #[error("stored task shape: {0}")]
    BadShape(#[from] ShapeError),
    /// A part may not be created under this task.
    #[error("no part under `{lead}`: {reason}")]
    NotALead {
        /// The task named as the lead.
        lead: String,
        /// Why not.
        reason: &'static str,
    },
    /// A stored review node id is not valid.
    #[error("stored review node: {0}")]
    BadNode(#[from] headwork_core::review::FlowError),
    /// No backlog item with this id.
    #[error("no backlog item with id {0}")]
    UnknownBacklogItem(i64),
    /// A backlog change was refused.
    #[error("backlog item {id}: {reason}")]
    BacklogRefused {
        /// The item.
        id: i64,
        /// Why.
        reason: String,
    },
    /// The analysis runner's start of an item was refused: as many other analyzers as `[dispatch] max_analyzers` hold a slot.
    #[error("backlog item {id}: {others} other analyzers hold a slot, max_analyzers {max}")]
    AnalyzersFull {
        /// The item.
        id: i64,
        /// The analyzers that hold a slot, without the item's own claim.
        others: u32,
        /// The cap.
        max: u32,
    },
    /// The status guard refused a new item.
    #[error("backlog add: {0}")]
    BacklogAddRefused(String),
    /// A stored backlog item's row does not read back.
    #[error("backlog item {id}: {source}")]
    BadBacklogRow {
        /// The item.
        id: i64,
        /// What does not parse.
        #[source]
        source: Box<Self>,
    },
    /// Stored loop columns do not make a loop.
    #[error("stored loop: {0}")]
    BadLoopSpec(#[from] headwork_core::backlog::LoopSpecError),
    /// The task runs no improvement loop, or works on no single item to count its cycles on.
    #[error("task `{0}` runs no improvement loop on one backlog item")]
    NotALoop(String),
    /// The open cycle of a loop cannot end as asked.
    #[error("loop cycle: {0}")]
    LoopEnd(#[from] headwork_core::loop_cycle::EndRefusal),
    /// A backlog item cannot be written as it is.
    #[error("backlog item: {0}")]
    InvalidBacklogItem(#[source] headwork_core::backlog::BacklogError),
    /// A stored backlog date is not a date.
    #[error("stored backlog date: {0}")]
    BadBacklogDate(#[from] headwork_core::backlog::BacklogError),
    /// Event data is not valid JSON.
    #[error("event data: {0}")]
    Json(#[from] serde_json::Error),
    /// No stored output with this id.
    #[error("no item output with id {0}")]
    UnknownOutput(i64),
    /// An output was refused.
    #[error("item output: {0}")]
    OutputRefused(#[source] headwork_core::backlog::OutputRefusal),
}

/// How a database shows a migration that this build does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TooNew {
    /// It names this one. A newer headwork applied it, or a build of a branch that was never merged or renamed it since.
    Unknown(String),
    /// Its version is higher than the number of migrations this build knows, with no unknown name to tell why.
    Ahead,
    /// Its version is higher than its names and the numbered migrations explain: a branch build that kept no names.
    Unnamed,
}

fn too_new(found: i64, known: usize, cause: &TooNew) -> String {
    let migration = match cause {
        TooNew::Ahead => {
            return format!(
                "the database schema is version {found}, newer than the {known} this headwork knows; update headwork"
            );
        }
        TooNew::Unknown(name) => format!("the migration {name}"),
        TooNew::Unnamed => "a migration without a name".to_owned(),
    };
    format!(
        "the database (schema {found}) has {migration}, which this headwork (schema {known}) does not know: a newer headwork \
         applied it, or a build of a branch that was not merged or has renamed it; use that build, install a release that has \
         it, or put an older copy back with `headwork restore <copy>`"
    )
}

fn answered(answer: Option<&str>, at: Option<&str>) -> String {
    match (answer, at) {
        (Some(answer), Some(at)) => format!(", answered \"{answer}\" at {at}"),
        (Some(answer), None) => format!(", answered \"{answer}\""),
        _ => String::new(),
    }
}
