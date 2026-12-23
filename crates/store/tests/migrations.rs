//! The record of migration notes: settling, replacing, per-repository reads and the events.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::Actor;
use headwork_core::migrate::Settled;
use headwork_store::{EVENT_MIGRATION_APPLIED, EVENT_MIGRATION_SKIPPED, EventFilter, Store};

fn kinds(store: &Store) -> Vec<String> {
    store
        .events(EventFilter {
            task: None,
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .filter(|kind| kind.starts_with("migration-"))
        .collect()
}

#[test]
fn a_settled_note_is_read_back_for_its_repository_only() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .settle_migration(
            "headwork",
            "a",
            Settled::Applied,
            "out",
            "check passed",
            Actor::Worker,
        )
        .unwrap();
    store
        .settle_migration(
            "headwork",
            "b",
            Settled::Skipped,
            "",
            "not needed",
            Actor::User,
        )
        .unwrap();
    store
        .settle_migration(
            "me-sim",
            "a",
            Settled::Skipped,
            "",
            "other repo",
            Actor::User,
        )
        .unwrap();
    let headwork = store.settled_migrations("headwork").unwrap();
    assert_eq!(headwork.get("a"), Some(&Settled::Applied), "a applied");
    assert_eq!(headwork.get("b"), Some(&Settled::Skipped), "b skipped");
    assert_eq!(
        store.settled_migrations("me-sim").unwrap().get("a"),
        Some(&Settled::Skipped),
        "same id in another repository"
    );
    assert!(
        store.settled_migrations("none").unwrap().is_empty(),
        "no record"
    );
}

#[test]
fn settling_again_replaces_the_record() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .settle_migration("r", "a", Settled::Skipped, "", "first", Actor::User)
        .unwrap();
    store
        .settle_migration("r", "a", Settled::Applied, "done", "second", Actor::Worker)
        .unwrap();
    let row = store.migration_row("r", "a").unwrap().unwrap();
    assert!(
        store.migration_row("r", "b").unwrap().is_none(),
        "no record"
    );
    assert_eq!(row.state, Settled::Applied, "state");
    assert_eq!(row.output, "done", "output");
    assert_eq!(row.reason, "second", "reason");
}

#[test]
fn each_settlement_is_logged() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .settle_migration("r", "a", Settled::Applied, "", "", Actor::Worker)
        .unwrap();
    store
        .settle_migration("r", "b", Settled::Skipped, "", "no", Actor::Worker)
        .unwrap();
    assert_eq!(
        kinds(&store),
        [EVENT_MIGRATION_APPLIED, EVENT_MIGRATION_SKIPPED],
        "events in order"
    );
}

#[test]
fn migration_0061_drops_the_integration_tables_and_column_of_a_database_that_has_rows_in_them() {
    use headwork_store::{MIGRATIONS, migrate};
    use rusqlite::Connection;

    let mut conn = Connection::open_in_memory().unwrap();
    for sql in &MIGRATIONS[..60] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", 60).unwrap();
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    conn.execute_batch(
        "INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at, integration)
             VALUES (1, 'demo', 'an epic', 'backlog', 'agent', 1, 'long ago', 'long ago', 1);
         INSERT INTO epic_branches (epic_id, project, branch, created_at)
             VALUES (1, 'demo', 'epic-1-an-epic', 'long ago');
         INSERT INTO task_bases (task_id, epic_id, base_branch, created_at)
             VALUES (7, 1, 'epic-1-an-epic', 'long ago');",
    )
    .unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    assert_eq!(
        migrate(&mut conn).unwrap(),
        i64::try_from(MIGRATIONS.len()).unwrap()
    );
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('epic_branches', 'task_bases', 'task_bases_by_epic')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0, "the tables and the index are gone");
    let column: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('backlog_items') WHERE name = 'integration'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(column, 0, "the column is gone");
    let text: String = conn
        .query_row("SELECT text FROM backlog_items WHERE id = 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(text, "an epic", "the item itself stays");
}

