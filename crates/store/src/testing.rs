//! Stores as earlier builds left them, for the tests of this crate and of the binary.

use rusqlite::Connection;

use crate::error::StoreError;
use crate::migrate::{CATALOG, Catalog, MIGRATIONS, Migration};

/// The newest migration, so `store_before(conn, newest_migration())` is one behind this build.
///
/// # Errors
///
/// Returns [`StoreError::UnknownMigration`] when there is none.
pub fn newest_migration() -> Result<&'static str, StoreError> {
    MIGRATIONS
        .last()
        .map(|migration| migration.name)
        .ok_or_else(|| StoreError::UnknownMigration("the newest".to_owned()))
}

/// Applies every migration before `name` to the empty database on `conn` and returns the store's version.
///
/// A store with numbered migrations only has no recorded names, as the builds that knew no others left it.
///
/// # Errors
///
/// Returns [`StoreError::UnknownMigration`] for a name that is not in [`MIGRATIONS`], or the error of a migration.
pub fn store_before(conn: &mut Connection, name: &str) -> Result<i64, StoreError> {
    let (before, rest) = MIGRATIONS.split_at(position(name)?);
    let version = Catalog {
        migrations: before,
        ..CATALOG
    }
    .migrate(conn)?;
    if rest.first().is_some_and(Migration::is_numbered) {
        forget_names(conn)?;
    }
    Ok(version)
}

/// Takes the record of `name` and every later migration off the store on `conn`, whose tables the test has put back to
/// what they were, and returns the store's version.
///
/// # Errors
///
/// As [`store_before`].
pub fn rewind_before(conn: &Connection, name: &str) -> Result<i64, StoreError> {
    let (before, undone) = MIGRATIONS.split_at(position(name)?);
    for migration in undone {
        conn.execute(
            "DELETE FROM schema_migrations WHERE name = ?1",
            [migration.name],
        )?;
    }
    let version = i64::try_from(before.len()).unwrap_or(i64::MAX);
    conn.pragma_update(None, "user_version", version)?;
    Ok(version)
}

/// Drops the names a store keeps, leaving the count: the store of a build that kept no names.
///
/// # Errors
///
/// Returns the SQLite error.
fn forget_names(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch("DROP TABLE IF EXISTS schema_migrations")?;
    Ok(())
}

fn position(name: &str) -> Result<usize, StoreError> {
    MIGRATIONS
        .iter()
        .position(|migration| migration.name == name)
        .ok_or_else(|| StoreError::UnknownMigration(name.to_owned()))
}
