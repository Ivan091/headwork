//! The tick's `pr_comments` stage reads by listing and in batches: what it asks of the host, what it stamps and what it
//! settles (`docs/decisions/, pr-comments-batched`).

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::ops::pr_comments::poll;
use headwork_adapters::git::{FakeGit, PrActivity, PrComment};
use headwork_core::pr_comments::CommentKind;
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, PermissionMode, ProjectName, Slug, TaskRequest,
};
use headwork_store::{EventFilter, NewTask, PrSeen, Store, Task};

const OLD: &str = "stamp-1";
const NEW: &str = "stamp-2";

fn long_ago(day: u32) -> String {
    format!("{}-01-{day:02}T00:00:00Z", 2000)
}

struct World {
    store: Store,
    config: Config,
    git: FakeGit,
    home: common::TestDir,
}

fn world() -> World {
    let home = common::tempdir();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let mut config =
        Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap();
    config.pr_comments.users = vec!["me".to_owned()];
    let mut store = Store::open(&home.path().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let git = FakeGit::new();
    World {
        store,
        config,
        git,
        home,
    }
}

fn task(w: &mut World, slug: &str) -> Task {
    let request = NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "scene".to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: CloseMode::Confirm,
            review: None,
            decision: None,
            merge: MergeMode::Ask,
        },
        brief_path: format!("briefs/me-sim-{slug}.md"),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: headwork_core::TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    w.store
        .create_task(&w.config, &request, Actor::User)
        .unwrap()
}

fn repo_url(repo: &str) -> String {
    format!("https://github.com/o/{repo}")
}

fn url(repo: &str, number: i64) -> String {
    format!("{}/pull/{number}", repo_url(repo))
}

fn add_pr(w: &mut World, task: &Task, repo: &str, number: i64, state: &str) {
    let url = url(repo, number);
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo: &format!("o/{repo}"),
                number,
                url: &url,
                state,
            },
            Actor::Tick,
        )
        .unwrap();
}

fn activity(number: i64, updated_at: &str) -> PrActivity {
    PrActivity {
        number,
        state: "merged".to_owned(),
        updated_at: updated_at.to_owned(),
        merged_at: Some(updated_at.to_owned()),
        closed_at: Some(updated_at.to_owned()),
    }
}

fn remark(id: &str, body: &str) -> PrComment {
    plain_remark(id, &format!("agent: {body}"))
}

fn plain_remark(id: &str, body: &str) -> PrComment {
    PrComment {
        id: id.to_owned(),
        database_id: Some(1),
        kind: CommentKind::Issue,
        thread_id: None,
        resolved: false,
        author: "me".to_owned(),
        body: body.to_owned(),
        path: None,
        line: None,
        created_at: OLD.to_owned(),
        edited_at: None,
        review_id: None,
    }
}

fn run(w: &mut World) -> headwork::ops::pr_comments::Polled {
    poll(&mut w.store, &w.git, &w.config.pr_comments, Actor::Tick).unwrap()
}

fn stamp_all(w: &mut World) {
    for pr in w.store.prs_to_poll(36500).unwrap() {
        w.store.set_comments_stamp(&pr.url, OLD).unwrap();
    }
    w.store.mark_pr_window_read().unwrap();
}

fn set_state(w: &World, sql: &str) {
    rusqlite::Connection::open(w.home.path().join("state.db"))
        .unwrap()
        .execute(sql, [])
        .unwrap();
}

fn window_of_400(w: &mut World) {
    for (repo, count) in [("a", 200), ("b", 150), ("c", 50)] {
        let owner = task(w, &format!("task-{repo}"));
        let list: Vec<PrActivity> = (1..=count).rev().map(|n| activity(n, OLD)).collect();
        for n in 1..=count {
            add_pr(w, &owner, repo, n, "merged");
        }
        w.git.set_activity(&repo_url(repo), list);
    }
    stamp_all(w);
}

#[test]
fn a_window_of_400_costs_three_listings_and_one_read_for_two_changed_pull_requests() {
    let mut w = world();
    window_of_400(&mut w);
    let mut changed = vec![activity(200, NEW), activity(199, NEW)];
    changed.extend((1..=198).rev().map(|n| activity(n, OLD)));
    w.git.set_activity(&repo_url("a"), changed);
    w.git
        .set_comments(&url("a", 199), vec![remark("IC_1", "one")]);
    let polled = run(&mut w);
    assert_eq!(polled.counted, 1, "{polled:?}");
    assert_eq!(w.git.listings(), 3);
    let batches = w.git.batches();
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert_eq!(batches[0].1, [199, 200]);
}

