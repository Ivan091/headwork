//! `headwork review reopen` against a temporary `HEADWORK_HOME`.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    clippy::too_many_lines,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::{Command, Output};

use headwork::ops::dash_write::{Token, WriteHeaders, WritePath, Writes};
use headwork_core::review::{Instance, Level, NodeId, ReviewTrigger};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, NodeState, PermissionMode, ProjectName, Resolution,
    ReviewState, Severity, Slug, TaskRequest, TaskShape,
};
use headwork_store::{
    DecidedFinding, FindingBy, ItemReview, NewFinding, NewTask, PrSeen, Reopen, Store,
};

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
    home: tempfile::TempDir,
    review: i64,
    findings: Vec<i64>,
}

impl World {
    fn store(&self) -> Store {
        Store::open(&self.home.path().join("state.db")).unwrap()
    }

    fn reopen(&self, ids: &[i64], extra: &[&str]) -> Output {
        let mut args = vec!["review".to_owned(), "reopen".to_owned()];
        args.extend(ids.iter().map(ToString::to_string));
        let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
        args.extend_from_slice(extra);
        headwork(self.home.path(), &args)
    }

    fn state(&self) -> ReviewState {
        self.store().review(self.review).unwrap().unwrap().state
    }

    fn resolution(&self, finding: i64) -> Option<Resolution> {
        self.store().finding(finding).unwrap().unwrap().resolution
    }
}

fn world(merge: MergeMode, resolutions: &[Resolution], end: ReviewTrigger) -> World {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), fixture("config.toml")).unwrap();
    assert!(
        headwork(home.path(), &["board"]).status.success(),
        "creates the store"
    );
    let config = Config::parse(&fixture("config.toml"), "config.toml").unwrap();
    let mut store = Store::open(&home.path().join("state.db")).unwrap();
    let request = NewTask {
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
            merge,
        },
        brief_path: "briefs/me-sim-feature.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Lead,
    };
    let task = store
        .create_task(&config, &request, Actor::Orchestrator)
        .unwrap();
    let review = store
        .request_review(task.id, "code", Level::Strict, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(task.id), "base", "head1", Actor::Tick)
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
    match end {
        ReviewTrigger::Resolve => {
            store
                .move_review(
                    review.id,
                    ReviewTrigger::Resolve,
                    true,
                    false,
                    Actor::Worker,
                )
                .unwrap();
        }
        ReviewTrigger::Finish => {
            store
                .move_review(review.id, ReviewTrigger::Finish, true, false, Actor::Worker)
                .unwrap();
        }
        ReviewTrigger::Cancel => {
            store
                .move_review(
                    review.id,
                    ReviewTrigger::Cancel,
                    false,
                    false,
                    Actor::Worker,
                )
                .unwrap();
        }
        ReviewTrigger::Start
        | ReviewTrigger::Deliver
        | ReviewTrigger::Verdict
        | ReviewTrigger::Answer
        | ReviewTrigger::Fail
        | ReviewTrigger::Reopen => {}
    }
    World {
        home,
        review: review.id,
        findings,
    }
}

fn merged_pr(world: &World) {
    let mut store = world.store();
    let task = store.reviews_of_first_task();
    store
        .record_pr(
            task,
            &PrSeen {
                repo: "Ivan091/me-sim",
                number: 5,
                url: "https://github.com/Ivan091/me-sim/pull/5",
                state: "merged",
            },
            Actor::Tick,
        )
        .unwrap();
}

trait FirstTask {
    fn reviews_of_first_task(&self) -> headwork_store::TaskId;
}

impl FirstTask for Store {
    fn reviews_of_first_task(&self) -> headwork_store::TaskId {
        self.review(1).unwrap().unwrap().task_id
    }
}

#[test]
fn a_kept_finding_of_an_open_review_is_dropped_and_the_review_moves_on() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept, Resolution::ReviewerKept],
        ReviewTrigger::Start,
    );
    assert_eq!(w.state(), ReviewState::Delivered);
    let output = w.reopen(&w.findings[..1], &["--note", "not worth it"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserDropped));
    assert_eq!(w.state(), ReviewState::Delivered, "one finding still waits");
    let output = w.reopen(&w.findings[1..], &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        w.state(),
        ReviewState::Rechecking,
        "nothing waits on the lead"
    );
    let events = w.store().review_finding_events(w.review).unwrap();
    let last = events
        .iter()
        .rfind(|event| event.finding == w.findings[0])
        .unwrap();
    assert_eq!(
        (last.to.as_str(), last.by.as_str(), last.note.as_deref()),
        ("user-dropped", "user", Some("not worth it"))
    );
}

