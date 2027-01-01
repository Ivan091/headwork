//! The ticket page's store side: the `item_tasks` links written with every move, the migration's backfill and
//! `Store::item_view`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogStatus, MoveVia, Target};
use headwork_core::lifecycle::{CleanupFacts, WorktreeEnd};
use headwork_core::review::{Instance, Level, NodeId};
use headwork_core::{
    Actor, AskKind, Config, NodeState, PermissionMode, ProjectName, RecapKind, Severity, Slug,
    TaskRequest, Trigger,
};
use headwork_store::{
    BacklogMove, ItemShape, NewAsk, NewFinding, NewRecap, NewTask, PrSeen, Store, StoreError, Task,
    TaskId, migrate,
};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = BacklogDraft::from_line("me-sim", text);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn plain(store: &mut Store, text: &str) -> i64 {
    store
        .add_backlog_item_shaped(
            &draft(text),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    store
        .create_task(
            config,
            &NewTask {
                loop_spec: None,
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new(slug).unwrap(),
                    kind: "explore".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Silent,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: format!("briefs/me-sim-{slug}.md"),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
}

fn start(via: MoveVia, link: Option<TaskId>) -> BacklogMove<'static> {
    BacklogMove {
        link,
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true).with_via(via)
    }
}

fn roles(store: &Store, item: i64) -> Vec<(i64, String)> {
    store
        .item_view(item)
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| (task.task_id, task.role))
        .collect()
}

fn close_analyzer(store: &mut Store, analyzer: &Task) {
    store
        .transition(analyzer.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    store
        .transition(
            analyzer.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
}

#[test]
fn an_unknown_item_has_no_view() {
    let (store, _) = store();
    assert!(matches!(
        store.item_view(99),
        Err(StoreError::UnknownBacklogItem(99))
    ));
}

#[test]
fn an_item_without_a_task_has_empty_lists() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Lonely idea");
    let view = store.item_view(id).unwrap();
    assert_eq!(view.text, "Lonely idea");
    assert_eq!(view.status, "backlog");
    assert_eq!(view.task, None);
    assert!(
        view.tasks.is_empty()
            && view.prs.is_empty()
            && view.reviews.is_empty()
            && view.asks.is_empty()
            && view.recaps.is_empty()
            && view.reports.is_empty()
            && view.deps.is_empty()
            && view.dependents.is_empty()
            && view.children.is_empty(),
        "{view:?}"
    );
}

#[test]
fn a_spawn_links_a_worker_a_respawn_links_a_respawn_and_a_relink_changes_nothing() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Build it");
    let first = task(&mut store, &config, "first");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(first.id)))
        .unwrap();
    assert_eq!(roles(&store, id), [(first.id.0, "worker".to_owned())]);
    let second = task(&mut store, &config, "second");
    store
        .count_respawn(id, Some(first.id), second.id, Actor::User)
        .unwrap();
    store
        .count_respawn(id, Some(first.id), second.id, Actor::User)
        .unwrap();
    store
        .count_respawn(id, None, first.id, Actor::User)
        .unwrap();
    assert_eq!(
        roles(&store, id),
        [
            (first.id.0, "worker".to_owned()),
            (second.id.0, "respawn".to_owned())
        ],
        "each task once, the first role kept"
    );
    let view = store.item_view(id).unwrap();
    assert_eq!(view.respawns, 3, "respawns");
    assert_eq!(
        view.tasks
            .iter()
            .map(|task| task.is_live)
            .collect::<Vec<_>>(),
        [true, false],
        "the linked task is the live one"
    );
    assert_eq!(view.task.as_deref(), Some("me-sim-first"));
}

