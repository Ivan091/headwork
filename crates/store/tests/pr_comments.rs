//! The comments on a task's pull requests: recording, the polling window, counts and the cached login.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::pr_comments::{CommentKind, CommentState, Counting, DeliveredVia};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, PermissionMode, PrFacts, ProjectName, Slug, TaskRequest,
};
use headwork_store::{EventFilter, NewPr, NewTask, PrSeen, SeenComment, Store, Task};

fn setup() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    let request = NewTask {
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
    store.create_task(config, &request, Actor::User).unwrap()
}

fn open_pr(store: &mut Store, task: &Task, number: i64, state: &str) -> i64 {
    let owner = task.id;
    let pr = NewPr {
        repo: "o/r".to_owned(),
        number,
        url: format!("https://github.com/o/r/pull/{number}"),
    };
    store
        .record_report(task.id, "s", "review", "opened", &[], Some(&pr))
        .unwrap();
    store
        .record_pr(
            task.id,
            &PrSeen {
                repo: &pr.repo,
                number,
                url: &pr.url,
                state,
            },
            Actor::Tick,
        )
        .unwrap();
    store
        .prs_to_poll(36500)
        .unwrap()
        .into_iter()
        .find(|row| row.url == pr.url && row.task == owner)
        .unwrap()
        .pr_id
}

const fn comment<'a>(gh_id: &'a str, author: &'a str, counting: Counting) -> SeenComment<'a> {
    SeenComment {
        gh_id,
        database_id: Some(1),
        kind: CommentKind::Issue,
        thread_id: None,
        resolved: false,
        author,
        body: "please rename",
        path: None,
        line: None,
        created_at: "2026-12-01T10:00:00Z",
        counting,
    }
}

#[test]
fn a_counting_comment_is_new_once_and_logged_once() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    let first = store
        .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
        .unwrap();
    let again = store
        .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
        .unwrap();
    assert!(first, "the first read is new and counts");
    assert!(!again, "a comment already stored is not new");
    let stored = store.task_pr_comments(task.id, None).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].state(), CommentState::New);
    assert_eq!(stored[0].pr_number, 1);
    let events = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap();
    let seen = events
        .iter()
        .filter(|event| event.kind == "pr-comment-seen")
        .count();
    assert_eq!(seen, 1, "one event per counting comment");
}

#[test]
fn a_comment_that_does_not_count_is_stored_but_listed_nowhere() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    for (id, author, why) in [
        ("IC_b", "dependabot[bot]", Counting::Bot),
        ("IC_s", "stranger", Counting::Stranger),
        ("IC_m", "me", Counting::Marked),
    ] {
        let new = store
            .record_pr_comment(pr, &comment(id, author, why), Actor::Tick)
            .unwrap();
        assert!(!new, "{id} is not counted");
    }
    assert_eq!(store.task_pr_comments(task.id, None).unwrap().len(), 0);
    assert_eq!(store.pr_comment_counts().unwrap().len(), 0);
    let events = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap();
    assert!(
        events.iter().all(|event| event.kind != "pr-comment-seen"),
        "nothing logged for them"
    );
}

#[test]
fn a_comment_marked_own_before_it_is_read_never_counts() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    assert!(!store.comment_is_own(pr, "IC_9").unwrap());
    store.mark_comment_own(pr, "IC_9").unwrap();
    assert!(store.comment_is_own(pr, "IC_9").unwrap());
    let new = store
        .record_pr_comment(pr, &comment("IC_9", "me", Counting::Own), Actor::Tick)
        .unwrap();
    assert!(!new);
    assert_eq!(store.task_pr_comments(task.id, None).unwrap().len(), 0);
}

#[test]
fn marking_a_counted_comment_own_takes_it_out_of_the_list() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    store
        .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
        .unwrap();
    store.mark_comment_own(pr, "IC_1").unwrap();
    assert_eq!(store.task_pr_comments(task.id, None).unwrap().len(), 0);
}