#[test]
fn an_accepted_dispute_of_an_open_review_is_kept_and_goes_back_to_the_lead() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::DisputeAccepted, Resolution::CitedAccepted],
        ReviewTrigger::Resolve,
    );
    assert_eq!(w.state(), ReviewState::Rechecking);
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserKept));
    assert_eq!(w.resolution(w.findings[1]), Some(Resolution::UserKept));
    assert_eq!(w.state(), ReviewState::Delivered, "the lead must fix them");
}

#[test]
fn a_done_review_with_an_unmerged_pull_request_goes_back_to_delivered() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::CitedAccepted],
        ReviewTrigger::Finish,
    );
    assert_eq!(w.state(), ReviewState::Done);
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("the lead must resolve it"),
        "{}",
        stdout(&output)
    );
    assert_eq!(w.state(), ReviewState::Delivered);
    let review = w.store().review(w.review).unwrap().unwrap();
    assert_eq!(review.finished_at, None, "finish records it again later");
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserKept));
}

#[test]
fn a_merged_pull_request_or_a_merge_in_flight_files_a_backlog_item_instead() {
    for merge in [MergeMode::Ask, MergeMode::Auto] {
        let w = world(merge, &[Resolution::CitedAccepted], ReviewTrigger::Finish);
        if merge == MergeMode::Ask {
            merged_pr(&w);
        }
        let output = w.reopen(&w.findings, &[]);
        assert!(output.status.success(), "{}", stderr(&output));
        assert!(
            stdout(&output).contains("backlog item #"),
            "{}",
            stdout(&output)
        );
        assert_eq!(w.state(), ReviewState::Done, "the review stays finished");
        assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserKept));
        let list = headwork(w.home.path(), &["backlog", "list", "--json"]);
        assert!(
            stdout(&list).contains("Fix review finding"),
            "{}",
            stdout(&list)
        );
    }
}

#[test]
fn reopen_refuses_what_is_not_decided_without_the_user() {
    let w = world(
        MergeMode::Ask,
        &[
            Resolution::Open,
            Resolution::FixAccepted,
            Resolution::UserDropped,
            Resolution::Disputed,
        ],
        ReviewTrigger::Start,
    );
    for (finding, reason) in [
        (w.findings[0], "nothing to reopen"),
        (w.findings[1], "already fixed"),
        (w.findings[2], "already dropped"),
        (w.findings[3], "waits on a verdict"),
        (999, "no finding 999"),
    ] {
        let output = w.reopen(&[finding], &[]);
        assert!(!output.status.success(), "finding {finding}");
        assert!(stderr(&output).contains(reason), "{}", stderr(&output));
    }
    let output = w.reopen(&[w.findings[1], w.findings[0]], &[]);
    assert!(!output.status.success(), "one refusal refuses all");
}

#[test]
fn dropping_a_kept_finding_of_a_finished_review_is_refused() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept],
        ReviewTrigger::Cancel,
    );
    assert_eq!(w.state(), ReviewState::Cancelled);
    let output = w.reopen(&w.findings, &[]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("needs an open review"),
        "{}",
        stderr(&output)
    );
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::ReviewerKept));
}

#[test]
fn a_reopened_finding_leaves_the_decided_for_you_list() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept],
        ReviewTrigger::Start,
    );
    let store = w.store();
    let task = store.reviews_of_first_task();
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
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.store().digest_decided(24).unwrap().len(), 0);
}

