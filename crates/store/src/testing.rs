//! Stores as earlier builds left them, for the tests of this crate and of the binary (the cargo feature `testing`).

use rusqlite::Connection;

use crate::error::StoreError;
use crate::migrate::{CATALOG, Catalog, MIGRATIONS, Migration};

/// Why an older store could not be built.
#[derive(Debug, thiserror::Error)]
pub enum TestingError {
    /// No migration has this name.
    #[error("no migration `{0}`")]
    UnknownMigration(String),
    /// A migration failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// SQLite failed.
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// The newest migration, so `store_before(conn, newest_migration()?)` is one behind this build.
///
/// # Errors
///
/// Returns [`TestingError::UnknownMigration`] when there is none.
pub fn newest_migration() -> Result<&'static str, TestingError> {
    MIGRATIONS
        .last()
        .map(|migration| migration.name)
        .ok_or_else(|| TestingError::UnknownMigration("the newest".to_owned()))
}

/// Applies every migration before `name` to the empty database on `conn` and returns the store's version.
///
/// While these are numbered migrations only, the store has no recorded names, as the builds that knew no others left it.
///
/// # Errors
///
/// Returns [`TestingError::UnknownMigration`] for a name that is not in [`MIGRATIONS`], or the error of a migration.
pub fn store_before(conn: &mut Connection, name: &str) -> Result<i64, TestingError> {
    let index = MIGRATIONS
        .iter()
        .position(|migration| migration.name == name)
        .ok_or_else(|| TestingError::UnknownMigration(name.to_owned()))?;
    build(conn, MIGRATIONS.split_at(index).0)
}

/// Applies every numbered migration: the store the builds that kept no names left, with its version and no names.
///
/// # Errors
///
/// Returns the error of a migration.
pub fn count_only_store(conn: &mut Connection) -> Result<i64, TestingError> {
    let numbered = MIGRATIONS.partition_point(Migration::is_numbered);
    build(conn, MIGRATIONS.split_at(numbered).0)
}

fn build(conn: &mut Connection, migrations: &'static [Migration]) -> Result<i64, TestingError> {
    let version = Catalog {
        migrations,
        ..CATALOG
    }
    .migrate(conn)?;
    if migrations.iter().all(Migration::is_numbered) {
        conn.execute_batch("DROP TABLE IF EXISTS schema_migrations")?;
    }
    Ok(version)
}
