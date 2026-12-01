//! Review parts skip the worker queue and log how long they queued as `review-queued`.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::lifecycle::SessionFacts;
use headwork_core::review::Level;
use headwork_core::{
    Actor, Config, PermissionMode, ProjectName, Refusal, Slug, TaskRequest, TaskShape, Trigger,
};
use headwork_store::{EventFilter, NewTask, Store, StoreError, Task, TaskId};

fn config(max_workers: u32) -> Config {
    config_with(max_workers, "", "")
}

fn config_with(max_workers: u32, project_extra: &str, leads_section: &str) -> Config {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let text = std::fs::read_to_string(path)
        .unwrap()
        .replace("max_workers = 10", &format!("max_workers = {max_workers}"))
        .replace(
            "[project.me-sim]
",
            &format!(
                "[project.me-sim]
{project_extra}"
            ),
        );
    Config::parse(
        &format!(
            "{text}
{leads_section}
"
        ),
        "config.toml",
    )
    .unwrap()
}

struct Fixture {
    store: Store,
    config: Config,
    db: rusqlite::Connection,
    lead: Task,
    _dir: tempfile::TempDir,
}

fn create(
    store: &mut Store,
    config: &Config,
    slug: &str,
    kind: &str,
    shape: TaskShape<TaskId>,
) -> Task {
    let request = NewTask {
        request: TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: kind.to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: format!("briefs/{slug}.md"),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape,
    };
    store
        .create_task(config, &request, Actor::Orchestrator)
        .unwrap()
}

fn fixture(max_workers: u32) -> Fixture {
    fixture_with(config(max_workers))
}

fn fixture_with(config: Config) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config).unwrap();
    let lead = create(&mut store, &config, "feature", "scene", TaskShape::Lead);
    store.start_task(&config, lead.id, Actor::Tick).unwrap();
    store
        .transition(
            lead.id,
            &Trigger::SessionStarted(SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Hook,
        )
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    Fixture {
        store,
        config,
        db,
        lead,
        _dir: dir,
    }
}

fn review_part(f: &mut Fixture, slug: &str) -> Task {
    create(
        &mut f.store,
        &f.config,
        slug,
        "review",
        TaskShape::Part { parent: f.lead.id },
    )
}

