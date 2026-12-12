//! `headwork review reopen` against a temporary `HEADWORK_HOME`.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    clippy::too_many_lines,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::process::{Command, Output};

use headwork::ops::actions::WritePath;
use headwork::ops::dash_write::{Token, WriteHeaders, Writes};
use headwork_core::review::{Instance, Level, NodeId, ReviewTrigger};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, NodeState, PermissionMode, ProjectName, Resolution,
    ReviewState, Severity, Slug, TaskRequest, TaskShape,
};
use headwork_store::{
    DecidedFinding, FindingBy, ItemReview, NewFinding, NewTask, PrSeen, Reopen, Store, TaskId,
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
    review: i64,
    findings: Vec<i64>,
    lead: TaskId,
    part: TaskId,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    home: common::TestDir,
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

fn add_review(
    store: &mut Store,
    task: TaskId,
    part: TaskId,
    resolutions: &[Resolution],
    end: ReviewTrigger,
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
    (review.id, findings)
}

fn world(merge: MergeMode, resolutions: &[Resolution], end: ReviewTrigger) -> World {
    let home = common::tempdir();
    std::fs::write(home.path().join("config.toml"), fixture("config.toml")).unwrap();
    assert!(
        headwork(home.path(), &["board"]).status.success(),
        "creates the store"
    );
    let config = Config::parse_tuned(&fixture("config.toml"), "config.toml").unwrap();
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
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let task = store.create_task(&config, &request, Actor::User).unwrap();
    let part_request = NewTask {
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
    let (review, findings) = add_review(&mut store, task.id, part.id, resolutions, end);
    World {
        home,
        review,
        findings,
        lead: task.id,
        part: part.id,
    }
}

fn merged_pr(world: &World) {
    let mut store = world.store();
    store
        .record_pr(
            world.lead,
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
            Resolution::Fixed,
            Resolution::Disputed,
        ],
        ReviewTrigger::Start,
    );
    for (finding, reason) in [
        (w.findings[0], "nothing to reopen"),
        (w.findings[1], "already fixed"),
        (w.findings[2], "already fixed"),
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
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.store().digest_decided(24).unwrap().len(), 0);
}

fn set_state(world: &World, task: TaskId, state: &str) {
    let conn = rusqlite::Connection::open(world.home.path().join("state.db")).unwrap();
    conn.execute(
        "UPDATE tasks SET state = ?2 WHERE id = ?1",
        rusqlite::params![task.0, state],
    )
    .unwrap();
}

fn backlog_text(world: &World) -> String {
    stdout(&headwork(world.home.path(), &["backlog", "list", "--json"]))
}

#[test]
fn a_repeated_finding_id_is_reopened_once() {
    let w = world(
        MergeMode::Auto,
        &[Resolution::CitedAccepted, Resolution::DisputeAccepted],
        ReviewTrigger::Finish,
    );
    let (a, b) = (w.findings[0], w.findings[1]);
    let output = w.reopen(&[b, a, b, a], &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        backlog_text(&w)
            .matches("\"text\": \"Fix review finding")
            .count(),
        2,
        "one item per finding"
    );
}

#[test]
fn a_worker_cannot_reopen_and_json_lists_the_route() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::CitedAccepted],
        ReviewTrigger::Finish,
    );
    let id = w.findings[0].to_string();
    let refused = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(["review", "reopen", &id])
        .env("HEADWORK_HOME", w.home.path())
        .env("HEADWORK_ROLE", "orchestrator")
        .env("HEADWORK_SESSION", "no-such-session")
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{}", stdout(&refused));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::CitedAccepted));
    let output = w.reopen(&w.findings, &["--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value[0]["route"], "review-reopened", "{value}");
    assert_eq!(value[0]["to"], "user-kept", "{value}");
}

#[test]
fn a_lead_that_is_over_or_a_reviewer_that_is_gone_sends_the_finding_to_the_backlog() {
    for state in ["closing", "closed", "dropped", "merged", "failed"] {
        let w = world(
            MergeMode::Ask,
            &[Resolution::CitedAccepted],
            ReviewTrigger::Finish,
        );
        set_state(&w, w.lead, state);
        let output = w.reopen(&w.findings, &[]);
        assert!(output.status.success(), "{state}: {}", stderr(&output));
        assert!(
            stdout(&output).contains("backlog item #"),
            "{state}: {}",
            stdout(&output)
        );
        assert_eq!(w.state(), ReviewState::Done, "{state}");
    }
    let w = world(
        MergeMode::Ask,
        &[Resolution::CitedAccepted],
        ReviewTrigger::Finish,
    );
    set_state(&w, w.part, "closed");
    let output = w.reopen(&w.findings, &[]);
    assert!(
        stdout(&output).contains("backlog item #"),
        "{}",
        stdout(&output)
    );
    assert_eq!(
        w.state(),
        ReviewState::Done,
        "no reviewer to re-check the fix"
    );
}

fn answer(world: &World, text: &str) {
    world
        .store()
        .append_event(
            Actor::User,
            Some(world.lead),
            None,
            "ask-answered",
            &serde_json::json!({ "ask": 1, "answer": text }),
        )
        .unwrap();
}

#[test]
fn a_merge_the_user_approved_after_the_review_finished_holds_the_review_closed() {
    for (text, reopened) in [
        ("Merge it", false),
        ("Good, merge (Recommended)", false),
        ("Drop it", true),
    ] {
        let w = world(
            MergeMode::Ask,
            &[Resolution::CitedAccepted],
            ReviewTrigger::Finish,
        );
        answer(&w, text);
        let output = w.reopen(&w.findings, &[]);
        assert!(output.status.success(), "{text}: {}", stderr(&output));
        let state = if reopened {
            ReviewState::Delivered
        } else {
            ReviewState::Done
        };
        assert_eq!(w.state(), state, "{text}");
    }
}

#[test]
fn two_finished_reviews_of_one_lead_do_not_both_reopen() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::CitedAccepted],
        ReviewTrigger::Finish,
    );
    let second = {
        let mut store = w.store();
        add_review(
            &mut store,
            w.lead,
            w.part,
            &[Resolution::CitedAccepted],
            ReviewTrigger::Finish,
        )
    };
    let output = w.reopen(&[w.findings[0], second.1[0]], &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let store = w.store();
    let open = [w.review, second.0]
        .iter()
        .filter(|id| store.review(**id).unwrap().unwrap().state.is_open())
        .count();
    assert_eq!(open, 1, "the lead holds one open review");
    assert_eq!(
        backlog_text(&w)
            .matches("\"text\": \"Fix review finding")
            .count(),
        1,
        "the other finding goes to the backlog"
    );
}