#[test]
fn nothing_changed_costs_only_the_listings() {
    let mut w = world();
    window_of_400(&mut w);
    let polled = run(&mut w);
    assert_eq!(polled.counted, 0);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    assert_eq!(w.git.listings(), 3);
    assert!(w.git.batches().is_empty(), "{:?}", w.git.batches());
}

#[test]
fn the_whole_window_is_read_in_batches_once_a_day() {
    let mut w = world();
    window_of_400(&mut w);
    set_state(
        &w,
        &format!("UPDATE machine SET pr_window_read_at = '{}'", long_ago(1)),
    );
    run(&mut w);
    let batches = w.git.batches();
    assert_eq!(batches.iter().map(|b| b.1.len()).sum::<usize>(), 400);
    assert!(batches.iter().all(|b| b.1.len() <= 20));
    assert!(!w.store.pr_window_due().unwrap(), "marked");
    run(&mut w);
    assert_eq!(w.git.batches().len(), batches.len(), "not again today");
}

#[test]
fn a_closed_tasks_stale_open_row_is_settled_and_leaves_the_window() {
    let mut w = world();
    let owner = task(&mut w, "old");
    add_pr(&mut w, &owner, "a", 5, "open");
    set_state(&w, "UPDATE tasks SET state = 'closed'");
    set_state(
        &w,
        &format!("UPDATE prs SET checked_at = '{}'", long_ago(1)),
    );
    w.git.set_activity(
        &repo_url("a"),
        vec![PrActivity {
            number: 5,
            state: "merged".to_owned(),
            updated_at: OLD.to_owned(),
            merged_at: Some(long_ago(2)),
            closed_at: Some(long_ago(2)),
        }],
    );
    assert_eq!(w.store.prs_to_poll(14).unwrap().len(), 1, "stuck open");
    let polled = run(&mut w);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    assert!(w.store.prs_to_poll(14).unwrap().is_empty(), "settled out");
    assert!(w.git.batches().is_empty(), "nothing read for it");
    let events: Vec<_> = w
        .store
        .events(EventFilter {
            task: Some(owner.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "pr-state-settled")
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data["from"], "open");
    assert_eq!(events[0].data["to"], "merged");
}

#[test]
fn a_pull_request_with_more_than_a_page_falls_back_to_the_paged_read() {
    let mut w = world();
    let owner = task(&mut w, "long");
    add_pr(&mut w, &owner, "a", 1, "open");
    add_pr(&mut w, &owner, "a", 2, "open");
    w.git.set_long_pull(&url("a", 2));
    w.git
        .set_comments(&url("a", 1), vec![remark("IC_1", "short")]);
    w.git
        .set_comments(&url("a", 2), vec![remark("IC_2", "long")]);
    w.git
        .set_activity(&repo_url("a"), vec![activity(2, NEW), activity(1, OLD)]);
    let polled = run(&mut w);
    assert_eq!(polled.counted, 2, "{polled:?}");
    assert_eq!(w.git.batches().len(), 1);
    assert_eq!(w.git.comment_reads(&url("a", 2)), 2, "batch, then paged");
    assert_eq!(w.git.comment_reads(&url("a", 1)), 1);
}

#[test]
fn a_failed_batched_read_leaves_the_stamps_and_the_next_pass_reads_again() {
    let mut w = world();
    let owner = task(&mut w, "flaky");
    add_pr(&mut w, &owner, "a", 1, "open");
    add_pr(&mut w, &owner, "a", 2, "open");
    w.git
        .set_activity(&repo_url("a"), vec![activity(2, NEW), activity(1, NEW)]);
    w.git.set_comments(&url("a", 1), vec![remark("IC_1", "x")]);
    w.git.set_batches_down(true);
    let polled = run(&mut w);
    assert_eq!(polled.failures.len(), 2, "{:?}", polled.failures);
    assert_eq!(polled.counted, 0);
    assert!(
        w.store
            .prs_to_poll(14)
            .unwrap()
            .iter()
            .all(|pr| pr.comments_updated_at.is_none())
    );
    w.git.set_batches_down(false);
    let polled = run(&mut w);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    assert_eq!(polled.counted, 1);
    assert!(
        w.store
            .prs_to_poll(14)
            .unwrap()
            .iter()
            .all(|pr| pr.comments_updated_at.as_deref() == Some(NEW))
    );
}

const DAY_OLD: &str = "2026-12-18T09:00:00Z";
const NOON: &str = "2026-12-19T12:00:00Z";
const NOON_LESS_OVERLAP: &str = "2026-12-19T11:50:00Z";
const LATER: &str = "2026-12-19T12:30:00Z";

fn stamp_with(w: &mut World, mark: &str) {
    for pr in w.store.prs_to_poll(36500).unwrap() {
        w.store.set_comments_stamp(&pr.url, mark).unwrap();
    }
}

fn watermarked_world() -> World {
    let mut w = world();
    let owner = task(&mut w, "mark");
    add_pr(&mut w, &owner, "a", 1, "open");
    add_pr(&mut w, &owner, "a", 2, "open");
    stamp_with(&mut w, DAY_OLD);
    w.store.mark_pr_window_read().unwrap();
    w.git.set_activity(
        &repo_url("a"),
        vec![activity(2, NOON), activity(1, DAY_OLD)],
    );
    w
}

#[test]
fn the_watermark_advances_after_a_fully_successful_pass_and_the_next_listing_overlaps_it() {
    let mut w = watermarked_world();
    assert_eq!(w.store.listing_watermark(&repo_url("a")).unwrap(), None);
    let polled = run(&mut w);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    assert_eq!(
        w.store
            .listing_watermark(&repo_url("a"))
            .unwrap()
            .as_deref(),
        Some(NOON_LESS_OVERLAP)
    );
    run(&mut w);
    let floors = w.git.listing_floors();
    assert_eq!(
        floors[0].1.as_deref(),
        Some(DAY_OLD),
        "first: the oldest stamp"
    );
    assert_eq!(
        floors[1].1.as_deref(),
        Some(NOON_LESS_OVERLAP),
        "second: the watermark less ten minutes, not the oldest stamp"
    );
}

#[test]
fn a_failed_read_keeps_the_watermark_back_and_is_retried_by_the_next_pass() {
    let mut w = watermarked_world();
    w.git.set_batches_down(true);
    let polled = run(&mut w);
    assert!(!polled.failures.is_empty(), "the failed read is reported");
    assert_eq!(w.store.listing_watermark(&repo_url("a")).unwrap(), None);
    w.git.set_batches_down(false);
    let polled = run(&mut w);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    let floors = w.git.listing_floors();
    assert_eq!(
        floors[1].1.as_deref(),
        Some(DAY_OLD),
        "listed as far back as before"
    );
    assert!(
        w.git
            .batches()
            .iter()
            .any(|(_, numbers)| numbers.contains(&2)),
        "the pull request that failed is read again"
    );
    assert_eq!(
        w.store
            .listing_watermark(&repo_url("a"))
            .unwrap()
            .as_deref(),
        Some(NOON_LESS_OVERLAP)
    );
}

#[test]
fn a_failed_listing_sets_no_watermark() {
    let mut w = watermarked_world();
    w.git.set_comments_down(true);
    run(&mut w);
    assert_eq!(w.store.listing_watermark(&repo_url("a")).unwrap(), None);
}

#[test]
fn a_pull_request_never_read_still_lists_unbounded_whatever_the_watermark() {
    let mut w = watermarked_world();
    run(&mut w);
    let owner = task(&mut w, "fresh");
    add_pr(&mut w, &owner, "a", 3, "open");
    w.git.set_activity(
        &repo_url("a"),
        vec![activity(3, LATER), activity(2, NOON), activity(1, DAY_OLD)],
    );
    run(&mut w);
    let floors = w.git.listing_floors();
    assert_eq!(floors.last().unwrap().1, None, "{floors:?}");
}

#[test]
fn the_daily_window_pass_lists_back_to_the_oldest_stamp_whatever_the_watermark() {
    let mut w = watermarked_world();
    run(&mut w);
    set_state(
        &w,
        &format!("UPDATE machine SET pr_window_read_at = '{}'", long_ago(1)),
    );
    run(&mut w);
    let floors = w.git.listing_floors();
    assert_eq!(floors.last().unwrap().1.as_deref(), Some(DAY_OLD));
}

fn two_repositories() -> World {
    let mut w = world();
    let owner = task(&mut w, "two");
    add_pr(&mut w, &owner, "a", 1, "open");
    add_pr(&mut w, &owner, "b", 1, "open");
    stamp_with(&mut w, DAY_OLD);
    w.store.mark_pr_window_read().unwrap();
    w.git.set_activity(&repo_url("a"), vec![activity(1, NOON)]);
    w.git
        .set_activity(&repo_url("b"), vec![activity(1, DAY_OLD)]);
    w
}

#[test]
fn every_repository_is_listed_in_one_request() {
    let mut w = two_repositories();
    let polled = run(&mut w);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    assert_eq!(w.git.listing_queries(), 1);
    assert_eq!(w.git.listing_floors().len(), 2);
}

#[test]
fn a_repository_whose_first_page_does_not_reach_its_floor_pages_on_alone() {
    let mut w = world();
    let owner = task(&mut w, "long");
    add_pr(&mut w, &owner, "a", 1, "open");
    add_pr(&mut w, &owner, "a", 2, "open");
    add_pr(&mut w, &owner, "a", 3, "open");
    add_pr(&mut w, &owner, "b", 1, "open");
    stamp_with(&mut w, DAY_OLD);
    w.store.mark_pr_window_read().unwrap();
    w.git.set_activity(
        &repo_url("a"),
        vec![activity(3, LATER), activity(2, NOON), activity(1, DAY_OLD)],
    );
    w.git
        .set_activity(&repo_url("b"), vec![activity(1, DAY_OLD)]);
    w.git.set_page_size(2);
    let polled = run(&mut w);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    assert_eq!(w.git.listing_queries(), 1);
    let floors = w.git.listing_floors();
    assert_eq!(
        floors
            .iter()
            .filter(|(repo, _)| *repo == repo_url("a"))
            .count(),
        2,
        "a: the first page, then alone: {floors:?}"
    );
    assert_eq!(
        floors
            .iter()
            .filter(|(repo, _)| *repo == repo_url("b"))
            .count(),
        1,
        "b: the first page only: {floors:?}"
    );
    let batches = w.git.batches();
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert_eq!(batches[0].1, [2, 3], "the pull request on page two is read");
}

#[test]
fn a_repository_that_fails_to_list_leaves_the_others_intact() {
    let mut w = two_repositories();
    w.git.set_listing_down(&repo_url("b"));
    let polled = run(&mut w);
    assert_eq!(polled.failures.len(), 1, "{:?}", polled.failures);
    assert!(polled.failures[0].key.ends_with(&repo_url("b")));
    assert_eq!(
        w.store
            .listing_watermark(&repo_url("a"))
            .unwrap()
            .as_deref(),
        Some(NOON_LESS_OVERLAP),
        "a listed and read"
    );
    assert_eq!(w.store.listing_watermark(&repo_url("b")).unwrap(), None);
    assert_eq!(w.git.batches().len(), 1, "a's change is read");
}

fn live_world() -> World {
    let mut w = world();
    let owner = task(&mut w, "live");
    for number in [1, 2] {
        add_pr(&mut w, &owner, "a", number, "open");
    }
    w.git
        .set_activity(&repo_url("a"), vec![activity(2, OLD), activity(1, OLD)]);
    stamp_all(&mut w);
    set_state(&w, "UPDATE tasks SET state = 'in_review'");
    w
}

#[test]
fn an_unchanged_live_pull_request_is_not_read() {
    let mut w = live_world();
    let polled = run(&mut w);
    assert!(polled.failures.is_empty(), "{:?}", polled.failures);
    assert_eq!(w.git.listings(), 1);
    assert!(w.git.batches().is_empty(), "{:?}", w.git.batches());
}

#[test]
fn a_changed_live_pull_request_is_read_alone() {
    let mut w = live_world();
    w.git
        .set_activity(&repo_url("a"), vec![activity(2, NEW), activity(1, OLD)]);
    w.git
        .set_comments(&url("a", 2), vec![remark("IC_1", "one")]);
    let polled = run(&mut w);
    assert_eq!(polled.counted, 1, "{polled:?}");
    let batches = w.git.batches();
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert_eq!(batches[0].1, [2]);
}

#[test]
fn a_live_pull_request_with_no_stamp_is_read() {
    let mut w = live_world();
    set_state(
        &w,
        "UPDATE prs SET comments_updated_at = NULL WHERE url LIKE '%/pull/1'",
    );
    run(&mut w);
    let batches = w.git.batches();
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert_eq!(batches[0].1, [1]);
}

#[test]
fn a_live_pull_request_of_a_repository_that_cannot_be_listed_is_read() {
    let mut w = live_world();
    w.git.set_listing_down(&repo_url("a"));
    run(&mut w);
    let batches = w.git.batches();
    assert_eq!(
        batches.iter().map(|b| b.1.len()).sum::<usize>(),
        2,
        "{batches:?}"
    );
}

#[test]
fn a_quiet_live_pull_request_below_the_listing_floor_is_not_read() {
    let mut w = live_world();
    w.git.set_activity(&repo_url("a"), vec![activity(1, OLD)]);
    run(&mut w);
    assert!(w.git.batches().is_empty(), "{:?}", w.git.batches());
}

#[test]
fn the_daily_window_reads_every_live_pull_request() {
    let mut w = live_world();
    set_state(
        &w,
        &format!("UPDATE machine SET pr_window_read_at = '{}'", long_ago(1)),
    );
    run(&mut w);
    let batches = w.git.batches();
    assert_eq!(batches.iter().map(|b| b.1.len()).sum::<usize>(), 2);
}

fn refuse_write(w: &World, operation: &str, when: &str) {
    set_state(
        w,
        &format!(
            "CREATE TRIGGER refused BEFORE {operation} WHEN {when} BEGIN SELECT RAISE(FAIL, 'refused'); END"
        ),
    );
}

#[test]
fn a_comment_that_cannot_be_stored_still_stores_the_next_pull_requests() {
    let mut w = world();
    let sand = task(&mut w, "sand");
    let rock = task(&mut w, "rock");
    add_pr(&mut w, &sand, "a", 1, "open");
    add_pr(&mut w, &rock, "a", 2, "open");
    w.git
        .set_activity(&repo_url("a"), vec![activity(2, OLD), activity(1, OLD)]);
    w.git
        .set_comments(&url("a", 1), vec![plain_remark("c1", "one")]);
    w.git
        .set_comments(&url("a", 2), vec![plain_remark("c2", "two")]);
    let first = w.store.prs_to_poll(36500).unwrap()[0].pr_id;
    refuse_write(&w, "INSERT ON pr_comments", &format!("NEW.pr_id = {first}"));
    let polled = run(&mut w);
    assert_eq!(polled.failures.len(), 1, "{:?}", polled.failures);
    assert_eq!(polled.failures[0].task, Some(sand.id));
    let stamped: Vec<bool> = w
        .store
        .prs_to_poll(36500)
        .unwrap()
        .into_iter()
        .map(|pr| pr.comments_updated_at.is_some())
        .collect();
    assert_eq!(stamped, [false, true], "the next one was stored");
}

#[test]
fn a_closed_row_that_cannot_be_settled_still_settles_the_next() {
    let mut w = world();
    let sand = task(&mut w, "sand");
    let rock = task(&mut w, "rock");
    add_pr(&mut w, &sand, "a", 1, "open");
    add_pr(&mut w, &rock, "a", 2, "open");
    set_state(&w, "UPDATE tasks SET state = 'closed'");
    let merged = |number| PrActivity {
        merged_at: Some(long_ago(2)),
        closed_at: Some(long_ago(2)),
        ..activity(number, OLD)
    };
    w.git
        .set_activity(&repo_url("a"), vec![merged(2), merged(1)]);
    let rows = w.store.prs_to_poll(36500).unwrap();
    refuse_write(&w, "UPDATE ON prs", &format!("OLD.id = {}", rows[0].pr_id));
    let polled = run(&mut w);
    assert_eq!(polled.failures.len(), 1, "{:?}", polled.failures);
    assert_eq!(polled.failures[0].task, Some(sand.id));
    let states: Vec<String> = w
        .store
        .prs_to_poll(36500)
        .unwrap()
        .into_iter()
        .map(|pr| pr.state)
        .collect();
    assert_eq!(states, ["open", "merged"]);
}
