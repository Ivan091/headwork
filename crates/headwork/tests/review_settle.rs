//! `headwork review drop` and `headwork review end` against a temporary `HEADWORK_HOME`.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::process::{Command, Output};

use headwork_core::review::{Instance, Level, NodeId, ReviewTrigger};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, NodeState, PermissionMode, ProjectName, Resolution,
    ReviewState, Severity, Slug, TaskRequest, TaskShape,
};
use headwork_store::{FindingBy, NewFinding, NewTask, Store, TaskId};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn headwork(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .env_remove(headwork_adapters::runtime::ENV_ROLE)
        .env_remove(headwork_adapters::runtime::ENV_SESSION)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

struct World {
    review: i64,
    findings: Vec<i64>,
    lead: TaskId,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    home: common::TestDir,
}

impl World {
    fn store(&self) -> Store {
        Store::open(&self.home.path().join("state.db")).unwrap()
    }

    fn state(&self) -> ReviewState {
        self.store().review(self.review).unwrap().unwrap().state
    }

    fn resolution(&self, finding: i64) -> Option<Resolution> {
        self.store().finding(finding).unwrap().unwrap().resolution
    }
}

fn add_review(
    store: &mut Store,
    task: TaskId,
    part: TaskId,
    resolutions: &[Resolution],
) -> (i64, Vec<i64>) {
    let review = store
        .request_review(task, "code", Level::Strict, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(part), "base", "head1", Actor::Tick)
        .unwrap();
    store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    let review = store.review(review.id).unwrap().unwrap();
    let instance = Instance {
        node: NodeId::new("correctness").unwrap(),
        item: 0,
    };
    let texts: Vec<String> = (0..resolutions.len())
        .map(|n| format!("race number {n}"))
        .collect();
    let new: Vec<NewFinding<'_>> = texts
        .iter()
        .map(|text| NewFinding {
            file: Some("src/lib.rs"),
            line: Some(7),
            severity: Severity::Important,
            summary: text,
            scenario: "two writers",
        })
        .collect();
    let findings = store
        .finish_review_node(
            &review,
            &instance,
            NodeState::Done,
            &new,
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
    for (id, resolution) in findings.iter().zip(resolutions) {
        store
            .resolve_finding(
                *id,
                Resolution::Open,
                None,
                false,
                FindingBy::Reviewer,
                Actor::Hook,
            )
            .unwrap();
        store
            .resolve_finding(
                *id,
                *resolution,
                Some("lead said so"),
                false,
                FindingBy::Reviewer,
                Actor::Hook,
            )
            .unwrap();
    }
    (review.id, findings)
}

fn world(resolutions: &[Resolution]) -> World {
    let home = common::tempdir();
    std::fs::write(home.path().join("config.toml"), fixture("config.toml")).unwrap();
    assert!(
        headwork(home.path(), &["board"]).status.success(),
        "creates the store"
    );
    let config = Config::parse_tuned(&fixture("config.toml"), "config.toml").unwrap();
    let mut store = Store::open(&home.path().join("state.db")).unwrap();
    let request = NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: Slug::new("feature").unwrap(),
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
        brief_path: "briefs/me-sim-feature.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Lead,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let task = store.create_task(&config, &request, Actor::User).unwrap();
    let part_request = NewTask {
        loop_spec: None,
        request: TaskRequest {
            slug: Slug::new("feature-review").unwrap(),
            ..request.request.clone()
        },
        brief_path: "briefs/me-sim-feature-review.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Part { parent: task.id },
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let part = store
        .create_task(&config, &part_request, Actor::User)
        .unwrap();
    let (review, findings) = add_review(&mut store, task.id, part.id, resolutions);
    World {
        home,
        review,
        findings,
        lead: task.id,
    }
}

impl World {
    fn run(&self, args: &[&str]) -> Output {
        headwork(self.home.path(), args)
    }
}

#[test]
fn the_user_drops_a_reviewer_kept_finding_and_the_review_moves_on() {
    let w = world(&[Resolution::ReviewerKept]);
    let id = w.findings[0].to_string();
    let output = w.run(&["review", "drop", &id, "--note", "not worth a round"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserDropped));
    assert_eq!(w.state(), ReviewState::Rechecking);
    let events = w.store().review_finding_events(w.review).unwrap();
    let last = events.last().unwrap();
    assert_eq!(
        (last.to.as_str(), last.by.as_str(), last.note.as_deref()),
        ("user-dropped", "user", Some("not worth a round"))
    );
    let again = w.run(&["review", "drop", &id, "--note", "again"]);
    assert!(!again.status.success(), "{}", stdout(&again));
}

#[test]
fn a_worker_cannot_drop_or_end() {
    let w = world(&[Resolution::ReviewerKept]);
    let id = w.findings[0].to_string();
    let review = w.review.to_string();
    for args in [
        ["review", "drop", id.as_str(), "--note", "n"],
        ["review", "end", review.as_str(), "--note", "n"],
    ] {
        let refused = Command::new(env!("CARGO_BIN_EXE_headwork"))
            .args(args)
            .env("HEADWORK_HOME", w.home.path())
            .env("HEADWORK_ROLE", "orchestrator")
            .env("HEADWORK_SESSION", "no-such-session")
            .output()
            .unwrap();
        assert!(!refused.status.success(), "{}", stdout(&refused));
    }
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::ReviewerKept));
    assert_eq!(w.state(), ReviewState::Delivered);
}

#[test]
fn ending_a_review_with_open_findings_drops_them_and_finishes_it() {
    let w = world(&[
        Resolution::ReviewerKept,
        Resolution::Open,
        Resolution::FixAccepted,
    ]);
    let review = w.review.to_string();
    let output = w.run(&["review", "end", &review, "--note", "stuck", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value["to"], "done", "{value}");
    assert_eq!(value["dropped"].as_array().unwrap().len(), 2, "{value}");
    assert_eq!(w.state(), ReviewState::Done);
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserDropped));
    assert_eq!(w.resolution(w.findings[1]), Some(Resolution::UserDropped));
    assert_eq!(w.resolution(w.findings[2]), Some(Resolution::FixAccepted));
    assert!(w.store().open_review(w.lead).unwrap().is_none());
    let again = w.run(&["review", "end", &review, "--note", "again"]);
    assert!(!again.status.success(), "{}", stdout(&again));
    let dropped = w.findings[0].to_string();
    let refused = w.run(&["review", "drop", &dropped, "--note", "late"]);
    assert!(!refused.status.success(), "{}", stdout(&refused));
    let error = stderr(&refused);
    assert!(error.contains("can no longer be dropped"), "{error}");
    assert!(!error.contains("review reopen"), "{error}");
}