#[test]
fn counts_are_per_task_and_state() {
    let (mut store, config) = setup();
    let one = task(&mut store, &config, "one");
    let two = task(&mut store, &config, "two");
    let pr_one = open_pr(&mut store, &one, 1, "open");
    open_pr(&mut store, &two, 2, "open");
    for id in ["IC_1", "IC_2"] {
        store
            .record_pr_comment(pr_one, &comment(id, "me", Counting::Counts), Actor::Tick)
            .unwrap();
    }
    let counts = store.pr_comment_counts().unwrap();
    assert_eq!(counts.get(&one.id).unwrap().new, 2);
    assert_eq!(counts.get(&one.id).unwrap().total(), 2);
    assert!(
        !counts.contains_key(&two.id),
        "a task without comments is left out"
    );
    assert_eq!(
        store
            .task_pr_comments(one.id, Some(CommentState::Delivered))
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn a_merged_pull_request_is_polled_only_inside_the_window() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    open_pr(&mut store, &task, 1, "open");
    let merged = open_pr(&mut store, &task, 2, "merged");
    let facts = |merged_at: &str| PrFacts {
        merged_at: Some(merged_at.to_owned()),
        ..PrFacts::default()
    };
    let url = "https://github.com/o/r/pull/2";
    store
        .record_pr_facts(task.id, url, &facts("2020-01-01T00:00:00Z"))
        .unwrap();
    let polled: Vec<i64> = store
        .prs_to_poll(14)
        .unwrap()
        .iter()
        .map(|polled| polled.pr_id)
        .collect();
    assert_eq!(polled.len(), 1, "the old merge is out, the open one in");
    assert!(!polled.contains(&merged));
    store
        .record_pr_facts(task.id, url, &facts(&today()))
        .unwrap();
    assert_eq!(
        store.prs_to_poll(14).unwrap().len(),
        2,
        "a fresh merge is in"
    );
}

fn today() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let days = now / 86400;
    let (year, month, day) = civil(i64::try_from(days).unwrap());
    format!("{year:04}-{month:02}-{day:02}T00:00:00Z")
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (year + i64::from(month <= 2), month, day)
}

#[test]
fn the_signed_in_login_is_kept() {
    let (mut store, _) = setup();
    assert_eq!(store.gh_login().unwrap(), None);
    store.set_gh_login("Ivan091").unwrap();
    assert_eq!(store.gh_login().unwrap().as_deref(), Some("Ivan091"));
}

#[test]
fn the_board_carries_the_count_of_each_task() {
    let (mut store, config) = setup();
    let one = task(&mut store, &config, "one");
    let pr = open_pr(&mut store, &one, 1, "open");
    store
        .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
        .unwrap();
    let board = store.board(false).unwrap();
    let line = board
        .tasks
        .iter()
        .find(|line| line.task.id == one.id)
        .unwrap();
    assert_eq!((line.pr_comments.new, line.pr_comments.total()), (1, 1));
}

