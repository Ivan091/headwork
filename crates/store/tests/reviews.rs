//! Reviews in the store: requests, the state machine through `move_review`, node runs and findings.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork_core::review::{
    Flow, Instance, Level, NodeId, ReviewRefusal, ReviewTrigger, members, ready, round_complete,
};
use headwork_core::{
    Actor, Config, FindingVerdict, NodeState, PermissionMode, ProjectName, Resolution, ReviewState,
    Severity, Slug, TaskRequest,
};
use headwork_store::{EventFilter, NewFinding, NewTask, ReviewError, Store, TaskId};

fn store_with_task() -> (Store, TaskId) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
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

fn code() -> Flow {
    Flow::parse(include_str!("../../../flows/code.toml")).unwrap()
}

const fn finding(summary: &str) -> NewFinding<'_> {
    NewFinding {
        file: Some("src/lib.rs"),
        line: Some(7),
        severity: Severity::Important,
        summary,
        scenario: "x",
    }
}

#[test]
fn a_task_holds_one_open_review_at_a_time() {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Standard, "the park path", Actor::Hook)
        .unwrap();
    assert_eq!(
        review.state,
        ReviewState::Requested,
        "a new review waits to be started"
    );
    assert_eq!(
        (review.round, review.level, review.focus.as_str()),
        (1, Level::Standard, "the park path"),
        "{review:?}"
    );
    let again = store.request_review(task, "code", Level::Light, "", Actor::Hook);
    assert!(
        matches!(again, Err(ReviewError::Running { id, state: ReviewState::Requested }) if id == review.id),
        "{again:?}"
    );
    assert_eq!(
        store.open_review(task).unwrap().map(|row| row.id),
        Some(review.id),
        "found from the task"
    );
    let events = store
        .events(EventFilter {
            task: Some(task),
            limit: 100,
        })
        .unwrap();
    assert!(
        events.iter().any(|event| event.kind == "review-requested"),
        "the request is logged"
    );
    store
        .move_review(review.id, ReviewTrigger::Cancel, false, false, Actor::User)
        .unwrap();
    assert!(
        store.open_review(task).unwrap().is_none(),
        "a cancelled review is not open"
    );
    let next = store
        .request_review(task, "code", Level::Light, "", Actor::Hook)
        .unwrap();
    assert_eq!(
        store.reviews_of(task).unwrap().len(),
        2,
        "both reviews are kept"
    );
    assert_ne!(next.id, review.id, "a new row");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one review walked from request to finish"
)]
fn a_level_two_review_runs_its_nodes_verifies_and_finishes() {
    let (mut store, task) = store_with_task();
    let flow = code();
    let review = store
        .request_review(task, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    let review = store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    let started = store
        .events(EventFilter {
            task: Some(task),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "review-start")
        .unwrap()
        .data;
    assert_eq!(
        (&started["review"], &started["from"], &started["to"]),
        (
            &serde_json::json!(review.id),
            &serde_json::json!("requested"),
            &serde_json::json!("running")
        ),
        "the move is logged with both states"
    );
    let review = store
        .set_review_target(review.id, None, "base", "head", Actor::Tick)
        .unwrap();
    assert_eq!(
        review.head_sha.as_deref(),
        Some("head"),
        "the commit under review is pinned"
    );
    assert_eq!(
        review.reviewed_sha, None,
        "only the start (with its part) pins what round 1 reviews; a review without it keeps later rounds whole"
    );

    let first = ready(
        &flow,
        Level::Standard,
        &store.review_progress(&review).unwrap(),
    );
    store.take_review_nodes(&review, &first).unwrap();
    assert!(
        ready(
            &flow,
            Level::Standard,
            &store.review_progress(&review).unwrap()
        )
        .is_empty(),
        "taken nodes are not ready again"
    );
    let early = store.move_review(
        review.id,
        ReviewTrigger::Deliver,
        false,
        false,
        Actor::Worker,
    );
    assert!(
        matches!(
            early,
            Err(ReviewError::Refused {
                refusal: ReviewRefusal::NodesOpen,
                ..
            })
        ),
        "{early:?}"
    );

    let mut ids = Vec::new();
    for instance in &first {
        let findings: Vec<NewFinding<'_>> = if instance.node.as_str() == "correctness" {
            vec![finding("off by one"), finding("wrong default")]
        } else {
            Vec::new()
        };
        ids.extend(
            store
                .finish_review_node(
                    &review,
                    instance,
                    NodeState::Done,
                    &findings,
                    &[],
                    Actor::Worker,
                )
                .unwrap(),
        );
    }
    let verify = ready(
        &flow,
        Level::Standard,
        &store.review_progress(&review).unwrap(),
    );
    assert_eq!(
        verify
            .iter()
            .map(|instance| instance.item)
            .collect::<Vec<_>>(),
        [ids[0]],
        "one verifier for correctness's findings at level 2"
    );
    let progress = store.review_progress(&review).unwrap();
    assert_eq!(
        members(&flow, Level::Standard, &progress, &verify[0]),
        ids,
        "it checks both"
    );
    assert_eq!(
        progress.files.get(&ids[0]),
        Some(&Some("src/lib.rs".to_owned())),
        "the progress knows each finding's file"
    );
    for (id, verdict) in ids
        .iter()
        .zip([FindingVerdict::Confirmed, FindingVerdict::Rejected])
    {
        store.set_finding_verdict(*id, verdict).unwrap();
    }
    store
        .finish_review_node(
            &review,
            &verify[0],
            NodeState::Done,
            &[],
            &[],
            Actor::Worker,
        )
        .unwrap();
    assert!(
        round_complete(
            &flow,
            Level::Standard,
            &store.review_progress(&review).unwrap()
        ),
        "the round is complete"
    );
    let review = store
        .move_review(
            review.id,
            ReviewTrigger::Deliver,
            true,
            false,
            Actor::Worker,
        )
        .unwrap();
    assert_eq!(review.state, ReviewState::Delivered, "delivered");

    let findings = store.review_findings(review.id).unwrap();
    let passed: Vec<i64> = findings
        .iter()
        .filter(|f| f.verdict.is_none_or(FindingVerdict::passes))
        .map(|f| f.id)
        .collect();
    assert_eq!(passed, [ids[0]], "only the confirmed finding goes on");
    store
        .resolve_finding(
            passed[0],
            Resolution::Open,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    assert_eq!(
        store.delivered_findings(task).unwrap(),
        1,
        "a delivered finding counts against the task's cap"
    );
    let refused = store.move_review(
        review.id,
        ReviewTrigger::Resolve,
        true,
        false,
        Actor::Worker,
    );
    assert!(
        matches!(
            refused,
            Err(ReviewError::Refused {
                refusal: ReviewRefusal::FindingsOpen(1),
                ..
            })
        ),
        "{refused:?}"
    );

    store
        .resolve_finding(
            passed[0],
            Resolution::Fixed,
            Some("fixed in abc"),
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    let review = store
        .move_review(
            review.id,
            ReviewTrigger::Resolve,
            true,
            false,
            Actor::Worker,
        )
        .unwrap();
    assert_eq!(
        review.state,
        ReviewState::Rechecking,
        "the fix waits on its re-check"
    );
    assert_eq!(
        store.finding_counts(&review).unwrap().awaiting_verdict,
        1,
        "one fix to re-check"
    );
    store
        .resolve_finding(
            passed[0],
            Resolution::FixAccepted,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    let counts = store.finding_counts(&review).unwrap();
    assert_eq!(
        (
            counts.awaiting_verdict,
            counts.fixed,
            counts.fixed_important
        ),
        (0, 1, 1),
        "{counts:?}"
    );
    let review = store
        .move_review(
            review.id,
            ReviewTrigger::Verdict,
            true,
            false,
            Actor::Worker,
        )
        .unwrap();
    let review = store
        .move_review(review.id, ReviewTrigger::Finish, true, false, Actor::Worker)
        .unwrap();
    assert_eq!(review.state, ReviewState::Done, "finished");
    assert!(review.finished_at.is_some(), "the finish time is kept");
    let row = &store.review_findings(review.id).unwrap()[0];
    assert_eq!(
        (row.resolution, row.note.as_deref()),
        (Some(Resolution::FixAccepted), Some("fixed in abc")),
        "{row:?}"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one review walked through two rounds"
)]
fn a_due_round_starts_round_two_with_fresh_nodes() {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Strict, "", Actor::Hook)
        .unwrap();
    let pinned = store
        .set_review_target(review.id, Some(task), "base", "head1", Actor::Tick)
        .unwrap();
    assert_eq!(
        (
            pinned.reviewed_sha.as_deref(),
            pinned.round_base_sha.as_deref()
        ),
        (Some("head1"), None),
        "the start pins the head round 1 reviews"
    );
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    let review = store.review(review.id).unwrap().unwrap();
    assert_eq!(
        (
            review.reviewed_sha.as_deref(),
            review.round_base_sha.as_deref()
        ),
        (Some("head1"), None),
        "starting is no new round"
    );
    let correctness = Instance {
        node: NodeId::new("correctness").unwrap(),
        item: 0,
    };
    let ids = store
        .finish_review_node(
            &review,
            &correctness,
            NodeState::Done,
            &[finding("race")],
            &[],
            Actor::Worker,
        )
        .unwrap();
    store
        .move_review(
            review.id,
            ReviewTrigger::Deliver,
            true,
            false,
            Actor::Worker,
        )
        .unwrap();
    store
        .resolve_finding(
            ids[0],
            Resolution::Fixed,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    let resolved = store
        .set_review_target(review.id, None, "base", "head2", Actor::Tick)
        .unwrap();
    assert_eq!(
        (
            resolved.head_sha.as_deref(),
            resolved.reviewed_sha.as_deref()
        ),
        (Some("head2"), Some("head1")),
        "a resolve moves the head, not what round 1 reviewed"
    );
    store
        .move_review(
            review.id,
            ReviewTrigger::Resolve,
            true,
            false,
            Actor::Worker,
        )
        .unwrap();
    store
        .resolve_finding(
            ids[0],
            Resolution::FixAccepted,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    let review = store
        .move_review(review.id, ReviewTrigger::Verdict, true, true, Actor::Worker)
        .unwrap();
    assert_eq!(
        (review.state, review.round),
        (ReviewState::Running, 2),
        "round two runs"
    );
    assert_eq!(
        (
            review.round_base_sha.as_deref(),
            review.reviewed_sha.as_deref()
        ),
        (Some("head1"), Some("head2")),
        "round two reviews the fix commits head1..head2"
    );
    assert_eq!(
        store
            .fixed_important_nodes(review.id, 1)
            .unwrap()
            .into_iter()
            .map(|node| node.to_string())
            .collect::<Vec<_>>(),
        ["correctness"],
        "the node whose important finding was fixed in round one"
    );
    assert!(
        store
            .fixed_important_nodes(review.id, 2)
            .unwrap()
            .is_empty(),
        "nothing fixed in round two yet"
    );
    assert!(
        store.review_progress(&review).unwrap().instances.is_empty(),
        "round two starts with no node run"
    );
    assert_eq!(
        store.finding_counts(&review).unwrap().fixed,
        0,
        "round two has fixed nothing yet"
    );
}

#[test]
fn late_commits_are_flagged_and_reset_when_the_next_round_starts() {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Light, "", Actor::Hook)
        .unwrap();
    assert!(!review.late_commits, "a new review has none");
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    store
        .set_review_target(review.id, None, "base", "head", Actor::Tick)
        .unwrap();
    store
        .move_review(
            review.id,
            ReviewTrigger::Deliver,
            true,
            false,
            Actor::Worker,
        )
        .unwrap();
    let review = store.set_late_commits(review.id, true).unwrap();
    assert!(review.late_commits, "flagged at delivery");
    store
        .move_review(
            review.id,
            ReviewTrigger::Resolve,
            true,
            false,
            Actor::Worker,
        )
        .unwrap();
    let review = store
        .move_review(review.id, ReviewTrigger::Verdict, true, true, Actor::Worker)
        .unwrap();
    assert_eq!(
        (review.round, review.state, review.late_commits),
        (2, ReviewState::Running, false),
        "the next round starts clean"
    );
}

#[test]
fn the_failed_state_migration_keeps_reviews_nodes_and_findings() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let rebuild = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("reviews_new"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(rebuild).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    conn.execute(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tasks (project, slug, kind, state, model, brief_path, queued_at, updated_at)
         VALUES ('demo', 'lead', 'task', 'working', 'haiku', 'b.md', 'now', 'now')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO reviews (task_id, flow, level, state, requested_at, base_sha, head_sha, reviewed_sha, late_commits, round)
         VALUES (1, 'code', 2, 'rechecking', '2026-11-29T10:00:00.000Z', 'b', 'h', 'h', 1, 2)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO review_nodes (review_id, round, node, state) VALUES (1, 1, 'bugs', 'done')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO review_findings (review_id, round, node, severity, summary, scenario, resolution)
         VALUES (1, 1, 'bugs', 'important', 's', 'x', 'open')",
        [],
    )
    .unwrap();
    headwork_store::migrate(&mut conn).unwrap();
    let violations: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(violations, 0, "every foreign key holds");
    let row: (String, i64, i64, String, i64) = conn
        .query_row(
            "SELECT state, round, late_commits, reviewed_sha, respawns FROM reviews WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        row,
        ("rechecking".to_owned(), 2, 1, "h".to_owned(), 0),
        "the review kept its columns"
    );
    for (table, want) in [("review_nodes", 1_i64), ("review_findings", 1)] {
        let n: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(n, want, "{table} kept");
    }
    conn.execute("UPDATE reviews SET state = 'failed' WHERE id = 1", [])
        .unwrap();
    let indexes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('reviews_task', 'reviews_part')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(indexes, 2, "both indexes are back");
}

#[test]
fn a_failed_review_finishes_and_is_no_longer_open() {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    let failed = store
        .move_review(review.id, ReviewTrigger::Fail, false, false, Actor::Tick)
        .unwrap();
    assert_eq!(failed.state, ReviewState::Failed, "failed");
    assert!(failed.finished_at.is_some(), "finished_at set");
    assert!(store.open_review(task).unwrap().is_none(), "no longer open");
}

fn instance(node: &str) -> Instance {
    Instance {
        node: NodeId::new(node).unwrap(),
        item: 0,
    }
}

fn review_with_a_done_and_a_running_node() -> (Store, TaskId, i64) {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(task), "base", "head", Actor::Tick)
        .unwrap();
    let review = store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    store
        .take_review_nodes(&review, &[instance("correctness"), instance("tests")])
        .unwrap();
    store
        .finish_review_node(
            &review,
            &instance("correctness"),
            NodeState::Done,
            &[finding("race")],
            &[],
            Actor::Worker,
        )
        .unwrap();
    (store, task, review.id)
}

fn node_states(store: &Store, review: i64) -> (Option<NodeState>, Option<NodeState>) {
    let review = store.review(review).unwrap().unwrap();
    let progress = store.review_progress(&review).unwrap();
    (
        progress.instances.get(&instance("correctness")).copied(),
        progress.instances.get(&instance("tests")).copied(),
    )
}

#[test]
fn forgetting_the_running_nodes_of_a_part_keeps_done_nodes_and_findings() {
    let (store, part, review) = review_with_a_done_and_a_running_node();
    store
        .forget_running_review_nodes(TaskId(part.0 + 1))
        .unwrap();
    assert_eq!(
        node_states(&store, review),
        (Some(NodeState::Done), Some(NodeState::Running)),
        "a task that reviews nothing changes nothing"
    );
    store.forget_running_review_nodes(part).unwrap();
    assert_eq!(
        node_states(&store, review),
        (Some(NodeState::Done), None),
        "the running node is forgotten, the done one stays"
    );
    assert_eq!(
        store.review_findings(review).unwrap().len(),
        1,
        "findings stay"
    );
}

#[test]
fn a_closed_review_keeps_its_running_nodes_and_has_no_reviewer_at_work() {
    for trigger in [ReviewTrigger::Cancel, ReviewTrigger::Fail] {
        let (mut store, part, review) = review_with_a_done_and_a_running_node();
        assert!(
            store.open_review_of_part(part).unwrap().is_some(),
            "open: {trigger:?}"
        );
        assert!(
            store
                .open_review_of_part(TaskId(part.0 + 1))
                .unwrap()
                .is_none(),
            "another task reviews nothing: {trigger:?}"
        );
        store
            .move_review(review, trigger, false, false, Actor::Tick)
            .unwrap();
        let before = node_states(&store, review);
        assert_eq!(before.1, Some(NodeState::Running), "{trigger:?}");
        store.forget_running_review_nodes(part).unwrap();
        assert_eq!(node_states(&store, review), before, "{trigger:?}");
        assert!(
            store.open_review_of_part(part).unwrap().is_none(),
            "closed: {trigger:?}"
        );
    }
}

fn review_with_one_finding() -> (Store, TaskId, i64, i64) {
    let (mut store, task) = store_with_task();
    let review = store
        .request_review(task, "code", Level::Strict, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(task), "base", "head1", Actor::Tick)
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    let review = store.review(review.id).unwrap().unwrap();
    let instance = Instance {
        node: NodeId::new("correctness").unwrap(),
        item: 0,
    };
    let ids = store
        .finish_review_node(
            &review,
            &instance,
            NodeState::Done,
            &[finding("race")],
            &[],
            Actor::Worker,
        )
        .unwrap();
    (store, task, review.id, ids[0])
}

#[test]
fn every_move_of_a_finding_is_one_event_and_an_unchanged_write_is_none() {
    use headwork_store::FindingBy;
    let (mut store, task, review, finding) = review_with_one_finding();
    let moves = [
        (Resolution::Open, None, FindingBy::Reviewer),
        (Resolution::Disputed, Some("not a race"), FindingBy::Lead),
        (Resolution::ReviewerKept, None, FindingBy::Reviewer),
        (Resolution::Fixed, Some("fixed in abc"), FindingBy::Lead),
        (Resolution::FixAccepted, None, FindingBy::Reviewer),
    ];
    for (resolution, note, by) in moves {
        store
            .resolve_finding(finding, resolution, note, false, by, Actor::Hook)
            .unwrap();
    }
    store
        .resolve_finding(
            finding,
            Resolution::FixAccepted,
            None,
            false,
            FindingBy::Tick,
            Actor::Tick,
        )
        .unwrap();
    store
        .resolve_finding(
            finding,
            Resolution::FixAccepted,
            Some("fixed in abc"),
            false,
            FindingBy::Tick,
            Actor::Tick,
        )
        .unwrap();
    let events = store.review_finding_events(review).unwrap();
    let path: Vec<(Option<&str>, &str, Option<&str>, &str)> = events
        .iter()
        .map(|e| {
            (
                e.from.as_deref(),
                e.to.as_str(),
                e.note.as_deref(),
                e.by.as_str(),
            )
        })
        .collect();
    assert_eq!(
        path,
        [
            (None, "open", None, "reviewer"),
            (Some("open"), "disputed", Some("not a race"), "lead"),
            (Some("disputed"), "reviewer-kept", None, "reviewer"),
            (Some("reviewer-kept"), "fixed", Some("fixed in abc"), "lead"),
            (Some("fixed"), "fix-accepted", None, "reviewer"),
        ],
        "the repeated write logs nothing; a note alone that equals the stored one logs nothing"
    );
    let logged = store
        .events(EventFilter {
            task: Some(task),
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "review-finding")
        .count();
    assert_eq!(logged, 5, "the events belong to the review's lead task");
}

#[test]
fn a_changed_note_alone_is_an_event() {
    use headwork_store::FindingBy;
    let (mut store, _, review, finding) = review_with_one_finding();
    store
        .resolve_finding(
            finding,
            Resolution::Disputed,
            Some("first"),
            false,
            FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    store
        .resolve_finding(
            finding,
            Resolution::Disputed,
            Some("second"),
            false,
            FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    assert_eq!(
        store.review_finding_events(review).unwrap().len(),
        2,
        "the new note is kept"
    );
}

#[test]
fn the_ask_header_column_exists_and_holds_the_header() {
    use headwork_core::AskKind;
    use headwork_store::NewAsk;
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    let ask = store
        .open_ask(
            &NewAsk {
                task_id: None,
                session_id: None,
                kind: AskKind::Question,
                question: "Which?".to_owned(),
                options: vec!["a".to_owned(), "b".to_owned()],
                header: Some("Approach".to_owned()),
            },
            Actor::Hook,
        )
        .unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('asks')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        columns.contains(&"header".to_owned()),
        "migration 0044 added the column: {columns:?}"
    );
    assert_eq!(
        store.ask_header(ask).unwrap().as_deref(),
        Some("Approach"),
        "the header is stored"
    );
}