fn queued_events(f: &Fixture) -> Vec<serde_json::Value> {
    f.store
        .events(EventFilter {
            task: Some(f.lead.id),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "review-queued")
        .map(|event| event.data)
        .collect()
}

#[test]
fn a_review_part_starts_while_the_lead_holds_the_only_slot() {
    let mut f = fixture(1);
    let ordinary = create(
        &mut f.store,
        &f.config,
        "scene-part",
        "scene",
        TaskShape::Part { parent: f.lead.id },
    );
    let refused = f.store.start_task(&f.config, ordinary.id, Actor::Tick);
    assert!(
        matches!(
            refused,
            Err(StoreError::Refused {
                refusal: Refusal::NoFreeSlot { max: 1 },
                ..
            })
        ),
        "an ordinary part waits: {refused:?}"
    );
    let part = review_part(&mut f, "feature-review");
    f.store.start_task(&f.config, part.id, Actor::Tick).unwrap();
    let ordinary_task = create(&mut f.store, &f.config, "plain", "scene", TaskShape::Lead);
    let plain = f.store.start_task(&f.config, ordinary_task.id, Actor::Tick);
    assert!(
        matches!(
            plain,
            Err(StoreError::Refused {
                refusal: Refusal::NoFreeSlot { max: 1 },
                ..
            })
        ),
        "an ordinary task still waits while the review runs: {plain:?}"
    );
}

#[test]
fn a_part_that_started_at_once_logs_zero_seconds_once() {
    let mut f = fixture(5);
    let review = f
        .store
        .request_review(f.lead.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    let part = review_part(&mut f, "feature-review");
    f.store.start_task(&f.config, part.id, Actor::Tick).unwrap();
    assert!(queued_events(&f).is_empty(), "no part on the review yet");
    f.store
        .set_review_target(review.id, Some(part.id), "base", "head", Actor::Tick)
        .unwrap();
    let logged = queued_events(&f);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(
        (0..=1).contains(&logged[0]["queued_s"].as_i64().unwrap()),
        "{logged:?}"
    );
    assert_eq!(logged[0]["part"], part.id.0, "{logged:?}");
    assert_eq!(logged[0]["review"], review.id, "{logged:?}");
    f.store.note_review_queued(review.id, Actor::Tick).unwrap();
    f.store
        .set_review_target(review.id, None, "base", "head2", Actor::Tick)
        .unwrap();
    assert_eq!(queued_events(&f).len(), 1, "logged once");
}

#[test]
fn a_part_that_waited_logs_how_long_when_it_starts() {
    let mut f = fixture(5);
    let review = f
        .store
        .request_review(f.lead.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    let part = review_part(&mut f, "feature-review");
    f.store
        .set_review_target(review.id, Some(part.id), "base", "head", Actor::Tick)
        .unwrap();
    f.store.note_review_queued(review.id, Actor::Tick).unwrap();
    assert!(queued_events(&f).is_empty(), "still queued, nothing logged");
    f.db.execute(
        "UPDATE tasks SET queued_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-90 seconds') WHERE id = ?1",
        [part.id.0],
    )
    .unwrap();
    f.store.start_task(&f.config, part.id, Actor::Tick).unwrap();
    let logged = queued_events(&f);
    assert_eq!(logged.len(), 1, "{logged:?}");
    let seconds = logged[0]["queued_s"].as_i64().unwrap();
    assert!((89..=93).contains(&seconds), "{seconds}");
}

#[test]
fn a_respawned_part_logs_its_own_figure() {
    let mut f = fixture(5);
    let review = f
        .store
        .request_review(f.lead.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    let first = review_part(&mut f, "feature-review");
    f.store
        .start_task(&f.config, first.id, Actor::Tick)
        .unwrap();
    f.store
        .set_review_target(review.id, Some(first.id), "base", "head", Actor::Tick)
        .unwrap();
    let second = review_part(&mut f, "feature-review-2");
    f.db.execute(
        "UPDATE tasks SET queued_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-40 seconds') WHERE id = ?1",
        [second.id.0],
    )
    .unwrap();
    f.store
        .start_task(&f.config, second.id, Actor::Tick)
        .unwrap();
    f.store
        .record_review_respawn(review.id, second.id, Actor::Tick)
        .unwrap();
    let logged = queued_events(&f);
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert_eq!(logged[0]["part"], first.id.0, "{logged:?}");
    assert_eq!(logged[1]["part"], second.id.0, "{logged:?}");
    assert!(logged[1]["queued_s"].as_i64().unwrap() >= 39, "{logged:?}");
}

fn refused_with(result: Result<headwork_core::Step, StoreError>) -> Refusal {
    match result {
        Err(StoreError::Refused { refusal, .. }) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_review_part_starts_with_the_project_cap_full_and_an_ordinary_part_waits() {
    let mut f = fixture_with(config_with(
        10,
        "max_workers = 1
",
        "",
    ));
    let ordinary = create(
        &mut f.store,
        &f.config,
        "scene-part",
        "scene",
        TaskShape::Part { parent: f.lead.id },
    );
    assert_eq!(
        refused_with(f.store.start_task(&f.config, ordinary.id, Actor::Tick)),
        Refusal::ProjectCapReached { cap: 1 }
    );
    let part = review_part(&mut f, "feature-review");
    f.store.start_task(&f.config, part.id, Actor::Tick).unwrap();
}

#[test]
fn a_review_part_starts_with_the_leads_max_parts_full_and_an_ordinary_part_waits() {
    let mut f = fixture_with(config_with(
        10,
        "",
        "[leads]
max_parts = 1
",
    ));
    let first = create(
        &mut f.store,
        &f.config,
        "scene-a",
        "scene",
        TaskShape::Part { parent: f.lead.id },
    );
    f.store
        .start_task(&f.config, first.id, Actor::Tick)
        .unwrap();
    let second = create(
        &mut f.store,
        &f.config,
        "scene-b",
        "scene",
        TaskShape::Part { parent: f.lead.id },
    );
    assert_eq!(
        refused_with(f.store.start_task(&f.config, second.id, Actor::Tick)),
        Refusal::PartCapReached { max: 1 }
    );
    let part = review_part(&mut f, "feature-review");
    f.store.start_task(&f.config, part.id, Actor::Tick).unwrap();
}

#[test]
fn a_review_kind_task_that_is_not_a_part_stays_capped() {
    let mut f = fixture(1);
    for (slug, shape) in [
        ("plain-review", TaskShape::Plain),
        ("lead-review", TaskShape::Lead),
    ] {
        let task = create(&mut f.store, &f.config, slug, "review", shape);
        assert_eq!(
            refused_with(f.store.start_task(&f.config, task.id, Actor::Tick)),
            Refusal::NoFreeSlot { max: 1 },
            "{slug}"
        );
    }
}
