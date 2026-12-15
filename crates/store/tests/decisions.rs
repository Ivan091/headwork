//! Decisions and review outcomes stored on the ticket: an answered ask becomes a decision row, a review's end its summary.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, MoveVia, OutputKind, Target, parse,
};
use headwork_core::review::{Level, ReviewTrigger};
use headwork_core::{
    Actor, AskKind, Config, PermissionMode, ProjectName, ReviewState, Slug, TaskRequest,
};
use headwork_store::{BacklogMove, EventFilter, ItemShape, NewAsk, NewTask, Store, Task, migrate};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = parse(&format!("## me-sim\n\n- [ ] {text}\n"))
        .items
        .remove(0);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn shaped(store: &mut Store, text: &str, shape: &ItemShape) -> i64 {
    store
        .add_backlog_item_shaped(&draft(text), Actor::User, BacklogActor::User, None, shape)
        .unwrap()
        .id
}

fn plain(store: &mut Store, text: &str) -> i64 {
    shaped(store, text, &ItemShape::default())
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    store
        .create_task(
            config,
            &NewTask {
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

fn link(store: &mut Store, item: i64, worker: &Task) {
    store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(worker.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
}

fn ask(
    store: &mut Store,
    task: &Task,
    kind: AskKind,
    question: &str,
    session: Option<&str>,
) -> headwork_store::AskId {
    store
        .open_ask(
            &NewAsk {
                task_id: Some(task.id),
                session_id: session.map(str::to_owned),
                kind,
                question: question.to_owned(),
                options: vec!["Yes".to_owned(), "No".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap()
}

#[test]
fn an_answered_ask_becomes_a_decision_on_the_linked_item() {
    let (mut store, config) = store();
    let item = plain(&mut store, "decide");
    let other = plain(&mut store, "other");
    let worker = task(&mut store, &config, "worker");
    link(&mut store, item, &worker);
    let id = ask(
        &mut store,
        &worker,
        AskKind::Question,
        "Keep the cache?",
        None,
    );
    store.answer_ask(id, "Yes", Actor::User).unwrap();
    let outputs = store.item_outputs(item).unwrap();
    let decision = outputs.newest(OutputKind::Decision).unwrap();
    assert_eq!(decision.title, "Keep the cache?", "title");
    assert_eq!(decision.task_id, Some(worker.id.0), "task");
    assert!(
        decision.body.contains(
            "- Yes
- No"
        ) && decision.body.ends_with("Answer: Yes"),
        "{}",
        decision.body
    );
    assert_eq!(decision.meta["ask"], id.0, "ask id");
    assert_eq!(decision.meta["answer"], "Yes", "answer");
    assert_eq!(
        decision.meta["options"],
        serde_json::json!(["Yes", "No"]),
        "options"
    );
    assert_eq!(decision.meta["channel"], "user", "channel");
    assert!(decision.meta["answered_at"].is_string(), "time");
    assert!(
        store.item_outputs(other).unwrap().current.is_empty(),
        "the other item has none"
    );
}

#[test]
fn decisions_with_the_same_question_all_stay_and_other_asks_leave_none() {
    let (mut store, config) = store();
    let item = plain(&mut store, "decide");
    let worker = task(&mut store, &config, "worker");
    link(&mut store, item, &worker);
    for answer in ["Yes", "No"] {
        let id = ask(&mut store, &worker, AskKind::Review, "Review?", None);
        store.answer_ask(id, answer, Actor::Hook).unwrap();
    }
    let id = ask(&mut store, &worker, AskKind::Permission, "Allow ls?", None);
    store.answer_ask(id, "Yes", Actor::Hook).unwrap();
    let outputs = store.item_outputs(item).unwrap();
    assert_eq!(outputs.current.len(), 2, "two decisions, no permission row");
    assert!(outputs.history.is_empty(), "none superseded");
    assert_eq!(
        outputs.current[0].meta["channel"], "hook",
        "answered by the hook"
    );
}

#[test]
fn an_ask_of_an_unlinked_task_leaves_nothing() {
    let (mut store, config) = store();
    let bystander = plain(&mut store, "bystander");
    let worker = task(&mut store, &config, "worker");
    let id = ask(&mut store, &worker, AskKind::Question, "Q?", None);
    store.answer_ask(id, "Yes", Actor::User).unwrap();
    assert!(
        store.item_outputs(bystander).unwrap().current.is_empty(),
        "no decision row on any item"
    );
    let events = store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap();
    assert!(
        events.iter().all(|event| event.kind != "item-output-added"),
        "no output was stored"
    );
}

#[test]
fn answering_an_ask_twice_stores_one_decision() {
    let (mut store, config) = store();
    let item = plain(&mut store, "decide");
    let worker = task(&mut store, &config, "worker");
    link(&mut store, item, &worker);
    let id = ask(&mut store, &worker, AskKind::Question, "Once?", None);
    store.answer_ask(id, "Yes", Actor::User).unwrap();
    store.answer_ask(id, "Yes", Actor::User).unwrap_err();
    assert_eq!(
        store.item_outputs(item).unwrap().current.len(),
        1,
        "one row"
    );
}

#[test]
fn a_finished_review_stores_an_approved_outcome_and_a_summary() {
    let (mut store, config) = store();
    let item = plain(&mut store, "reviewed");
    let worker = task(&mut store, &config, "worker");
    link(&mut store, item, &worker);
    let review = store
        .request_review(worker.id, "code", Level::Standard, "", Actor::User)
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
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
    let done = store
        .move_review(review.id, ReviewTrigger::Finish, true, false, Actor::Worker)
        .unwrap();
    assert_eq!(done.state, ReviewState::Done, "finished");
    let view = store.item_view(item).unwrap();
    assert_eq!(
        view.reviews[0].outcome.as_deref(),
        Some("approved"),
        "outcome"
    );
    assert!(
        view.reviews[0].summary.contains("0 finding(s)"),
        "{}",
        view.reviews[0].summary
    );
    let summary = view.outputs.newest(OutputKind::ReviewSummary).unwrap();
    assert_eq!(
        summary.title,
        format!("Review {}: approved", review.id),
        "title"
    );
    assert_eq!(summary.meta["outcome"], "approved", "meta");
}

#[test]
fn a_review_end_stores_outcome_and_summary_on_the_review_and_the_item() {
    let (mut store, config) = store();
    let item = plain(&mut store, "reviewed");
    let worker = task(&mut store, &config, "worker");
    link(&mut store, item, &worker);
    let dropped = store
        .request_review(worker.id, "code", Level::Standard, "", Actor::User)
        .unwrap();
    store
        .move_review(dropped.id, ReviewTrigger::Cancel, false, false, Actor::User)
        .unwrap();
    let failed = store
        .request_review(worker.id, "code", Level::Standard, "", Actor::User)
        .unwrap();
    store
        .move_review(failed.id, ReviewTrigger::Fail, false, false, Actor::Tick)
        .unwrap();
    let view = store.item_view(item).unwrap();
    let outcomes: Vec<_> = view
        .reviews
        .iter()
        .map(|review| review.outcome.as_deref())
        .collect();
    assert_eq!(outcomes, [Some("dropped"), Some("failed")], "{outcomes:?}");
    assert!(
        view.reviews[0].summary.contains("dropped"),
        "{}",
        view.reviews[0].summary
    );
    let titles: Vec<_> = view
        .outputs
        .current
        .iter()
        .filter(|output| output.kind == "review_summary")
        .map(|output| output.title.clone())
        .collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
}

#[test]
fn migration_0042_backfills_decisions_and_review_outcomes() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let before = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("ADD COLUMN outcome"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(before).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    let run = |sql: &str| conn.execute_batch(sql).unwrap();
    run("INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');
         INSERT INTO tasks (project, slug, kind, state, model, brief_path, queued_at, updated_at)
             VALUES ('demo', 'a', 'task', 'working', 'haiku', 'b.md', 'now', 'now'),
                    ('demo', 'b', 'task', 'working', 'haiku', 'b.md', 'now', 'now');
         INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at, task_id)
             VALUES (1, 'demo', 'item', 'in_progress', 'agent', 1, 'now', 'now', 1);
         INSERT INTO item_tasks (item_id, task_id, role, linked_at) VALUES (1, 1, 'worker', 'now');
         INSERT INTO asks (task_id, kind, question, options, state, answer, created_at, answered_at) VALUES
             (1, 'question', 'Keep it?', '[\"Yes\",\"No\"]', 'answered', 'No', 'c', 'a'),
             (1, 'question', 'Settled?', '[\"Yes\"]', 'answered', 'headwork: settled as kept', 'c', 'a'),
             (1, 'permission', 'Allow?', '[\"Yes\"]', 'answered', 'Yes', 'c', 'a'),
             (2, 'question', 'Unlinked?', '[\"Yes\"]', 'answered', 'Yes', 'c', 'a'),
             (1, 'question', 'Open?', '[\"Yes\"]', 'open', NULL, 'c', NULL);
         INSERT INTO reviews (task_id, flow, level, state, requested_at) VALUES
             (1, 'code', 1, 'cancelled', 'r'), (1, 'code', 1, 'failed', 'r'), (1, 'code', 1, 'done', 'r'),
             (1, 'code', 1, 'done', 'r'), (1, 'code', 1, 'running', 'r');
         INSERT INTO review_findings (review_id, round, node, severity, summary, scenario, resolution) VALUES
             (4, 1, 'n', 'nit', 's', 'c', 'fix-accepted');");
    migrate(&mut conn).unwrap();
    let decisions: Vec<(i64, String, String)> = conn
        .prepare("SELECT item_id, title, body FROM item_outputs WHERE kind = 'decision'")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        decisions,
        [(
            1,
            "Keep it?".to_owned(),
            "Keep it?\n\nOptions:\n- Yes\n- No\n\nAnswer: No".to_owned()
        )]
    );
    let outcomes: Vec<Option<String>> = conn
        .prepare("SELECT outcome FROM reviews ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let expected = ["dropped", "failed", "approved", "fixed"].map(|word| Some(word.to_owned()));
    assert_eq!(outcomes[..4], expected, "{outcomes:?}");
    assert_eq!(outcomes[4], None, "a running review has none");
}

fn review_of(store: &mut Store, worker: &Task) -> headwork_store::ReviewRow {
    let review = store
        .request_review(worker.id, "code", Level::Standard, "", Actor::User)
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap()
}

fn finish(store: &mut Store, review: i64) {
    store
        .move_review(review, ReviewTrigger::Deliver, true, false, Actor::Worker)
        .unwrap();
    store
        .move_review(review, ReviewTrigger::Finish, true, false, Actor::Worker)
        .unwrap();
}

fn review_summaries(store: &Store, item: i64) -> usize {
    store
        .item_outputs(item)
        .unwrap()
        .current
        .iter()
        .filter(|output| output.kind == "review_summary")
        .count()
}

#[test]
fn migration_0042_backfill_outcomes_follow_the_findings_and_the_item_link_falls_back_to_item_tasks()
{
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let before = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("ADD COLUMN outcome"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(before).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');
         INSERT INTO tasks (project, slug, kind, state, model, brief_path, queued_at, updated_at)
             VALUES ('demo', 'a', 'task', 'working', 'haiku', 'b.md', 'now', 'now'),
                    ('demo', 'b', 'task', 'working', 'haiku', 'b.md', 'now', 'now');
         INSERT INTO backlog_items (id, project, text, status, owner, position, created_at, updated_at, task_id)
             VALUES (1, 'demo', 'live', 'in_progress', 'agent', 1, 'now', 'now', 1),
                    (2, 'demo', 'past', 'done', 'agent', 2, 'now', 'now', NULL);
         INSERT INTO item_tasks (item_id, task_id, role, linked_at) VALUES (1, 1, 'worker', 'now'), (2, 2, 'worker', 'now');
         INSERT INTO asks (task_id, kind, question, options, state, answer, created_at, answered_at) VALUES
             (2, 'question', 'Past?', '[\"Yes\"]', 'answered', 'Yes', 'c', 'a');
         INSERT INTO reviews (task_id, flow, level, state, requested_at) VALUES
             (1, 'code', 1, 'done', 'r'), (1, 'code', 1, 'done', 'r'), (2, 'code', 1, 'done', 'r');
         INSERT INTO review_findings (review_id, round, node, severity, summary, scenario, resolution) VALUES
             (1, 1, 'n', 'nit', 's', 'c', 'user-kept'),
             (2, 1, 'n', 'nit', 's', 'c', 'fixed'),
             (3, 1, 'n', 'nit', 's', 'c', 'fixed');",
    )
    .unwrap();
    migrate(&mut conn).unwrap();
    let outcomes: Vec<String> = conn
        .prepare("SELECT outcome FROM reviews ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(outcomes[1..], ["fixed", "fixed"], "{outcomes:?}");
    assert_eq!(
        outcomes[0], "approved",
        "a user-kept finding alone counts for nothing: {outcomes:?}"
    );
    let decision_items: Vec<i64> = conn
        .prepare("SELECT item_id FROM item_outputs WHERE kind = 'decision'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(decision_items, [2], "the decision falls back to item_tasks");
}

#[test]
fn a_review_with_fixed_and_disputed_findings_ends_fixed_and_lists_each_finding() {
    let (mut store, config) = store();
    let item = plain(&mut store, "reviewed");
    let worker = task(&mut store, &config, "worker");
    link(&mut store, item, &worker);
    let review = review_of(&mut store, &worker);
    let instance = headwork_core::review::Instance {
        node: headwork_core::review::NodeId::new("correctness").unwrap(),
        item: 0,
    };
    let make = |summary| headwork_store::NewFinding {
        file: Some("src/lib.rs"),
        line: Some(7),
        severity: headwork_core::Severity::Important,
        summary,
        scenario: "x",
    };
    let ids = store
        .finish_review_node(
            &review,
            &instance,
            headwork_core::NodeState::Done,
            &[make("off by one"), make("wrong default")],
            &[],
            Actor::Worker,
        )
        .unwrap();
    store
        .resolve_finding(
            ids[0],
            headwork_core::Resolution::FixAccepted,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    store
        .resolve_finding(
            ids[1],
            headwork_core::Resolution::DisputeAccepted,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    finish(&mut store, review.id);
    let view = store.item_view(item).unwrap();
    assert_eq!(view.reviews[0].outcome.as_deref(), Some("fixed"), "outcome");
    let summary = view.outputs.newest(OutputKind::ReviewSummary).unwrap();
    assert_eq!(
        summary.title,
        format!("Review {}: fixed", review.id),
        "title"
    );
    assert_eq!(summary.meta["findings"], 2, "meta");
    assert!(
        summary
            .body
            .contains("2 finding(s): 1 dispute-accepted, 1 fix-accepted"),
        "{}",
        summary.body
    );
    assert!(
        summary
            .body
            .contains("- [fix-accepted] important (src/lib.rs:7): off by one"),
        "{}",
        summary.body
    );
    assert!(
        summary
            .body
            .contains("- [dispute-accepted] important (src/lib.rs:7): wrong default"),
        "{}",
        summary.body
    );
}

#[test]
fn a_review_end_for_a_task_with_no_single_item_ends_the_review_and_stores_no_summary() {
    let (mut store, config) = store();
    let first = plain(&mut store, "first");
    let second = plain(&mut store, "second");
    let two = task(&mut store, &config, "two");
    link(&mut store, first, &two);
    link(&mut store, second, &two);
    let none = task(&mut store, &config, "none");
    for worker in [&two, &none] {
        let review = review_of(&mut store, worker);
        finish(&mut store, review.id);
        let ended = store.review(review.id).unwrap().unwrap();
        assert_eq!(ended.state, ReviewState::Done, "the review still ends");
    }
    assert_eq!(review_summaries(&store, first), 0, "several items");
    assert_eq!(review_summaries(&store, second), 0, "several items");
}

#[test]
fn a_second_answer_is_refused_and_logs_no_second_event() {
    let (mut store, config) = store();
    let worker = task(&mut store, &config, "worker");
    let id = ask(&mut store, &worker, AskKind::Question, "Once?", None);
    store.answer_ask(id, "Yes", Actor::User).unwrap();
    let error = store.answer_ask(id, "No", Actor::User).unwrap_err();
    assert!(
        matches!(error, headwork_store::StoreError::AskNotWaiting { .. }),
        "{error}"
    );
    assert!(
        error.to_string().contains("\"Yes\""),
        "names the first answer: {error}"
    );
    let events = store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "ask-answered")
            .count(),
        1,
        "one ask-answered event"
    );
}
