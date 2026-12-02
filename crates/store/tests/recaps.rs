//! Migration 0044, which widens the recap kinds by rebuilding the `recaps` table, on a database that already holds
//! recaps of every earlier kind.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_store::{MIGRATIONS, migrate};

/// One recap row: id, task, session, park, kind, body, created.
type Row = (
    i64,
    Option<i64>,
    Option<String>,
    Option<i64>,
    String,
    String,
    String,
);

#[test]
fn migration_0044_keeps_every_recap_and_accepts_the_compact_kind() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let before = MIGRATIONS
        .iter()
        .position(|sql| sql.contains("CREATE TABLE recaps_new"))
        .unwrap();
    for (number, sql) in MIGRATIONS.iter().take(before).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');
         INSERT INTO tasks (project, slug, kind, state, model, brief_path, queued_at, updated_at)
             VALUES ('demo', 'a', 'task', 'working', 'haiku', 'b.md', 'now', 'now');
         INSERT INTO parks (id, started_at, deadline) VALUES (7, 'p', 'd');
         INSERT INTO recaps (id, task_id, session_id, park_id, kind, body, created_at) VALUES
             (3, 1, 's1', 7, 'session', 'own', 't1'),
             (5, 1, 's1', NULL, 'mechanical', 'facts', 't2'),
             (8, 1, NULL, NULL, 'close', 'closed', 't3'),
             (9, NULL, 'orch', NULL, 'interrupted', 'gone', 't4');",
    )
    .unwrap();
    let rows = |conn: &rusqlite::Connection| -> Vec<Row> {
        conn.prepare("SELECT id, task_id, session_id, park_id, kind, body, created_at FROM recaps ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let kept = rows(&conn);
    assert!(
        conn.execute_batch(
            "INSERT INTO recaps (task_id, session_id, kind, body, created_at) VALUES (1, 's1', 'compact', 'x', 't')"
        )
        .is_err(),
        "the old check refuses compact"
    );
    migrate(&mut conn).unwrap();
    assert_eq!(rows(&conn), kept, "every row, id and link kept");
    conn.execute_batch(
        "INSERT INTO recaps (task_id, session_id, kind, body, created_at) VALUES (1, 's1', 'compact', 'x', 't5')",
    )
    .unwrap();
    assert!(
        conn.execute_batch(
            "INSERT INTO recaps (task_id, session_id, kind, body, created_at) VALUES (1, 's1', 'other', 'x', 't')"
        )
        .is_err(),
        "the check still holds"
    );
    let index: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'recaps_task'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(index, 1, "the index is back");
}
