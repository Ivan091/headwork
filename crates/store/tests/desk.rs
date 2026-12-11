//! The desk role in the store: the migration that admits it, its session rows, its usage rows and the board's `desk`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork_core::usage::{Tokens, UsageLine};
use headwork_core::{Actor, Role, UsageGroup, UsageRole};
use headwork_store::{
    FileMark, MIGRATIONS, NewSession, SessionRow, Store, UsageBatch, UsageQuery, UsageTag,
};

fn session(id: &str, role: Role, name: &str) -> NewSession {
    NewSession {
        id: id.to_owned(),
        task_id: None,
        role,
        rc_name: name.to_owned(),
        host: "wmux".to_owned(),
        host_workspace: None,
        host_surface: None,
    }
}

fn desk_row(id: &str) -> NewSession {
    session(id, Role::Desk, "desk")
}

fn ids(rows: Vec<SessionRow>) -> Vec<String> {
    rows.into_iter().map(|row| row.id).collect()
}

fn now() -> String {
    rusqlite::Connection::open_in_memory()
        .unwrap()
        .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn usage_line(message: &str) -> UsageLine {
    UsageLine {
        message_id: message.to_owned(),
        at: now(),
        model: "claude-opus-5-5".to_owned(),
        effort: None,
        speed: None,
        service_tier: None,
        cwd: None,
        tokens: Tokens {
            input: 11,
            ..Tokens::default()
        },
    }
}

#[test]
fn a_store_made_before_the_desk_upgrades_and_then_takes_desk_rows() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let before = MIGRATIONS.len() - 1;
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    for sql in &MIGRATIONS[..before] {
        conn.execute_batch(sql).unwrap();
    }
    conn.execute(
        "INSERT INTO sessions (id, role, rc_name, runtime, host, state, started_at)
         VALUES ('old-console', 'console', 'console', 'pane', 'wmux', 'live', datetime('now'))",
        [],
    )
    .unwrap();
    let refused = conn.execute(
        "INSERT INTO sessions (id, role, rc_name, runtime, host, state, started_at)
         VALUES ('too-early', 'desk', 'desk', 'pane', 'wmux', 'live', datetime('now'))",
        [],
    );
    assert!(refused.is_err(), "the old schema does not know the desk");
    conn.pragma_update(None, "user_version", i64::try_from(before).unwrap())
        .unwrap();
    drop(conn);

    let mut store = Store::open(&path).unwrap();

    assert_eq!(
        ids(store.live_console_sessions().unwrap()),
        vec!["old-console".to_owned()],
        "the console row survived the rebuild"
    );
    store.record_session(&desk_row("d-1"), Actor::User).unwrap();
    assert_eq!(
        ids(store.live_sessions_of(Role::Desk).unwrap()),
        vec!["d-1".to_owned()]
    );
    let tag = store.usage_tag("d-1").unwrap().unwrap();
    store
        .record_usage(&UsageBatch {
            path: "d-1.jsonl",
            session_id: "d-1",
            agent_id: None,
            agent_meta: None,
            tag,
            dir: "/home/desk",
            lines: &[usage_line("m1")],
            mark: FileMark {
                read_to: 1,
                size: 1,
                mtime_ms: 1,
            },
        })
        .unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM usage WHERE role = 'desk'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    conn.execute(
        "INSERT INTO usage_daily (day, session_id, role, dir, model, responses, input, cache_write_5m, cache_write_1h,
             cache_read, output, thinking, web_searches, web_fetches)
         VALUES (date('now'), 'd-1', 'desk', '/home/desk', 'opus', 1, 1, 0, 0, 0, 0, 0, 0, 0)",
        [],
    )
    .unwrap();
    let daily: i64 = conn
        .query_row(
            "SELECT count(*) FROM usage_daily WHERE role = 'desk'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((rows, daily), (1, 1), "a desk usage row in both tables");
}

#[test]
fn a_fresh_store_takes_a_desk_session_without_a_task() {
    let mut store = Store::open_in_memory().unwrap();
    store.record_session(&desk_row("d-1"), Actor::User).unwrap();
    let (_, task) = store.session("d-1").unwrap().unwrap();
    assert_eq!(task, None, "no task");
    assert!(
        store.live_console_sessions().unwrap().is_empty(),
        "a desk is not a console"
    );
}

#[test]
fn desk_usage_is_summed_under_the_desk_role() {
    let mut store = Store::open_in_memory().unwrap();
    store.record_session(&desk_row("d-1"), Actor::User).unwrap();
    let tag = store.usage_tag("d-1").unwrap().unwrap();
    assert_eq!(
        tag,
        UsageTag {
            task: None,
            role: UsageRole::Desk
        },
        "the tag"
    );
    store
        .record_usage(&UsageBatch {
            path: "d-1.jsonl",
            session_id: "d-1",
            agent_id: None,
            agent_meta: None,
            tag,
            dir: "/home/desk",
            lines: &[usage_line("m1")],
            mark: FileMark {
                read_to: 1,
                size: 1,
                mtime_ms: 1,
            },
        })
        .unwrap();
    let totals = store
        .usage_totals(&UsageQuery {
            by: UsageGroup::Role,
            since: None,
            tasks: None,
            unmanaged: false,
        })
        .unwrap();
    let keys: Vec<(&str, u64)> = totals
        .iter()
        .map(|t| (t.key.as_str(), t.tokens.input))
        .collect();
    assert_eq!(keys, vec![("desk", 11)], "{keys:?}");
}

#[test]
fn the_board_lists_live_desks_apart_from_consoles_and_continue_finds_the_newest_ended_desk() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .record_session(&session("c-1", Role::Console, "console"), Actor::User)
        .unwrap();
    store.record_session(&desk_row("d-1"), Actor::User).unwrap();
    store.session_ended("d-1", Some(0)).unwrap();
    store
        .record_session(&session("d-2", Role::Desk, "desk"), Actor::User)
        .unwrap();
    store
        .record_session(&session("d-3", Role::Desk, "desk-2"), Actor::User)
        .unwrap();
    let board = store.board(false).unwrap();
    assert_eq!(ids(board.desk), vec!["d-3".to_owned(), "d-2".to_owned()]);
    assert_eq!(ids(board.console), vec!["c-1".to_owned()]);
    assert_eq!(
        store
            .last_ended_session_of(Role::Desk)
            .unwrap()
            .map(|row| row.id),
        Some("d-1".to_owned())
    );
    assert_eq!(
        store
            .last_ended_console_session()
            .unwrap()
            .map(|row| row.id),
        None,
        "the console has none ended"
    );
}