fn backlog_rows(world: &World) -> Vec<(i64, String, Option<String>)> {
    let conn = rusqlite::Connection::open(world.home.path().join("state.db")).unwrap();
    let mut statement = conn
        .prepare("SELECT id, text, notes FROM backlog_items ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn the_backlog_item_carries_the_finding_the_accepted_note_and_the_leads_dispute() {
    let w = world(
        MergeMode::Auto,
        &[Resolution::CitedAccepted],
        ReviewTrigger::Start,
    );
    let finding = w.findings[0];
    w.store()
        .resolve_finding(
            finding,
            Resolution::Disputed,
            Some("the brief says single writer"),
            false,
            FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
    w.store()
        .resolve_finding(
            finding,
            Resolution::CitedAccepted,
            Some("single writer (brief.md:4)"),
            false,
            FindingBy::Reviewer,
            Actor::Hook,
        )
        .unwrap();
    w.store()
        .move_review(w.review, ReviewTrigger::Resolve, true, false, Actor::Worker)
        .unwrap();
    w.store()
        .move_review(w.review, ReviewTrigger::Finish, true, false, Actor::Worker)
        .unwrap();
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let rows = backlog_rows(&w);
    let (_, text, notes) = rows.last().unwrap();
    assert_eq!(
        text,
        &format!(
            "Fix review finding {finding} of review {}: race number 0",
            w.review
        )
    );
    let notes = notes.clone().unwrap();
    for expected in [
        "(important, src/lib.rs:7): two writers",
        "Accepted with: single writer (brief.md:4)",
        "dispute: the brief says single writer",
    ] {
        assert!(notes.contains(expected), "`{expected}` missing: {notes}");
    }
}

#[test]
fn a_refused_link_to_the_reviewed_item_files_the_item_unlinked_with_a_note() {
    let w = world(
        MergeMode::Auto,
        &[Resolution::CitedAccepted],
        ReviewTrigger::Finish,
    );
    let added = headwork(
        w.home.path(),
        &["backlog", "add", "me-sim", "The reviewed thing"],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let reviewed = backlog_rows(&w)[0].0;
    let conn = rusqlite::Connection::open(w.home.path().join("state.db")).unwrap();
    conn.execute(
        "UPDATE backlog_items SET task_id = ?1, status = 'cancelled' WHERE id = ?2",
        rusqlite::params![w.lead.0, reviewed],
    )
    .unwrap();
    drop(conn);
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    let rows = backlog_rows(&w);
    let (_, text, notes) = rows.last().unwrap();
    assert!(text.starts_with("Fix review finding"), "{text}");
    let notes = notes.clone().unwrap();
    assert!(
        notes.contains(&format!("Reviewed item: #{reviewed}")),
        "{notes}"
    );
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
        despite_pause: false,
        origin: Some("http://127.0.0.1:8740"),
        fetch_site: Some("same-origin"),
        content_type: Some("application/json"),
        token: Some(&hex),
        tailnet: None,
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
    assert_eq!(
        moves[2],
        Reopen::To("user-kept".to_owned()),
        "dropped by the user can be reopened"
    );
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
        despite_pause: false,
        origin: None,
        fetch_site: None,
        content_type: Some("application/json"),
        token: Some(&hex),
        tailnet: None,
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

impl World {
    fn run(&self, args: &[&str]) -> Output {
        headwork(self.home.path(), args)
    }
}

#[test]
fn the_user_drops_a_reviewer_kept_finding_and_the_review_moves_on() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept],
        ReviewTrigger::Start,
    );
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
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept],
        ReviewTrigger::Start,
    );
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
    let w = world(
        MergeMode::Ask,
        &[
            Resolution::ReviewerKept,
            Resolution::Open,
            Resolution::FixAccepted,
        ],
        ReviewTrigger::Start,
    );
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
}

