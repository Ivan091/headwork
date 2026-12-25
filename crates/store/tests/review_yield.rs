//! The review yield record: made at the start, filled at the end, backfilled for older reviews.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork_core::review::{Level, ReviewTrigger};
use headwork_core::usage::{AgentMeta, Tokens, UsageLine};
use headwork_core::{
    Actor, Config, PermissionMode, ProjectName, Resolution, Severity, Slug, TaskRequest,
};
use headwork_core::{PrFacts, UsageRole};
use headwork_store::{
    CiAtStart, FileMark, NewFinding, NewTask, PrSeen, Store, TaskId, UsageBatch, UsageTag,
};

fn fixture(mut store: Store) -> (Store, TaskId) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    store.sync_projects(&config).unwrap();
    let request = NewTask {
        request: TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: Slug::new("feature").unwrap(),
            kind: "scene".to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: "briefs/me-sim-feature.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: headwork_core::TaskShape::Lead,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let task = store.create_task(&config, &request, Actor::User).unwrap();
    (store, task.id)
}

fn store_with_task() -> (Store, TaskId) {
    fixture(Store::open_in_memory().unwrap())
}

const fn sev(severity: Severity, summary: &str) -> NewFinding<'_> {
    NewFinding {
        file: Some("src/lib.rs"),
        line: Some(7),
        severity,
        summary,
        scenario: "x",
    }
}

fn pr_with_checks(store: &mut Store, task: TaskId, checks: headwork_core::ChecksState) {
    let url = "https://github.com/o/r/pull/1";
    store
        .record_pr(
            task,
            &PrSeen {
                repo: "o/r",
                number: 1,
                url,
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
    store
        .record_pr_facts(
            task,
            url,
            &PrFacts {
                checks,
                ..PrFacts::default()
            },
        )
        .unwrap();
}

fn run_review(store: &mut Store, task: TaskId, level: Level) -> i64 {
    let review = store
        .request_review(task, "code", level, "", Actor::Hook)
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    review.id
}

fn finish_with_findings(store: &mut Store, id: i64) {
    let review = store.review(id).unwrap().unwrap();
    let ids = store
        .finish_review_node(
            &review,
            &headwork_core::review::Instance {
                node: headwork_core::review::NodeId::new("scan").unwrap(),
                item: 0,
            },
            headwork_core::NodeState::Done,
            &[
                sev(Severity::Important, "a"),
                sev(Severity::Important, "b"),
                sev(Severity::Nit, "c"),
            ],
            &[],
            Actor::Worker,
        )
        .unwrap();
    store
        .resolve_finding(
            ids[0],
            Resolution::FixAccepted,
            None,
            false,
            headwork_store::FindingBy::Reviewer,
            Actor::Worker,
        )
        .unwrap();
    store
        .resolve_finding(
            ids[1],
            Resolution::UserDropped,
            None,
            false,
            headwork_store::FindingBy::User,
            Actor::User,
        )
        .unwrap();
    store
        .resolve_finding(
            ids[2],
            Resolution::UserDropped,
            None,
            false,
            headwork_store::FindingBy::User,
            Actor::User,
        )
        .unwrap();
    store
        .move_review(id, ReviewTrigger::Cancel, false, false, Actor::User)
        .unwrap();
}

#[test]
fn a_review_records_the_checks_at_its_start_and_what_it_fixed_at_its_end() {
    let (mut store, task) = store_with_task();
    pr_with_checks(&mut store, task, headwork_core::ChecksState::Passing);
    let id = run_review(&mut store, task, Level::Standard);
    pr_with_checks(&mut store, task, headwork_core::ChecksState::Failing);
    let running = store.review_yield("").unwrap();
    assert_eq!(running.len(), 1, "the review is listed from its start");
    assert_eq!(running[0].ci, Some(CiAtStart::Green), "{running:?}");
    assert!(running[0].ended_at.is_none(), "it still runs");
    finish_with_findings(&mut store, id);
    let rows = store.review_yield("").unwrap();
    let row = &rows[0];
    assert_eq!(
        (row.review, row.level, row.ci, row.backfilled),
        (id, Level::Standard, Some(CiAtStart::Green), false),
        "the checks stay as they stood at the start: {row:?}"
    );
    assert_eq!(
        (row.important, row.nit, row.doubt, row.fixed_important),
        (2, 1, 0, 1),
        "{row:?}"
    );
    assert!(row.ended_at.is_some(), "it ended");
}

#[test]
fn a_task_without_a_pull_request_starts_with_no_checks_and_since_filters() {
    let (mut store, task) = store_with_task();
    let id = run_review(&mut store, task, Level::Light);
    store
        .move_review(id, ReviewTrigger::Cancel, false, false, Actor::User)
        .unwrap();
    let rows = store.review_yield("").unwrap();
    assert_eq!(rows[0].ci, Some(CiAtStart::None), "{rows:?}");
    assert!(
        store.review_yield("9999-01-01").unwrap().is_empty(),
        "a window in the future holds none"
    );
}

#[test]
fn a_review_cancelled_before_it_started_still_gets_a_record() {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Strict, "", Actor::Hook)
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Cancel, false, false, Actor::User)
        .unwrap();
    let rows = store.review_yield("").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].ci, None, "its checks were never read");
}