#[test]
fn a_comment_is_delivered_once_then_answered_and_the_reply_is_our_own() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    let url = "https://github.com/o/r/pull/1";
    store
        .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
        .unwrap();
    store
        .record_pr_comment(
            pr,
            &comment("IC_2", "other", Counting::Stranger),
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(store.tasks_with_new_pr_comments().unwrap(), [task.id]);
    assert_eq!(store.new_pr_comments_on(url, None).unwrap().len(), 1);
    assert_eq!(
        store.new_pr_comments_on(url, Some(task.id)).unwrap().len(),
        1
    );
    assert_eq!(
        store
            .new_pr_comments_on("https://github.com/o/r/pull/9", None)
            .unwrap()
            .len(),
        0
    );
    let fresh = store.new_pr_comments(task.id).unwrap();
    assert_eq!(
        store
            .mark_pr_comments_delivered(&fresh, DeliveredVia::Stop, Some("s"), Actor::Hook)
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .mark_pr_comments_delivered(&fresh, DeliveredVia::Wait, None, Actor::Hook)
            .unwrap(),
        0,
        "a delivery is first-come: the second channel marks nothing"
    );
    assert_eq!(store.tasks_with_new_pr_comments().unwrap().len(), 0);
    assert_eq!(store.new_pr_comments(task.id).unwrap().len(), 0);
    let waiting = store.unanswered_pr_comments(task.id).unwrap();
    assert_eq!(waiting.len(), 1, "delivered is not answered");
    assert_eq!(waiting[0].state(), CommentState::Delivered);
    store
        .answer_pr_comment(&waiting[0], "IC_reply", Some("s"), Actor::Worker)
        .unwrap();
    assert_eq!(store.unanswered_pr_comments(task.id).unwrap().len(), 0);
    let answered = store.pr_comment(waiting[0].id).unwrap().unwrap();
    assert_eq!(answered.state(), CommentState::Answered);
    assert!(store.comment_is_own(pr, "IC_reply").unwrap());
    let kinds: Vec<String> = store
        .events(EventFilter {
            task: Some(task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .filter(|kind| kind.starts_with("pr-comment"))
        .collect();
    let of = |name: &str| kinds.iter().filter(|kind| *kind == name).count();
    assert_eq!(of("pr-comment-delivered"), 1);
    assert_eq!(of("pr-comment-answered"), 1);
}

#[test]
fn answering_a_comment_that_was_never_delivered_delivers_it_too() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    store
        .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
        .unwrap();
    let row = store.new_pr_comments(task.id).unwrap().remove(0);
    store
        .answer_pr_comment(&row, "IC_reply", None, Actor::Worker)
        .unwrap();
    let after = store.pr_comment(row.id).unwrap().unwrap();
    assert!(after.delivered_at.is_some() && after.answered_at.is_some());
    assert!(store.pr_comment(9999).unwrap().is_none());
}

#[test]
fn answering_a_comment_answers_it_for_every_task_on_the_same_pull_request() {
    let (mut store, config) = setup();
    let first = task(&mut store, &config, "sand");
    let second = task(&mut store, &config, "gravel");
    let first_pr = open_pr(&mut store, &first, 1, "open");
    let second_pr = open_pr(&mut store, &second, 1, "open");
    assert_ne!(first_pr, second_pr);
    for pr in [first_pr, second_pr] {
        store
            .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
            .unwrap();
    }
    let mine = store.new_pr_comments(first.id).unwrap().remove(0);
    let theirs = store.new_pr_comments(second.id).unwrap().remove(0);
    store
        .answer_pr_comment(&mine, "IC_reply", Some("s"), Actor::Worker)
        .unwrap();
    assert_eq!(store.unanswered_pr_comments(first.id).unwrap().len(), 0);
    assert_eq!(store.unanswered_pr_comments(second.id).unwrap().len(), 0);
    let other = store.pr_comment(theirs.id).unwrap().unwrap();
    assert_eq!(other.state(), CommentState::Answered);
    assert!(store.comment_is_own(first_pr, "IC_reply").unwrap());
    assert!(store.comment_is_own(second_pr, "IC_reply").unwrap());
    let answered = |task| {
        store
            .events(EventFilter {
                task: Some(task),
                limit: 50,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "pr-comment-answered")
            .count()
    };
    assert_eq!((answered(first.id), answered(second.id)), (1, 1));
}

const fn thread_comment(gh_id: &str, resolved: bool) -> SeenComment<'_> {
    SeenComment {
        kind: CommentKind::Thread,
        thread_id: Some("PRRT_1"),
        resolved,
        ..comment(gh_id, "me", Counting::Counts)
    }
}

fn count_events(store: &Store, task: headwork_store::TaskId, kind: &str) -> usize {
    store
        .events(EventFilter {
            task: Some(task),
            limit: 200,
        })
        .unwrap()
        .iter()
        .filter(|event| event.kind == kind)
        .count()
}

#[test]
fn a_comment_missing_from_a_complete_read_is_gone_and_comes_back() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    for id in ["IC_1", "IC_2"] {
        store
            .record_pr_comment(pr, &comment(id, "me", Counting::Counts), Actor::Tick)
            .unwrap();
    }
    store.mark_comment_own(pr, "IC_own").unwrap();
    let gone = store
        .reconcile_pr_comments(pr, &["IC_2"], Actor::Tick)
        .unwrap();
    assert_eq!(gone.len(), 1, "only the missing counting comment");
    let rows = store.unanswered_pr_comments(task.id).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].gh_id, "IC_2");
    assert_eq!(
        store
            .pr_comment_counts()
            .unwrap()
            .get(&task.id)
            .unwrap()
            .total(),
        1
    );
    assert!(
        store.comment_is_own(pr, "IC_own").unwrap(),
        "a placeholder is untouched"
    );
    assert_eq!(count_events(&store, task.id, "pr-comment-gone"), 1);
    store
        .record_pr_comment(pr, &comment("IC_1", "me", Counting::Counts), Actor::Tick)
        .unwrap();
    assert_eq!(store.unanswered_pr_comments(task.id).unwrap().len(), 2);
    assert_eq!(count_events(&store, task.id, "pr-comment-back"), 1);
    let again = store
        .reconcile_pr_comments(pr, &["IC_1", "IC_2"], Actor::Tick)
        .unwrap();
    assert_eq!(again.len(), 0, "nothing more is gone");
}