#[test]
fn a_dropped_finding_can_be_reopened_while_the_review_is_open() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept, Resolution::ReviewerKept],
        ReviewTrigger::Start,
    );
    let first = w.findings[0].to_string();
    let output = w.run(&["review", "drop", &first, "--note", "skip"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserDropped));
    let again = w.reopen(&w.findings[..1], &[]);
    assert!(again.status.success(), "{}", stderr(&again));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserKept));
}

#[test]
fn reopening_after_the_last_drop_sends_the_review_back_to_the_lead_and_after_an_end_too() {
    let w = world(
        MergeMode::Ask,
        &[Resolution::ReviewerKept],
        ReviewTrigger::Start,
    );
    let id = w.findings[0].to_string();
    assert!(
        w.run(&["review", "drop", &id, "--note", "skip"])
            .status
            .success()
    );
    assert_eq!(w.state(), ReviewState::Rechecking);
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserKept));
    assert_eq!(w.state(), ReviewState::Delivered);
    let review = w.review.to_string();
    assert!(
        w.run(&["review", "end", &review, "--note", "stop"])
            .status
            .success()
    );
    assert_eq!(w.state(), ReviewState::Done);
    let output = w.reopen(&w.findings, &[]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(w.resolution(w.findings[0]), Some(Resolution::UserKept));
    assert_eq!(w.state(), ReviewState::Delivered);
}