#[test]
fn an_analyze_links_an_analyzer_and_a_later_task_is_a_worker() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Weigh it");
    let analyzer = task(&mut store, &config, "weigh");
    store.set_task_epic(analyzer.id, id, Actor::User).unwrap();
    store
        .move_backlog_item(id, &start(MoveVia::Analyze, Some(analyzer.id)))
        .unwrap();
    close_analyzer(&mut store, &analyzer);
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    let worker = task(&mut store, &config, "do-it");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    assert_eq!(
        roles(&store, id),
        [
            (analyzer.id.0, "analyzer".to_owned()),
            (worker.id.0, "worker".to_owned())
        ]
    );
}

fn old_schema() -> rusqlite::Connection {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    headwork_store::testing::store_before(&mut conn, "0040_item_tasks");
    conn.execute(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h')",
        [],
    )
    .unwrap();
    conn
}

fn insert_item(conn: &rusqlite::Connection, id: i64, task: Option<i64>) {
    conn.execute(
        "INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at, task_id)
         VALUES (?1, 'demo', 'item', 'in_progress', 'agent', ?1, 'now', '2026-11-30T00:00:00.000Z', ?2)",
        rusqlite::params![id, task],
    )
    .unwrap();
}

fn insert_task(conn: &rusqlite::Connection, slug: &str) {
    conn.execute(
        "INSERT INTO tasks (project, slug, kind, state, model, brief_path, queued_at, updated_at)
         VALUES ('demo', ?1, 'task', 'working', 'haiku', 'b.md', 'now', 'now')",
        [slug],
    )
    .unwrap();
}

fn moved(conn: &rusqlite::Connection, at: &str, item: i64, task: i64, kind: &str) {
    conn.execute(
        "INSERT INTO events (at, actor, task_id, type, data) VALUES (?1, 'orchestrator', ?2, 'backlog-moved', ?3)",
        rusqlite::params![
            at,
            task,
            serde_json::json!({ "item": item, "task": task, "kind": kind }).to_string()
        ],
    )
    .unwrap();
}

