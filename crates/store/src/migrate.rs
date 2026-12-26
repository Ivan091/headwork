//! The store's migrations: named files, applied in order, each recorded by name in `schema_migrations`.
//!
//! SQLite's `user_version` counts the applied migrations. Releases follow `master` and a migration is never removed, so
//! a later release always knows more of them and comparing counts tells an older store from a newer one in `doctor`,
//! updates, rollbacks and the names of the backups. Every read of a store's version checks the names first, since two
//! builds of different branches can know equally many migrations and not the same ones.
//!
//! Stores from before the names were kept have only the count. Their migrations are the numbered ones, applied strictly
//! in order, so a count of N means the first N names; [`migrate`] records them without changing the count, and a build
//! that knows only the count still opens such a store.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::NOW;
use crate::error::{StoreError, TooNew};

/// One migration: a file of `migrations/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    /// The file's name without `.sql`: `NNNN_slug` for the ones up to 0083, `<YYYYMMDD>t<HHMM>_slug` (UTC creation time)
    /// for every later one.
    pub name: &'static str,
    /// Its SQL.
    pub sql: &'static str,
}

impl Migration {
    pub(crate) fn is_numbered(&self) -> bool {
        self.name.as_bytes().get(4) == Some(&b'_')
    }
}

/// Every migration in the order they apply, the numbered ones first, listed from `migrations/` by `build.rs`.
pub const MIGRATIONS: &[Migration] = include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

/// The migrations that rebuild a table other tables reference, with that table. SQLite refuses to commit the drop of
/// such a table while foreign keys are on, deferred or not, so these run with foreign keys off, as SQLite's "other kinds
/// of table schema changes" procedure says, and check the rebuilt table's own references before the commit.
const REBUILDS: &[(&str, &str)] = &[
    ("0048_paused_items", "backlog_items"),
    ("0056_console_role", "sessions"),
    ("0063_desk_role", "sessions"),
    ("0074_ask_kind_input", "asks"),
];

/// The migrations a build knows.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Catalog {
    /// All of them, in order.
    pub(crate) migrations: &'static [Migration],
    /// The ones that rebuild a table, with that table.
    pub(crate) rebuilds: &'static [(&'static str, &'static str)],
}

/// The migrations of this build.
pub(crate) const CATALOG: Catalog = Catalog {
    migrations: MIGRATIONS,
    rebuilds: REBUILDS,
};

/// What a store needs next.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Record these names: their migrations were applied by a build that kept only the count.
    Record(Vec<&'static str>),
    /// Apply this migration.
    Apply(Migration),
    /// Nothing.
    Done,
}

/// A store's version, found to fit the migrations a build knows, and its next step.
#[derive(Debug)]
struct Schema {
    version: i64,
    next: Step,
}

impl Catalog {
    /// Reads what `conn`'s store has applied. The caller holds a transaction, so the count and the names belong together.
    fn read(&self, conn: &Connection) -> Result<Schema, StoreError> {
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let count = usize::try_from(version).map_err(|_| StoreError::OutOfRange(version))?;
        let names = recorded_names(conn)?;
        let too_new = |cause| StoreError::SchemaTooNew {
            found: version,
            known: self.migrations.len(),
            cause,
        };
        if let Some(name) = names
            .iter()
            .find(|name| !self.migrations.iter().any(|known| known.name == **name))
        {
            return Err(too_new(TooNew::Unknown(name.clone())));
        }
        if count > self.migrations.len() {
            return Err(too_new(TooNew::Ahead));
        }
        let disagree = || StoreError::SchemaNamesDisagree {
            version,
            names: names.len(),
        };
        let numbered: Vec<&'static str> = self
            .migrations
            .iter()
            .filter(|migration| migration.is_numbered())
            .map(|migration| migration.name)
            .collect();
        let timed = names
            .iter()
            .filter(|name| !numbered.contains(&name.as_str()))
            .count();
        let by_count = count.checked_sub(timed).ok_or_else(disagree)?;
        let unrecorded: Vec<&'static str> = numbered
            .get(..by_count)
            .ok_or_else(|| too_new(TooNew::Unnamed))?
            .iter()
            .copied()
            .filter(|name| !names.contains(*name))
            .collect();
        if names.len() + unrecorded.len() != count {
            return Err(disagree());
        }
        let next = if unrecorded.is_empty() {
            self.migrations
                .iter()
                .find(|migration| !names.contains(migration.name))
                .map_or(Step::Done, |migration| Step::Apply(*migration))
        } else {
            Step::Record(unrecorded)
        };
        Ok(Schema { version, next })
    }

