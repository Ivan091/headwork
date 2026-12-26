//! Stores as earlier builds left them, for the tests of this crate and of the binary (the cargo feature `testing`).
//!
//! These are fixtures: they panic instead of returning an error.

#![expect(clippy::panic, reason = "a failed fixture should fail the test loudly")]

use rusqlite::Connection;

use crate::migrate::{CATALOG, Catalog, MIGRATIONS, Migration};

/// The newest migration, so `store_before(conn, newest_migration())` is one behind this build.
///
/// # Panics
///
/// Panics when there is none.
#[must_use]
pub fn newest_migration() -> &'static str {
    MIGRATIONS
        .last()
        .map_or_else(|| panic!("no migrations"), |migration| migration.name)
}

/// Applies every migration before `name` to the empty database on `conn` and returns the store's version.
///
/// While these are numbered migrations only, the store has no recorded names, as the builds that knew no others left it.
///
/// # Panics
///
/// Panics when no migration has this name, or one fails.
pub fn store_before(conn: &mut Connection, name: &str) -> i64 {
    let index = MIGRATIONS
        .iter()
        .position(|migration| migration.name == name)
        .unwrap_or_else(|| panic!("no migration `{name}`"));
    build(conn, MIGRATIONS.split_at(index).0)
}

/// Applies every numbered migration: the store the builds that kept no names left, with its version and no names.
///
/// # Panics
///
/// Panics when a migration fails.
pub fn count_only_store(conn: &mut Connection) -> i64 {
    let numbered = MIGRATIONS.partition_point(Migration::is_numbered);
    build(conn, MIGRATIONS.split_at(numbered).0)
}

fn build(conn: &mut Connection, migrations: &'static [Migration]) -> i64 {
    let version = Catalog {
        migrations,
        ..CATALOG
    }
    .migrate(conn)
    .unwrap_or_else(|error| panic!("{error}"));
    if migrations.iter().all(Migration::is_numbered) {
        conn.execute_batch("DROP TABLE IF EXISTS schema_migrations")
            .unwrap_or_else(|error| panic!("{error}"));
    }
    version
}