#[test]
fn migration_0040_backfills_roles_from_moves_respawns_current_links_and_replans() {
    let mut conn = old_schema();
    for slug in ["a", "b", "c", "d", "e", "f", "g", "h", "i"] {
        insert_task(&conn, slug);
    }
    insert_item(&conn, 1, Some(5));
    insert_item(&conn, 2, Some(6));
    insert_item(&conn, 3, None);
    insert_item(&conn, 4, Some(9));
    moved(&conn, "2026-11-01T00:00:01Z", 1, 1, "analyze");
    moved(&conn, "2026-11-01T00:00:02Z", 1, 2, "start");
    moved(&conn, "2026-11-01T00:00:03Z", 1, 3, "respawn");
    moved(&conn, "2026-11-01T00:00:04Z", 1, 2, "finish");
    moved(&conn, "2026-11-01T00:00:05Z", 1, 4, "start");
    moved(&conn, "2026-11-01T00:00:06Z", 1, 99, "start");
    moved(&conn, "2026-11-01T00:00:07Z", 3, 7, "start");
    conn.execute(
        "INSERT INTO epic_replans (epic_id, child_id, reason, created_at) VALUES (4, 3, 'r', 'now')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO events (at, actor, task_id, type, data) VALUES ('2026-11-02T00:00:00Z', 'orchestrator', 8,
         'backlog-respawned', '{\"item\":2,\"task\":8,\"old_task\":6}')",
        [],
    )
    .unwrap();
    migrate(&mut conn).unwrap();
    let mut statement = conn
        .prepare(
            "SELECT item_id, task_id, role, linked_at FROM item_tasks ORDER BY item_id, task_id",
        )
        .unwrap();
    let rows: Vec<(i64, i64, String, String)> = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected = [
        (1, 1, "analyzer", "2026-11-01T00:00:01Z"),
        (1, 2, "worker", "2026-11-01T00:00:02Z"),
        (1, 3, "respawn", "2026-11-01T00:00:03Z"),
        (1, 4, "respawn", "2026-11-01T00:00:05Z"),
        (1, 5, "respawn", "2026-11-30T00:00:00.000Z"),
        (2, 6, "worker", "2026-11-30T00:00:00.000Z"),
        (2, 8, "respawn", "2026-11-02T00:00:00Z"),
        (3, 7, "replan", "2026-11-01T00:00:07Z"),
        (4, 9, "worker", "2026-11-30T00:00:00.000Z"),
    ]
    .map(|(item, task, role, at)| (item, task, role.to_owned(), at.to_owned()));
    assert_eq!(rows, expected);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario builds every kind of output"
)]
fn item_view_gathers_what_every_linked_task_left_behind() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Ticket under test");
    let other = plain(&mut store, "Other");
    let analyzer = task(&mut store, &config, "weigh");
    store.set_task_epic(analyzer.id, id, Actor::User).unwrap();
    store
        .move_backlog_item(id, &start(MoveVia::Analyze, Some(analyzer.id)))
        .unwrap();
    close_analyzer(&mut store, &analyzer);
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    let worker = task(&mut store, &config, "work");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    store
        .add_backlog_dependency(other, id, Actor::User, None)
        .unwrap();
    let respawned = task(&mut store, &config, "work-2");
    store
        .count_respawn(id, Some(worker.id), respawned.id, Actor::User)
        .unwrap();
    store
        .record_pr(
            worker.id,
            &PrSeen {
                repo: "Ivan091/headwork",
                number: 7,
                url: "https://github.com/Ivan091/headwork/pull/7",
                state: "merged",
            },
            Actor::Tick,
        )
        .unwrap();
    store
        .open_ask(
            &NewAsk {
                task_id: Some(worker.id),
                session_id: None,
                kind: AskKind::Question,
                question: "Which way?".to_owned(),
                options: vec!["left".to_owned(), "right".to_owned()],
                header: None,
            },
            Actor::Worker,
        )
        .unwrap();
    store
        .add_recap(
            &NewRecap {
                task_id: Some(worker.id),
                session_id: None,
                kind: RecapKind::Session,
                body: "did some",
            },
            Actor::Worker,
        )
        .unwrap();
    store
        .add_recap(
            &NewRecap {
                task_id: Some(worker.id),
                session_id: None,
                kind: RecapKind::Close,
                body: "did all",
            },
            Actor::Worker,
        )
        .unwrap();
    store
        .record_report(
            worker.id,
            "s1",
            "working",
            "halfway",
            &["https://example.com/x".to_owned()],
            None,
        )
        .unwrap();
    let reviewer = task(&mut store, &config, "review-part");
    let review = store
        .request_review(worker.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(reviewer.id), "b", "h", Actor::Hook)
        .unwrap();
    let found = store
        .finish_review_node(
            &review,
            &Instance {
                node: NodeId::new("correctness").unwrap(),
                item: 0,
            },
            NodeState::Done,
            &[
                NewFinding {
                    file: None,
                    line: None,
                    severity: Severity::Important,
                    summary: "one",
                    scenario: "x",
                },
                NewFinding {
                    file: None,
                    line: None,
                    severity: Severity::Nit,
                    summary: "two",
                    scenario: "y",
                },
            ],
            &[],
            Actor::Worker,
        )
        .unwrap();
    store
        .resolve_finding(
            found[0],
            headwork_core::Resolution::CitedAccepted,
            Some("fine (a.rs:3)"),
            false,
            headwork_store::FindingBy::Reviewer,
            Actor::Hook,
        )
        .unwrap();
    store
        .append_event(
            Actor::Hook,
            None,
            None,
            headwork_store::EVENT_REVIEW_UNSETTLED,
            &serde_json::json!({
                "review": review.id, "finding": found[0], "citation": "src/a.rs:12 (fn foo)"
            }),
        )
        .unwrap();
    let view = store.item_view(id).unwrap();
    assert_eq!(
        view.tasks
            .iter()
            .map(|task| (task.name.as_str(), task.role.as_str(), task.is_live))
            .collect::<Vec<_>>(),
        [
            ("me-sim-weigh", "analyzer", false),
            ("me-sim-work", "worker", true),
            ("me-sim-work-2", "respawn", false),
            ("me-sim-review-part", "reviewer", false),
        ]
    );
    assert_eq!(
        view.dependents.iter().map(|dep| dep.id).collect::<Vec<_>>(),
        [other]
    );
    assert_eq!(store.item_view(other).unwrap().deps[0].id, id, "deps");
    assert_eq!(view.prs.len(), 1, "{:?}", view.prs);
    assert_eq!(
        (
            view.prs[0].task.as_str(),
            view.prs[0].number,
            view.prs[0].state.as_str()
        ),
        ("me-sim-work", 7, "merged")
    );
    assert_eq!(view.reviews.len(), 1, "{:?}", view.reviews);
    assert_eq!(view.reviews[0].part.as_deref(), Some("me-sim-review-part"));
    assert_eq!(view.reviews[0].findings_total, 2);
    assert_eq!(view.reviews[0].findings.get("open"), Some(&1));
    let decided = &view.reviews[0].decided;
    assert_eq!(decided.len(), 1, "only the decided finding: {decided:?}");
    assert_eq!(decided[0].finding, found[0]);
    assert_eq!(decided[0].resolution, "cited-accepted");
    assert_eq!(decided[0].summary, "one");
    assert_eq!(decided[0].citation.as_deref(), Some("src/a.rs:12 (fn foo)"));
    store
        .resolve_finding(
            found[1],
            headwork_core::Resolution::CitedAccepted,
            Some("no event"),
            false,
            headwork_store::FindingBy::Reviewer,
            Actor::Hook,
        )
        .unwrap();
    assert_eq!(
        store.item_view(id).unwrap().reviews[0].decided[1].citation,
        None,
        "a cited-accepted finding with no unsettled event has no citation"
    );
    store
        .resolve_finding(
            found[0],
            headwork_core::Resolution::UserKept,
            Some("kept after all"),
            false,
            headwork_store::FindingBy::User,
            Actor::User,
        )
        .unwrap();
    assert_eq!(
        store.item_view(id).unwrap().reviews[0].decided[0].citation,
        None,
        "a finding the user kept drops the old citation"
    );
    assert_eq!(view.asks.len(), 1, "{:?}", view.asks);
    assert_eq!(view.asks[0].question, "Which way?");
    assert_eq!(view.asks[0].options, serde_json::json!(["left", "right"]));
    assert_eq!(view.recaps.len(), 1, "newest recap only");
    assert_eq!(view.recaps[0].body, "did all");
    assert_eq!(view.reports.len(), 1, "{:?}", view.reports);
    assert_eq!(view.reports[0].summary.as_deref(), Some("halfway"));
    assert_eq!(view.reports[0].links, ["https://example.com/x"]);
    assert_eq!(view.reports[0].task, "me-sim-work");
}

