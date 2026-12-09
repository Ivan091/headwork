//! The console role in the store: its session rows, its usage rows and the board's `console`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::usage::{Tokens, UsageLine};
use headwork_core::{Actor, Role, UsageGroup, UsageRole};
use headwork_store::{FileMark, NewSession, Store, UsageBatch, UsageQuery, UsageTag};

fn console_row(id: &str) -> NewSession {
    NewSession {
        id: id.to_owned(),
        task_id: None,
        role: Role::Console,
        rc_name: "console".to_owned(),
        host: "wmux".to_owned(),
        host_workspace: None,
        host_surface: None,
    }
}

#[test]
fn a_fresh_store_takes_a_console_session_without_a_task() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .record_session(&console_row("c-1"), Actor::User)
        .unwrap();
    let (_, task) = store.session("c-1").unwrap().unwrap();
    assert_eq!(task, None, "no task");
    assert_eq!(
        store.live_console_session().unwrap().map(|row| row.id),
        Some("c-1".to_owned()),
        "found by its role"
    );
}

#[test]
fn console_usage_is_recorded_and_summed_under_the_console_role() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .record_session(&console_row("c-1"), Actor::User)
        .unwrap();
    let tag = store.usage_tag("c-1").unwrap().unwrap();
    assert_eq!(
        tag,
        UsageTag {
            task: None,
            role: UsageRole::Console
        },
        "the tag"
    );
    let line = UsageLine {
        message_id: "m1".to_owned(),
        at: "2026-12-09T10:00:00Z".to_owned(),
        model: "claude-sonnet-5-5".to_owned(),
        effort: None,
        speed: None,
        service_tier: None,
        cwd: None,
        tokens: Tokens {
            input: 7,
            ..Tokens::default()
        },
    };
    store
        .record_usage(&UsageBatch {
            path: "c-1.jsonl",
            session_id: "c-1",
            agent_id: None,
            agent_meta: None,
            tag,
            dir: "/home/console",
            lines: &[line],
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
    assert_eq!(keys, vec![("console", 7)], "{keys:?}");
}

#[test]
fn the_board_shows_the_live_console_and_drops_it_once_ended() {
    let mut store = Store::open_in_memory().unwrap();
    assert!(store.board(false).unwrap().console.is_none(), "none yet");
    store
        .record_session(&console_row("c-1"), Actor::User)
        .unwrap();
    assert_eq!(
        store.board(false).unwrap().console.map(|row| row.id),
        Some("c-1".to_owned()),
        "live"
    );
    store.session_ended("c-1", Some(0)).unwrap();
    assert!(store.board(false).unwrap().console.is_none(), "ended");
    assert_eq!(
        store.last_console_session().unwrap().map(|row| row.id),
        Some("c-1".to_owned()),
        "still the last one, for --continue"
    );
}

#[test]
fn the_newest_console_row_is_the_live_one() {
    let mut store = Store::open_in_memory().unwrap();
    store
        .record_session(&console_row("c-1"), Actor::User)
        .unwrap();
    store.session_ended("c-1", Some(0)).unwrap();
    store
        .record_session(&console_row("c-2"), Actor::User)
        .unwrap();
    assert_eq!(
        store.live_console_session().unwrap().map(|row| row.id),
        Some("c-2".to_owned())
    );
}