#[test]
fn reviews_from_before_the_record_are_backfilled_and_marked() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let (mut store, task) = fixture(Store::open(&path).unwrap());
    let id = run_review(&mut store, task, Level::Standard);
    finish_with_findings(&mut store, id);
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE review_yield; DROP TABLE pr_listing_marks; ALTER TABLE backlog_deps DROP COLUMN needs;
     ALTER TABLE backlog_deps DROP COLUMN installed_at;
     ALTER TABLE backlog_deps DROP COLUMN merge_commit;
     ALTER TABLE backlog_deps DROP COLUMN checked_for;
     ALTER TABLE backlog_deps DROP COLUMN read_failed_at;
     ALTER TABLE backlog_deps DROP COLUMN read_error;
     ALTER TABLE machine DROP COLUMN migrations_checked_at; DROP TABLE tick_passes;
         ALTER TABLE machine DROP COLUMN runaway_sampled_at; ALTER TABLE backlog_items DROP COLUMN keep;
         ALTER TABLE jobs DROP COLUMN park_cause; PRAGMA user_version = 68;",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&path).unwrap();
    let rows = store.review_yield("").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert!(row.backfilled, "marked: {row:?}");
    assert_eq!(row.ci, None, "the checks at the start are unknown");
    assert_eq!(
        (row.important, row.nit, row.fixed_important),
        (2, 1, 1),
        "{row:?}"
    );
    assert!(row.ended_at.is_some(), "{row:?}");
}

#[test]
fn the_tokens_of_the_reviewer_part_are_summed_fresh_only() {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(task), "base", "head", Actor::Tick)
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    let lines = [UsageLine {
        message_id: "m1".to_owned(),
        at: store.instant_ago(0).unwrap(),
        model: "claude-sonnet-5-5".to_owned(),
        effort: None,
        speed: None,
        service_tier: None,
        cwd: None,
        tokens: Tokens {
            input: 5,
            cache_write_5m: 7,
            cache_write_1h: 11,
            cache_read: 100,
            output: 3,
            ..Tokens::default()
        },
    }];
    let meta = AgentMeta::default();
    store
        .record_usage(&UsageBatch {
            path: "part.jsonl",
            session_id: "s1",
            agent_id: None,
            agent_meta: Some(&meta),
            tag: UsageTag {
                task: Some(task),
                role: UsageRole::Part,
            },
            dir: "S:/Code/x",
            lines: &lines,
            mark: FileMark {
                read_to: 1,
                size: 1,
                mtime_ms: 1,
            },
        })
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Cancel, false, false, Actor::User)
        .unwrap();
    let rows = store.review_yield("").unwrap();
    assert_eq!(
        rows[0].tokens, 26,
        "input, both cache writes and output, cache reads left out: {rows:?}"
    );
}

#[test]
fn a_reopened_review_loses_its_end_and_a_second_end_refreshes_the_counts() {
    let (mut store, task) = store_with_task();
    let id = run_review(&mut store, task, Level::Standard);
    let review = store.review(id).unwrap().unwrap();
    let ids = store
        .finish_review_node(
            &review,
            &headwork_core::review::Instance {
                node: headwork_core::review::NodeId::new("scan").unwrap(),
                item: 0,
            },
            headwork_core::NodeState::Done,
            &[sev(Severity::Important, "a")],
            &[],
            Actor::Worker,
        )
        .unwrap();
    let by = headwork_store::FindingBy::User;
    store
        .move_review(id, ReviewTrigger::Deliver, true, false, Actor::Worker)
        .unwrap();
    store
        .resolve_finding(
            ids[0],
            Resolution::UserDropped,
            None,
            false,
            by,
            Actor::User,
        )
        .unwrap();
    store
        .move_review(id, ReviewTrigger::Finish, true, false, Actor::Worker)
        .unwrap();
    let first = store.review_yield("").unwrap().remove(0);
    assert_eq!(
        (first.fixed_important, first.ended_at.is_some()),
        (0, true),
        "{first:?}"
    );
    store
        .resolve_finding(ids[0], Resolution::UserKept, None, false, by, Actor::User)
        .unwrap();
    store
        .move_review(id, ReviewTrigger::Reopen, true, false, Actor::User)
        .unwrap();
    let reopened = store.review_yield("").unwrap().remove(0);
    assert!(reopened.ended_at.is_none(), "running again: {reopened:?}");
    store
        .resolve_finding(
            ids[0],
            Resolution::FixAccepted,
            None,
            false,
            by,
            Actor::User,
        )
        .unwrap();
    store
        .move_review(id, ReviewTrigger::Finish, true, false, Actor::Worker)
        .unwrap();
    let second = store.review_yield("").unwrap().remove(0);
    assert_eq!(
        (second.fixed_important, second.ended_at.is_some()),
        (1, true),
        "{second:?}"
    );
}

#[test]
fn red_and_pending_checks_are_told_apart_and_an_open_pull_request_wins() {
    for (checks, expected) in [
        (headwork_core::ChecksState::Failing, CiAtStart::Red),
        (headwork_core::ChecksState::Pending, CiAtStart::Pending),
    ] {
        let (mut store, task) = store_with_task();
        store
            .record_pr(
                task,
                &PrSeen {
                    repo: "o/r",
                    number: 2,
                    url: "https://github.com/o/r/pull/2",
                    state: "merged",
                },
                Actor::Tick,
            )
            .unwrap();
        store
            .record_pr_facts(
                task,
                "https://github.com/o/r/pull/2",
                &PrFacts {
                    checks: headwork_core::ChecksState::Passing,
                    ..PrFacts::default()
                },
            )
            .unwrap();
        pr_with_checks(&mut store, task, checks);
        run_review(&mut store, task, Level::Light);
        let rows = store.review_yield("").unwrap();
        assert_eq!(rows[0].ci, Some(expected), "{rows:?}");
    }
}