#[test]
fn every_stored_pull_request_fact_reaches_the_ticket_page_and_changes_with_the_next_look() {
    use headwork_core::{ChecksState, Mergeable, PrFacts, ReviewDecision};
    let (mut store, config) = store();
    let id = plain(&mut store, "Ticket under test");
    let worker = task(&mut store, &config, "work");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    let url = "https://github.com/Ivan091/headwork/pull/7";
    store
        .record_pr(
            worker.id,
            &PrSeen {
                repo: "Ivan091/headwork",
                number: 7,
                url,
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        store.item_view(id).unwrap().prs[0].checks_state,
        None,
        "before any look"
    );
    let facts = PrFacts {
        title: Some("A title".to_owned()),
        branch: Some("a-branch".to_owned()),
        head_sha: Some("abc123".to_owned()),
        checks: ChecksState::Failing,
        checks_url: Some("https://example.test/checks".to_owned()),
        review: ReviewDecision::ChangesRequested,
        mergeable: Mergeable::Conflicting,
        merged_at: Some("the-merge-time".to_owned()),
    };
    store.record_pr_facts(worker.id, url, &facts).unwrap();
    let pr = store.item_view(id).unwrap().prs.remove(0);
    assert_eq!(
        (
            pr.title.as_deref(),
            pr.branch.as_deref(),
            pr.head_sha.as_deref(),
            pr.checks_state,
            pr.checks_url.as_deref(),
            pr.review_state,
            pr.mergeable,
            pr.merged_at.as_deref()
        ),
        (
            Some("A title"),
            Some("a-branch"),
            Some("abc123"),
            Some(ChecksState::Failing),
            Some("https://example.test/checks"),
            Some(ReviewDecision::ChangesRequested),
            Some(Mergeable::Conflicting),
            Some("the-merge-time")
        ),
        "stored"
    );
    let later = PrFacts {
        checks: ChecksState::Passing,
        mergeable: Mergeable::Mergeable,
        ..PrFacts::default()
    };
    store.record_pr_facts(worker.id, url, &later).unwrap();
    let pr = store.item_view(id).unwrap().prs.remove(0);
    assert_eq!(
        (pr.title, pr.checks_state, pr.mergeable, pr.merged_at),
        (
            None,
            Some(ChecksState::Passing),
            Some(Mergeable::Mergeable),
            None
        ),
        "replaced"
    );
}

#[test]
fn the_ticket_lists_the_counting_comments_of_its_pull_requests_with_their_state() {
    use headwork_core::pr_comments::{CommentKind, Counting};
    use headwork_store::SeenComment;
    let (mut store, config) = store();
    let id = plain(&mut store, "Ticket under test");
    let worker = task(&mut store, &config, "work");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    let url = "https://github.com/Ivan091/headwork/pull/7";
    store
        .record_pr(
            worker.id,
            &PrSeen {
                repo: "Ivan091/headwork",
                number: 7,
                url,
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
    let pr_id = store.prs_to_poll(14).unwrap()[0].pr_id;
    let seen = |gh_id, counting| SeenComment {
        gh_id,
        database_id: None,
        kind: CommentKind::Thread,
        thread_id: Some("T"),
        resolved: false,
        author: "Ivan091",
        body: "rename this\nand that",
        path: Some("src/a.rs"),
        line: Some(4),
        created_at: "2026-12-01T10:00:00Z",
        edited_at: None,
        review_id: None,
        counting,
    };
    store
        .record_pr_comment(pr_id, &seen("C_1", Counting::Counts), Actor::Tick)
        .unwrap();
    store
        .record_pr_comment(pr_id, &seen("C_2", Counting::Bot), Actor::Tick)
        .unwrap();
    let comments = store.item_view(id).unwrap().comments;
    assert_eq!(comments.len(), 1, "the bot's comment is not listed");
    assert_eq!(
        (
            comments[0].pr_number,
            comments[0].state.as_str(),
            comments[0].path.as_deref(),
            comments[0].line,
            comments[0].task.as_str()
        ),
        (7, "new", Some("src/a.rs"), Some(4), "me-sim-work")
    );
}

#[test]
fn the_pull_request_links_of_an_item_leave_out_the_closed_ones() {
    let (mut store, config) = store();
    let id = plain(&mut store, "with pull requests");
    let worker = task(&mut store, &config, "work");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    let url = |number: i64| format!("https://github.com/o/r/pull/{number}");
    for (number, state) in [(1, "open"), (2, "closed"), (3, "merged")] {
        store
            .record_pr(
                worker.id,
                &PrSeen {
                    repo: "o/r",
                    number,
                    url: &url(number),
                    state,
                },
                Actor::Tick,
            )
            .unwrap();
    }
    assert_eq!(store.item_pr_urls(id).unwrap(), [url(1), url(3)]);
}