#[test]
fn a_fresh_store_has_none_of_the_dropped_table_or_columns() {
    use headwork_store::migrate;
    use rusqlite::Connection;

    let mut conn = Connection::open_in_memory().unwrap();
    migrate(&mut conn).unwrap();
    let table: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'rules'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(table, 0, "the rules table is gone");
    for (table, column) in [
        ("tasks", "handoff_path"),
        ("worktrees", "head"),
        ("worktrees", "dirty_files"),
        ("parks", "orchestrator_session"),
        ("sessions", "tool_in_flight"),
    ] {
        let found: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                [table, column],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, 0, "{table}.{column} is gone");
    }
}

#[test]
fn migration_0070_rewrites_the_retired_spellings_and_drops_the_backlog_file_table() {
    use headwork_store::{MIGRATIONS, migrate};
    use rusqlite::Connection;

    let mut conn = Connection::open_in_memory().unwrap();
    for sql in &MIGRATIONS[..69] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", 69).unwrap();
    conn.execute_batch(
        "INSERT INTO events (at, actor, type, data) VALUES ('t', 'orchestrator', 'x', '{\"role\":\"orchestrator\"}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'root', 'x', '{\"role\":\"root\"}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'child', 'x', '{\"role\":\"child\"}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'tick', 'x', '{\"role\":\"console\"}');
         INSERT INTO events (at, actor, type, data) VALUES ('t', 'orchestrator', 'x', 'not json');
         INSERT INTO migrations_applied (repo, note_id, state, actor, at) VALUES ('r', 'a', 'applied', 'orchestrator', 't');
         INSERT INTO migrations_applied (repo, note_id, state, actor, at) VALUES ('r', 'b', 'applied', 'root', 't');
         INSERT INTO migrations_applied (repo, note_id, state, actor, at) VALUES ('r', 'c', 'applied', 'child', 't');
         INSERT INTO migrations_applied (repo, note_id, state, actor, at) VALUES ('r', 'd', 'applied', 'user', 't');
         INSERT INTO sessions (id, role, rc_name, runtime, host, state, started_at)
             VALUES ('s1', 'orchestrator', 'root', 'pane', 'zellij', 'ended', 't'),
                    ('s2', 'worker', 'w', 'pane', 'zellij', 'ended', 't'),
                    ('s3', 'console', 'c', 'pane', 'zellij', 'ended', 't');
         INSERT INTO usage_daily (day, session_id, role, dir, model, responses, input, cache_write_5m, cache_write_1h,
                                  cache_read, output, thinking, web_searches, web_fetches)
             VALUES ('d', 's1', 'orchestrator', 'x', 'm', 1, 1, 1, 1, 1, 1, 1, 1, 1),
                    ('d', 's2', 'worker', 'x', 'm', 1, 1, 1, 1, 1, 1, 1, 1, 1);
         INSERT INTO usage (message_id, session_id, role, dir, at, model, input, cache_write_5m, cache_write_1h,
                            cache_read, output, thinking, web_searches, web_fetches)
             VALUES ('m1', 's1', 'orchestrator', 'x', 't', 'm', 1, 1, 1, 1, 1, 1, 1, 1),
                    ('m2', 's2', 'lead', 'x', 't', 'm', 1, 1, 1, 1, 1, 1, 1, 1);",
    )
    .unwrap();
    assert_eq!(
        migrate(&mut conn).unwrap(),
        i64::try_from(MIGRATIONS.len()).unwrap()
    );
    let column = |sql: &str| -> Vec<Option<String>> {
        conn.prepare(sql)
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let text = |items: &[&str]| -> Vec<Option<String>> {
        items.iter().map(|item| Some((*item).to_owned())).collect()
    };
    assert_eq!(
        column("SELECT actor FROM events ORDER BY id"),
        text(&["user", "user", "worker", "tick", "user"])
    );
    assert_eq!(
        column(
            "SELECT json_extract(data, '$.role') FROM events WHERE json_valid(data) ORDER BY id"
        ),
        text(&["worker", "worker", "worker", "console"])
    );
    assert_eq!(
        column("SELECT data FROM events WHERE id = 5"),
        text(&["not json"])
    );
    assert_eq!(
        column("SELECT actor FROM migrations_applied ORDER BY note_id"),
        text(&["user", "user", "worker", "user"])
    );
    assert_eq!(
        column("SELECT role FROM sessions ORDER BY id"),
        text(&["worker", "worker", "console"])
    );
    assert_eq!(
        column("SELECT role FROM usage ORDER BY message_id"),
        text(&["unmanaged", "lead"])
    );
    assert_eq!(
        column("SELECT role FROM usage_daily ORDER BY session_id"),
        text(&["unmanaged", "worker"])
    );
    assert_eq!(
        column("SELECT name FROM sqlite_master WHERE name = 'backlog_files'"),
        Vec::<Option<String>>::new(),
        "the table is gone"
    );
}

#[test]
fn migration_0072_gives_each_edge_a_merged_need_and_refuses_other_words() {
    use headwork_store::MIGRATIONS;
    use rusqlite::Connection;

    let conn = Connection::open_in_memory().unwrap();
    for sql in &MIGRATIONS[..71] {
        conn.execute_batch(sql).unwrap();
    }
    conn.execute_batch(
        "INSERT INTO backlog_items (id, project, text, status, owner, created_at, updated_at, position)
         VALUES (1, 'p', 'a', 'backlog', 'agent', 't', 't', 1), (2, 'p', 'b', 'backlog', 'agent', 't', 't', 2);
         INSERT INTO backlog_deps (item_id, depends_on_id, created_at) VALUES (2, 1, 't');",
    )
    .unwrap();
    conn.execute_batch(MIGRATIONS[71]).unwrap();
    let (needs, installed_at): (String, Option<String>) = conn
        .query_row(
            "SELECT needs, installed_at FROM backlog_deps WHERE item_id = 2",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((needs.as_str(), installed_at), ("merged", None));
    assert!(
        conn.execute("UPDATE backlog_deps SET needs = 'bogus'", [])
            .is_err(),
        "only merged and installed are words"
    );
    conn.execute("UPDATE backlog_deps SET needs = 'installed'", [])
        .unwrap();
}

#[test]
fn the_migration_that_retires_four_finding_rules_resolves_their_open_findings_only() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    let applying = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("'epic-merged-early'"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(applying).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    for (key, rule, resolved) in [
        ("config-stale", "config-stale", None),
        ("config-drift", "config-drift", None),
        ("emm:1", "epic-merged-early", None),
        ("ems:1", "epic-migration-second", None),
        ("emm:0", "epic-merged-early", Some("earlier")),
        ("other", "tick-error", None),
    ] {
        conn.execute(
            "INSERT INTO findings (key, rule, task_id, detail, first_at, resolved_at)
             VALUES (?1, ?2, NULL, '{}', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                     CASE WHEN ?3 IS NULL THEN NULL ELSE strftime('%Y-%m-%dT%H:%M:%fZ', 'now') END)",
            rusqlite::params![key, rule, resolved],
        )
        .unwrap();
    }
    headwork_store::migrate(&mut conn).unwrap();
    let open: Vec<String> = conn
        .prepare("SELECT key FROM findings WHERE resolved_at IS NULL")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(open, ["other"], "only the unretired rule stays open");
    let cleared: i64 = conn
        .query_row(
            "SELECT count(*) FROM events WHERE type = 'finding-cleared' AND actor = 'tick'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cleared, 4, "one event per resolved finding");
    let again = headwork_store::migrate(&mut conn).unwrap();
    assert!(again >= 79, "a second run changes nothing: {again}");
}

#[test]
fn migration_0081_plans_every_existing_item_without_keep() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    let applying = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("backlog_items ADD COLUMN keep"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(applying).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    conn.execute(
        "INSERT INTO backlog_items (project, text, status, owner, position, kind, created_at, updated_at)
         VALUES ('demo', 'Old item', 'backlog', 'agent', 1, 'item', 'now', 'now')",
        [],
    )
    .unwrap();
    headwork_store::migrate(&mut conn).unwrap();
    let keep: i64 = conn
        .query_row("SELECT keep FROM backlog_items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(keep, 0);
}