    /// The table `migration` rebuilds, if it does.
    fn rebuilt_by(&self, migration: Migration) -> Option<&'static str> {
        self.rebuilds
            .iter()
            .find(|(name, _)| *name == migration.name)
            .map(|(_, table)| *table)
    }

    /// Brings the store on `conn` to this catalog, as [`migrate`] does for this build's.
    pub(crate) fn migrate(&self, conn: &mut Connection) -> Result<i64, StoreError> {
        loop {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let schema = self.read(&tx)?;
            match schema.next {
                Step::Done => return Ok(schema.version),
                Step::Record(names) => {
                    for name in names {
                        record(&tx, name, false)?;
                    }
                    tx.commit()?;
                }
                Step::Apply(migration) => {
                    if let Some(table) = self.rebuilt_by(migration) {
                        drop(tx);
                        self.rebuild(conn, migration, table)?;
                    } else {
                        tx.execute_batch(migration.sql)
                            .and_then(|()| finish(tx, migration, schema.version))
                            .map_err(|source| failed(migration, source))?;
                    }
                }
            }
        }
    }

    /// Applies `migration`, which rebuilds `table`, with foreign keys off, refusing it when a row of the rebuilt table
    /// points at nothing, and turns foreign keys back to what they were. Does nothing when another process got there first.
    fn rebuild(
        &self,
        conn: &mut Connection,
        migration: Migration,
        table: &'static str,
    ) -> Result<(), StoreError> {
        let keys_on: bool = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
        conn.pragma_update(None, "foreign_keys", false)?;
        let applied = (|| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let schema = self.read(&tx)?;
            if schema.next != Step::Apply(migration) {
                return Ok(());
            }
            tx.execute_batch(migration.sql)
                .map_err(|source| failed(migration, source))?;
            let dangling: i64 = tx.query_row(
                &format!("SELECT count(*) FROM pragma_foreign_key_check('{table}')"),
                [],
                |row| row.get(0),
            )?;
            if dangling > 0 {
                return Err(StoreError::DanglingRows {
                    migration: migration.name,
                    table,
                    dangling,
                });
            }
            finish(tx, migration, schema.version).map_err(|source| failed(migration, source))
        })();
        conn.pragma_update(None, "foreign_keys", keys_on)?;
        applied
    }
}

/// Records `migration`, raises the count and commits, all in the transaction that ran its SQL.
fn finish(tx: Transaction<'_>, migration: Migration, version: i64) -> rusqlite::Result<()> {
    record(&tx, migration.name, true)?;
    tx.pragma_update(None, "user_version", version + 1)?;
    tx.commit()
}

const fn failed(migration: Migration, source: rusqlite::Error) -> StoreError {
    StoreError::MigrationFailed {
        migration: migration.name,
        source,
    }
}

/// Writes one name, creating the table on first use; `applied_at` stays empty for a migration applied before names were
/// kept, whose time nobody recorded.
fn record(conn: &Connection, name: &str, applied_now: bool) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (name TEXT PRIMARY KEY NOT NULL, applied_at TEXT)",
    )?;
    let at = if applied_now { NOW } else { "NULL" };
    conn.execute(
        &format!("INSERT INTO schema_migrations (name, applied_at) VALUES (?1, {at})"),
        [name],
    )?;
    Ok(())
}

fn recorded_names(conn: &Connection) -> Result<BTreeSet<String>, StoreError> {
    let kept = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !kept {
        return Ok(BTreeSet::new());
    }
    let mut statement = conn.prepare("SELECT name FROM schema_migrations")?;
    let names = statement.query_map([], |row| row.get(0))?;
    Ok(names.collect::<Result<_, _>>()?)
}

/// Applies the migrations the store has no record of, in the order of [`MIGRATIONS`], each in its own immediate
/// transaction with its name and the raised count; returns the count.
///
/// A migration that reached `master` after one with a later name is applied after it here and before it in a new store.
/// The store is read again inside each transaction, so two processes opening one at once never apply the same migration
/// twice: the second waits for the first and then finds it done. A store that has only the count gets the names it
/// stands for first, in one transaction of their own.
///
/// # Errors
///
/// Returns [`StoreError::SchemaTooNew`] when the store has a migration this build does not know,
/// [`StoreError::SchemaNamesDisagree`] when its count is lower than its names explain, or
/// [`StoreError::MigrationFailed`] or [`StoreError::DanglingRows`] with the migration that failed and was rolled back.
pub fn migrate(conn: &mut Connection) -> Result<i64, StoreError> {
    CATALOG.migrate(conn)
}