#[test]
fn a_dropped_finding_leaves_the_decided_for_you_list() {
    let w = world(&[Resolution::ReviewerKept]);
    let store = w.store();
    let task = w.lead;
    store
        .append_event(
            Actor::Tick,
            Some(task),
            None,
            headwork_store::EVENT_REVIEW_UNSETTLED,
            &serde_json::json!({
                "review": w.review, "lead": "me-sim-feature", "finding": w.findings[0], "summary": "race number 0",
                "fallback": "keep", "waited_min": 0, "by": "reviewer", "citation": null,
            }),
        )
        .unwrap();
    assert_eq!(store.digest_decided(24).unwrap().len(), 1);
    drop(store);
    let id = w.findings[0].to_string();
    let output = w.run(&["review", "drop", &id, "--note", "skip"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.store().digest_decided(24).unwrap().len(), 0);
}

#[test]
fn dropping_the_last_finding_awaiting_a_verdict_hands_the_review_back_to_the_lead() {
    let w = world(&[Resolution::Fixed, Resolution::Disputed]);
    let mut store = w.store();
    store
        .move_review(w.review, ReviewTrigger::Resolve, true, false, Actor::Worker)
        .unwrap();
    store
        .resolve_finding(
            w.findings[0],
            Resolution::FixRejected,
            Some("still racy"),
            false,
            FindingBy::Reviewer,
            Actor::Hook,
        )
        .unwrap();
    drop(store);
    assert_eq!(w.state(), ReviewState::Rechecking);
    let id = w.findings[1].to_string();
    let output = w.run(&["review", "drop", &id, "--note", "not an issue"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.state(), ReviewState::Delivered);
}