#[test]
fn a_resolved_thread_releases_its_comment_and_an_unresolved_one_takes_it_back() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    store
        .record_pr_comment(pr, &thread_comment("RC_1", false), Actor::Tick)
        .unwrap();
    assert_eq!(store.unanswered_pr_comments(task.id).unwrap().len(), 1);
    store
        .record_pr_comment(pr, &thread_comment("RC_1", true), Actor::Tick)
        .unwrap();
    assert_eq!(
        store.unanswered_pr_comments(task.id).unwrap().len(),
        0,
        "nothing holds"
    );
    assert_eq!(
        store.tasks_with_new_pr_comments().unwrap().len(),
        0,
        "nothing holds"
    );
    assert_eq!(
        store.orphaned_pr_comments().unwrap().len(),
        0,
        "nothing holds"
    );
    assert_eq!(
        store.digest_pr_comments(0).unwrap().len(),
        0,
        "nothing holds"
    );
    assert_eq!(count_events(&store, task.id, "pr-comment-dismissed"), 1);
    let listed = store.listed_pr_comments(Some(task.id), false).unwrap();
    assert_eq!(listed.len(), 1, "a dismissed comment is still listed");
    assert_eq!(listed[0].dismissed.unwrap().as_str(), "resolved");
    store
        .record_pr_comment(pr, &thread_comment("RC_1", false), Actor::Tick)
        .unwrap();
    assert_eq!(store.unanswered_pr_comments(task.id).unwrap().len(), 1);
    assert_eq!(count_events(&store, task.id, "pr-comment-back"), 1);
}

#[test]
fn a_new_comment_in_a_resolved_thread_is_released_at_once() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    store
        .record_pr_comment(pr, &thread_comment("RC_1", true), Actor::Tick)
        .unwrap();
    assert_eq!(
        store.unanswered_pr_comments(task.id).unwrap().len(),
        0,
        "nothing holds"
    );
}

#[test]
fn a_user_dismissal_survives_reads_and_leaves_every_hold() {
    let (mut store, config) = setup();
    let task = task(&mut store, &config, "sand");
    let pr = open_pr(&mut store, &task, 1, "open");
    store
        .record_pr_comment(pr, &thread_comment("RC_1", false), Actor::Tick)
        .unwrap();
    let row = store.new_pr_comments(task.id).unwrap().remove(0);
    let done = store
        .dismiss_pr_comments(&[row.id, 9999], "stale", Actor::User)
        .unwrap();
    assert_eq!(done, vec![row.id]);
    assert_eq!(
        store
            .dismiss_pr_comments(&[row.id], "again", Actor::User)
            .unwrap()
            .len(),
        0,
        "nothing holds"
    );
    for resolved in [true, false] {
        store
            .record_pr_comment(pr, &thread_comment("RC_1", resolved), Actor::Tick)
            .unwrap();
        assert_eq!(
            store.unanswered_pr_comments(task.id).unwrap().len(),
            0,
            "nothing holds"
        );
    }
    assert_eq!(
        store
            .new_pr_comments_on("https://github.com/o/r/pull/1", None)
            .unwrap()
            .len(),
        0,
        "nothing holds"
    );
    assert!(!store.pr_comment_counts().unwrap().contains_key(&task.id));
    assert_eq!(count_events(&store, task.id, "pr-comment-back"), 0);
    assert_eq!(count_events(&store, task.id, "pr-comment-dismissed"), 1);
}

#[test]
fn the_listing_watermark_only_moves_forward_and_is_read_back_less_ten_minutes() {
    let (mut store, _) = setup();
    let repo = "https://github.com/o/r";
    assert_eq!(store.listing_watermark(repo).unwrap(), None);
    store
        .set_listing_watermark(repo, "2026-12-19T12:00:00Z")
        .unwrap();
    store
        .set_listing_watermark(repo, "2026-12-19T11:00:00Z")
        .unwrap();
    assert_eq!(
        store.listing_watermark(repo).unwrap().as_deref(),
        Some("2026-12-19T11:50:00Z")
    );
    assert_eq!(
        store
            .listing_watermark("https://github.com/o/other")
            .unwrap(),
        None
    );
}