#[test]
fn the_dashboard_route_reopens_a_finding_like_the_cli_and_refuses_what_the_op_refuses() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept, Resolution::Fixed],
        ReviewTrigger::Deliver,
    );
    let token = Token::random();
    let hex = token.hex();
    let writes = Writes::new(token, w.home.path().to_path_buf());
    let headers = WriteHeaders {
        origin: Some("http://127.0.0.1:8740"),
        fetch_site: Some("same-origin"),
        content_type: Some("application/json"),
        token: Some(&hex),
    };
    let post =
        |id: i64, body: &[u8]| writes.answer(WritePath::ReopenFinding { id }, &headers, 8740, body);

    assert_eq!(
        headwork::ops::review_reopen::check(&w.store(), w.findings[0]).unwrap(),
        Resolution::UserDropped,
        "the page's check names the move"
    );
    assert!(
        headwork::ops::review_reopen::check(&w.store(), w.findings[1]).is_err(),
        "a fixed finding is not offered"
    );

    let refused = post(w.findings[1], b"{}");
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(
        refused.body["error"]
            .as_str()
            .unwrap()
            .contains("already fixed"),
        "{}",
        refused.body
    );
    let missing = post(9999, b"{}");
    assert_eq!(missing.status, 409, "{}", missing.body);
    assert!(
        missing.body["error"]
            .as_str()
            .unwrap()
            .contains("no finding 9999"),
        "{}",
        missing.body
    );
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::ReviewerKept));

    let ok = post(w.findings[0], br#"{"note":"not a problem"}"#);
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(ok.body[0]["finding"], w.findings[0]);
    assert_eq!(ok.body[0]["to"], "user-dropped");
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserDropped));
    let events = w
        .store()
        .events(headwork_store::EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.data["action"] == "reopen-finding"),
        "the write is logged"
    );
}

fn review_of(findings: &[i64], store: &Store) -> ItemReview {
    ItemReview {
        id: 1,
        task: "me-sim-feature".to_owned(),
        part: None,
        flow: "code".to_owned(),
        level: 2,
        round: 1,
        state: "delivered".to_owned(),
        requested_at: String::new(),
        finished_at: None,
        outcome: None,
        summary: String::new(),
        findings: std::collections::BTreeMap::new(),
        findings_total: 0,
        decided: findings
            .iter()
            .map(|id| DecidedFinding {
                finding: *id,
                resolution: store
                    .finding(*id)
                    .unwrap()
                    .unwrap()
                    .resolution
                    .unwrap()
                    .as_str()
                    .to_owned(),
                summary: String::new(),
                note: None,
                citation: None,
                reopen: None,
            })
            .collect(),
    }
}

#[test]
fn annotate_names_the_move_or_the_refusal_of_each_decided_finding() {
    let w = world(
        MergeMode::Ask,
        &[
            Resolution::ReviewerKept,
            Resolution::DisputeAccepted,
            Resolution::UserDropped,
        ],
        ReviewTrigger::Deliver,
    );
    let store = w.store();
    let mut reviews = vec![review_of(&w.findings, &store)];
    headwork::ops::review_reopen::annotate(&store, &mut reviews).unwrap();
    let moves: Vec<_> = reviews[0]
        .decided
        .iter()
        .map(|decided| decided.reopen.clone().unwrap())
        .collect();
    assert_eq!(
        moves[0],
        Reopen::To("user-dropped".to_owned()),
        "kept is dropped"
    );
    assert_eq!(
        moves[1],
        Reopen::To("user-kept".to_owned()),
        "accepted is kept"
    );
    let Reopen::Refused(why) = &moves[2] else {
        unreachable!("a dropped finding offers a move: {:?}", moves[2]);
    };
    assert!(why.contains("already dropped"), "{why}");
}

#[test]
fn the_dashboard_route_reopens_an_accepted_finding_of_a_done_review_through_the_backlog() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::CitedAccepted],
        ReviewTrigger::Finish,
    );
    merged_pr(&w);
    let token = Token::random();
    let hex = token.hex();
    let writes = Writes::new(token, w.home.path().to_path_buf());
    let headers = WriteHeaders {
        origin: None,
        fetch_site: None,
        content_type: Some("application/json"),
        token: Some(&hex),
    };
    let answer = writes.answer(
        WritePath::ReopenFinding { id: w.findings[0] },
        &headers,
        8740,
        b"{}".as_slice(),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.body[0]["to"], "user-kept");
    assert_eq!(answer.body[0]["route"], "backlog");
    assert!(answer.body[0]["backlog_item"].is_i64(), "{}", answer.body);
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserKept));
}