/// Whether a store at `version`, as [`schema_version`] returns it, lacks a migration of this build.
pub(crate) fn is_behind(version: i64) -> bool {
    usize::try_from(version).is_ok_and(|applied| applied < MIGRATIONS.len())
}

/// The version of the store on `conn`, once its names are found to fit this build. Only reads.
///
/// # Errors
///
/// As [`migrate`], but for the failing migration.
pub(crate) fn schema_version(conn: &Connection) -> Result<i64, StoreError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?;
    Ok(CATALOG.read(&tx)?.version)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    const fn named(name: &'static str, sql: &'static str) -> Migration {
        Migration { name, sql }
    }

    const BASE: Migration = named(
        "0001_base",
        "CREATE TABLE parents (id INTEGER PRIMARY KEY, word TEXT);
         CREATE TABLE children (id INTEGER PRIMARY KEY, parent INTEGER REFERENCES parents (id));
         CREATE TABLE ran (what TEXT);",
    );
    const SECOND: Migration = named("0002_second", "INSERT INTO ran VALUES ('second');");
    const EARLY: Migration = named("20260101t0000_early", "INSERT INTO ran VALUES ('early');");
    const LATE: Migration = named("20260201t0000_late", "INSERT INTO ran VALUES ('late');");
    const BROKEN: Migration = named(
        "20260301t0000_broken",
        "INSERT INTO ran VALUES ('broken'); INSERT INTO nowhere VALUES (1);",
    );
    const REBUILD: Migration = named(
        "20260301t0000_rebuild",
        "CREATE TABLE parents_new (id INTEGER PRIMARY KEY, word TEXT NOT NULL);
         INSERT INTO parents_new SELECT id, word FROM parents;
         DROP TABLE parents;
         ALTER TABLE parents_new RENAME TO parents;",
    );
    const REBUILD_CHILDREN: Migration = named(
        "20260401t0000_rebuild_children",
        "CREATE TABLE children_new (id INTEGER PRIMARY KEY, parent INTEGER REFERENCES parents (id));
         INSERT INTO children_new SELECT id, parent + 100 FROM children;
         DROP TABLE children;
         ALTER TABLE children_new RENAME TO children;",
    );
    const BROKEN_REBUILD: Migration = named(
        "20260401t0000_broken_rebuild",
        "INSERT INTO ran VALUES ('broken'); DROP TABLE nowhere;",
    );
    const TEST_REBUILDS: &[(&str, &str)] = &[
        (BROKEN_REBUILD.name, "parents"),
        (REBUILD.name, "parents"),
        (REBUILD_CHILDREN.name, "children"),
    ];

    const fn knowing(migrations: &'static [Migration]) -> Catalog {
        Catalog {
            migrations,
            rebuilds: TEST_REBUILDS,
        }
    }

    const NUMBERED: Catalog = knowing(&[BASE, SECOND]);

    fn database() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        conn
    }

    /// A store as a build that kept only the count left it, with a row of its own.
    fn count_only(migrations: &[Migration]) -> Connection {
        let conn = database();
        for migration in migrations {
            conn.execute_batch(migration.sql).unwrap();
        }
        conn.pragma_update(
            None,
            "user_version",
            i64::try_from(migrations.len()).unwrap(),
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO parents VALUES (7, 'kept'); INSERT INTO children VALUES (1, 7);",
        )
        .unwrap();
        conn
    }

    fn texts(conn: &Connection, sql: &str) -> Vec<String> {
        conn.prepare(sql)
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn version(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn names(conn: &Connection) -> Vec<String> {
        recorded_names(conn).unwrap().into_iter().collect()
    }

    /// The version, the schema and the rows of every table but `schema_migrations`.
    fn everything_else(conn: &Connection) -> (i64, Vec<String>) {
        let mut all = texts(
            conn,
            "SELECT name || ' ' || coalesce(sql, '') FROM sqlite_master
             WHERE tbl_name <> 'schema_migrations' ORDER BY name",
        );
        for sql in [
            "SELECT id || ' ' || word FROM parents ORDER BY id",
            "SELECT id || ' ' || parent FROM children ORDER BY id",
            "SELECT what FROM ran ORDER BY rowid",
        ] {
            all.extend(texts(conn, sql));
        }
        (version(conn), all)
    }

    /// Everything, for the tests that nothing was written.
    fn everything(conn: &Connection) -> ((i64, Vec<String>), Vec<String>) {
        (everything_else(conn), names(conn))
    }

    #[test]
    fn a_new_store_gets_every_migration_with_its_name_and_time() {
        let mut conn = database();
        let known = knowing(&[BASE, SECOND, EARLY, LATE]);
        assert_eq!(known.migrate(&mut conn).unwrap(), 4);
        assert_eq!(version(&conn), 4);
        assert_eq!(
            texts(&conn, "SELECT what FROM ran"),
            ["second", "early", "late"]
        );
        assert_eq!(
            texts(
                &conn,
                "SELECT name FROM schema_migrations WHERE applied_at IS NOT NULL ORDER BY rowid"
            ),
            [BASE.name, SECOND.name, EARLY.name, LATE.name]
        );
    }

    #[test]
    fn a_store_with_only_the_count_gets_its_names_and_nothing_else_changes() {
        let mut conn = count_only(NUMBERED.migrations);
        let before = everything_else(&conn);
        assert_eq!(NUMBERED.migrate(&mut conn).unwrap(), 2);
        assert_eq!(everything_else(&conn), before);
        assert_eq!(names(&conn), [BASE.name, SECOND.name]);
        assert_eq!(
            texts(
                &conn,
                "SELECT name FROM schema_migrations WHERE applied_at IS NOT NULL"
            ),
            Vec::<String>::new(),
            "nobody knows when they were applied"
        );
        NUMBERED.migrate(&mut conn).unwrap();
        assert_eq!(names(&conn).len(), 2, "a second open adds nothing");
    }

    #[test]
    fn an_older_store_with_only_the_count_is_named_and_then_migrated() {
        let mut conn = count_only(&[BASE]);
        let known = knowing(&[BASE, SECOND, EARLY]);
        assert_eq!(known.migrate(&mut conn).unwrap(), 3);
        assert_eq!(texts(&conn, "SELECT what FROM ran"), ["second", "early"]);
        assert_eq!(
            texts(
                &conn,
                "SELECT name FROM schema_migrations WHERE applied_at IS NULL"
            ),
            [BASE.name]
        );
        assert_eq!(texts(&conn, "SELECT word FROM parents"), ["kept"]);
    }

    #[test]
    fn a_named_store_that_a_count_only_build_migrated_further_gets_the_missing_names() {
        let mut conn = count_only(&[BASE]);
        knowing(&[BASE]).migrate(&mut conn).unwrap();
        conn.execute_batch(SECOND.sql).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        assert_eq!(NUMBERED.migrate(&mut conn).unwrap(), 2);
        assert_eq!(names(&conn), [BASE.name, SECOND.name]);
        assert_eq!(
            texts(&conn, "SELECT what FROM ran"),
            ["second"],
            "not run again"
        );
    }

    #[test]
    fn a_recording_that_fails_half_way_leaves_the_store_as_it_was() {
        let mut conn = count_only(NUMBERED.migrations);
        conn.execute_batch(
            "CREATE TABLE schema_migrations (name TEXT PRIMARY KEY NOT NULL, applied_at TEXT);
             CREATE TRIGGER refuse BEFORE INSERT ON schema_migrations WHEN NEW.name = '0002_second'
                 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .unwrap();
        let before = everything(&conn);
        assert!(NUMBERED.migrate(&mut conn).is_err());
        assert_eq!(everything(&conn), before);
        assert_eq!(
            names(&conn),
            Vec::<String>::new(),
            "not even the first name"
        );
    }

    #[test]
    fn a_migration_that_lands_late_with_an_earlier_name_is_applied_once() {
        let mut conn = database();
        knowing(&[BASE, SECOND, LATE]).migrate(&mut conn).unwrap();
        let known = knowing(&[BASE, SECOND, EARLY, LATE]);
        for _ in 0..2 {
            assert_eq!(known.migrate(&mut conn).unwrap(), 4);
            assert_eq!(
                texts(&conn, "SELECT what FROM ran"),
                ["second", "late", "early"]
            );
        }
    }

    #[test]
    fn an_unknown_name_is_too_new_at_any_count_and_nothing_is_written() {
        let mut conn = database();
        knowing(&[BASE, SECOND, LATE]).migrate(&mut conn).unwrap();
        let before = everything(&conn);
        for known in [
            knowing(&[BASE, SECOND]),
            knowing(&[BASE, SECOND, EARLY]),
            knowing(&[BASE, SECOND, EARLY, BROKEN]),
        ] {
            let error = known.migrate(&mut conn).unwrap_err();
            assert!(
                matches!(&error, StoreError::SchemaTooNew { found: 3, cause: TooNew::Unknown(name), .. } if name == LATE.name),
                "{error}"
            );
            let text = error.to_string();
            assert!(
                text.contains(LATE.name) && text.contains("headwork restore"),
                "{text}"
            );
            assert_eq!(everything(&conn), before);
        }
    }

    #[test]
    fn a_count_above_every_known_migration_without_an_unknown_name_is_ahead() {
        let mut never_named = count_only(&[BASE, SECOND]);
        let error = knowing(&[BASE]).migrate(&mut never_named).unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::SchemaTooNew {
                    cause: TooNew::Ahead,
                    ..
                }
            ),
            "{error}"
        );
        assert!(
            error.to_string().contains("version 2, newer than the 1"),
            "{error}"
        );
    }

    #[test]
    fn a_count_that_the_numbered_migrations_cannot_explain_is_too_new() {
        let other_numbered = named("0003_other", "INSERT INTO ran VALUES ('other');");
        let known = knowing(&[BASE, SECOND, EARLY]);
        let mut never_named = count_only(&[BASE, SECOND, other_numbered]);
        let mut named_before = count_only(&[BASE, SECOND]);
        NUMBERED.migrate(&mut named_before).unwrap();
        named_before.pragma_update(None, "user_version", 3).unwrap();
        for conn in [&mut never_named, &mut named_before] {
            let before = everything(conn);
            let error = known.migrate(conn).unwrap_err();
            assert!(
                matches!(
                    error,
                    StoreError::SchemaTooNew {
                        found: 3,
                        known: 3,
                        cause: TooNew::Unnamed
                    }
                ),
                "{error}"
            );
            assert_eq!(everything(conn), before);
        }
    }

    #[test]
    fn a_count_below_the_names_is_refused() {
        let mut conn = database();
        let known = knowing(&[BASE, SECOND, EARLY]);
        known.migrate(&mut conn).unwrap();
        for version in [0, 2] {
            conn.pragma_update(None, "user_version", version).unwrap();
            let error = known.migrate(&mut conn).unwrap_err();
            assert!(
                matches!(error, StoreError::SchemaNamesDisagree { names: 3, .. }),
                "{version}: {error}"
            );
        }
    }

    #[test]
    fn a_failing_migration_leaves_neither_its_name_nor_a_raised_count() {
        for (known, broken) in [
            (knowing(&[BASE, SECOND, BROKEN]), BROKEN),
            (knowing(&[BASE, SECOND, BROKEN_REBUILD]), BROKEN_REBUILD),
        ] {
            let mut conn = database();
            NUMBERED.migrate(&mut conn).unwrap();
            let before = everything(&conn);
            let error = known.migrate(&mut conn).unwrap_err();
            assert!(
                matches!(error, StoreError::MigrationFailed { migration, .. } if migration == broken.name),
                "{error}"
            );
            let text = error.to_string();
            assert!(
                text.contains(broken.name) && text.contains("nowhere"),
                "{text}"
            );
            assert_eq!(everything(&conn), before);
        }
    }

    #[test]
    fn a_rebuild_is_found_by_name_and_keeps_the_rows_that_reference_the_table() {
        let mut conn = count_only(NUMBERED.migrations);
        let known = knowing(&[BASE, SECOND, EARLY, REBUILD]);
        assert_eq!(known.migrate(&mut conn).unwrap(), 4);
        assert_eq!(names(&conn).len(), 4);
        assert_eq!(texts(&conn, "SELECT parent || '' FROM children"), ["7"]);
        let keys_on: bool = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert!(keys_on, "foreign keys are back on");
    }

    #[test]
    fn a_rebuild_that_leaves_dangling_rows_is_rolled_back_and_named() {
        let mut conn = count_only(NUMBERED.migrations);
        NUMBERED.migrate(&mut conn).unwrap();
        let before = everything(&conn);
        let error = knowing(&[BASE, SECOND, REBUILD_CHILDREN])
            .migrate(&mut conn)
            .unwrap_err();
        assert!(
            matches!(error, StoreError::DanglingRows { migration, table: "children", dangling: 1 }
                if migration == REBUILD_CHILDREN.name),
            "{error}"
        );
        assert_eq!(everything(&conn), before);
    }

    #[test]
    fn every_rebuild_names_a_migration() {
        for (name, _) in REBUILDS {
            assert!(
                MIGRATIONS.iter().any(|migration| migration.name == *name),
                "{name}"
            );
        }
    }
}
