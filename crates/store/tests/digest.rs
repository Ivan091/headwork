//! What the "Needs you" digest reads: waiting asks, standing findings, pending notes, pull requests that wait, and the
//! daily push mark.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork_core::backlog::LoopSpec;
use headwork_core::lifecycle::SessionFacts;
use headwork_core::review::ReviewTrigger;
use headwork_core::stuck::StuckCause;
use headwork_core::{
    Actor, AskKind, Config, FindingId, PermissionMode, ProjectName, Role, Slug, TaskRequest,
    Trigger,
};
use headwork_store::{
    EVENT_DIGEST_PUSHED, NewAsk, NewSession, NewTask, PrSeen, Store, Task, TaskId,
};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    task_keeping(store, config, slug, false)
}

fn task_keeping(store: &mut Store, config: &Config, slug: &str, keep: bool) -> Task {
    new_task(
        store,
        config,
        slug,
        keep,
        None,
        headwork_core::TaskShape::Plain,
    )
}

fn new_task(
    store: &mut Store,
    config: &Config,
    slug: &str,
    keep: bool,
    loop_spec: Option<LoopSpec>,
    shape: headwork_core::TaskShape<TaskId>,
) -> Task {
    store
        .create_task(
            config,
            &NewTask {
                loop_spec,
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new(slug).unwrap(),
                    kind: "scene".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep,
                    close: headwork_core::CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: format!("briefs/me-sim-{slug}.md"),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
}

fn in_review(store: &mut Store, config: &Config, slug: &str) -> Task {
    let task = task(store, config, slug);
    to_review(store, &task)
}

fn to_review(store: &mut Store, task: &Task) -> Task {
    store.start_task(task.id, Actor::Tick).unwrap();
    for trigger in [
        Trigger::SessionStarted(SessionFacts {
            session_matches: true,
            launcher_alive: true,
        }),
        Trigger::ReviewOpened { repo_allowed: true },
    ] {
        store.transition(task.id, &trigger, Actor::Tick).unwrap();
    }
    store.task(task.id).unwrap()
}

fn open_pr(store: &mut Store, task: &Task, number: i64) {
    store
        .record_pr(
            task.id,
            &PrSeen {
                repo: "Ivan091/demo",
                number,
                url: &format!("https://example.test/demo/pull/{number}"),
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
}

fn session(store: &mut Store, id: &str, task: &Task) {
    store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: id.to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Hook,
        )
        .unwrap();
}

#[test]
fn asks_wait_with_their_task_and_age() {
    let (mut store, config) = store();
    let task = task(&mut store, &config, "one");
    for (task_id, question) in [(Some(task.id), "Merge it?"), (None, "Pick a plan")] {
        store
            .open_ask(
                &NewAsk {
                    task_id,
                    session_id: None,
                    kind: AskKind::Question,
                    question: question.to_owned(),
                    options: vec!["yes".to_owned()],
                    header: None,
                },
                Actor::Hook,
            )
            .unwrap();
    }
    let asks = store.digest_asks().unwrap();
    assert_eq!(asks.len(), 2, "both wait");
    let named: Vec<Option<&str>> = asks.iter().map(|ask| ask.task.as_deref()).collect();
    assert_eq!(named, [Some("me-sim-one"), None], "task names");
    assert!(asks.iter().all(|ask| ask.waiting_s < 60), "just asked");
}

#[test]
fn findings_split_into_standing_ones_and_pending_notes() {
    let (mut store, config) = store();
    let task = task(&mut store, &config, "one");
    store
        .raise_finding(
            "stuck:1",
            FindingId::Stuck,
            Some(task.id),
            &serde_json::json!({}),
            Actor::Tick,
        )
        .unwrap();
    store
        .raise_finding(
            "migration-pending:demo/2026-11-26-x",
            FindingId::MigrationPending,
            None,
            &serde_json::json!({ "note": "demo/2026-11-26-x", "title": "Set a key" }),
            Actor::Tick,
        )
        .unwrap();
    let findings = store.digest_findings().unwrap();
    assert_eq!(findings.len(), 1, "notes are not findings here");
    let finding = findings.first().unwrap();
    assert_eq!(
        (finding.kind.as_str(), finding.task.as_deref()),
        ("stuck", Some("me-sim-one")),
        "kind and task"
    );
    let notes = store.digest_notes().unwrap();
    assert_eq!(notes.len(), 1, "one note");
    let note = notes.first().unwrap();
    assert_eq!(
        (note.address.as_str(), note.title.as_str()),
        ("demo/2026-11-26-x", "Set a key"),
        "address and title"
    );
}

#[test]
fn a_pull_request_waits_once_its_session_ended_and_not_while_it_works() {
    let (mut store, config) = store();
    let waiting = in_review(&mut store, &config, "ended");
    open_pr(&mut store, &waiting, 1);
    open_pr(&mut store, &waiting, 2);
    let working = in_review(&mut store, &config, "working");
    open_pr(&mut store, &working, 3);
    session(&mut store, "s-ended", &waiting);
    session(&mut store, "s-working", &working);
    store.session_ended("s-ended", Some(0)).unwrap();
    let prs = store.digest_prs().unwrap();
    assert_eq!(prs.len(), 1, "only the ended session's task");
    let pr = prs.first().unwrap();
    assert_eq!(pr.task, "me-sim-ended", "the task");
    assert_eq!(pr.urls.len(), 2, "both pull requests");

    store
        .set_session_waiting("s-working", true, Actor::Tick)
        .unwrap();
    assert_eq!(
        store.digest_prs().unwrap().len(),
        2,
        "a session marked waiting on the user counts"
    );
}

#[test]
fn the_daily_push_is_due_from_its_hour_until_one_is_logged_today() {
    let (store, _) = store();
    assert!(store.digest_push_due(0).unwrap(), "hour 0 has passed");
    assert!(
        !store.digest_push_due(24).unwrap(),
        "an hour that never comes"
    );
    store
        .append_event(
            Actor::Tick,
            None,
            None,
            EVENT_DIGEST_PUSHED,
            &serde_json::json!({}),
        )
        .unwrap();
    assert!(!store.digest_push_due(0).unwrap(), "already pushed today");
}

#[test]
fn closed_for_you_lists_auto_closes_with_their_urls_and_survives_bad_data() {
    let (mut store, config) = store();
    let one = task(&mut store, &config, "one");
    let two = task(&mut store, &config, "two");
    let three = task(&mut store, &config, "three");
    let log = |task: &Task, data: &str| {
        let value: serde_json::Value =
            serde_json::from_str(data).unwrap_or(serde_json::Value::Null);
        store
            .append_event(
                Actor::Tick,
                Some(task.id),
                None,
                headwork_store::EVENT_AUTO_CLOSED,
                &value,
            )
            .unwrap();
    };
    log(
        &one,
        r#"{"prs":["https://example.test/pull/1","https://example.test/pull/2"]}"#,
    );
    log(&two, "{}");
    log(&three, "null");
    let closed = store.digest_closed().unwrap();
    assert_eq!(closed.len(), 3, "one row per close: {closed:?}");
    assert_eq!(closed[0].urls.len(), 2, "the urls");
    assert_eq!(
        closed.iter().map(|c| c.task.as_str()).collect::<Vec<_>>(),
        ["me-sim-one", "me-sim-two", "me-sim-three"],
        "oldest first"
    );
    assert!(closed[0].seq < closed[1].seq, "the event ids order them");
    assert!(closed[1].urls.is_empty(), "a missing prs field");
    assert!(closed[2].urls.is_empty(), "a null payload");
}

#[test]
fn merged_for_you_lists_the_merges_of_auto_tasks_only_grouped_in_event_order() {
    let (mut store, config) = store();
    let auto = task(&mut store, &config, "auto");
    let ask = task(&mut store, &config, "ask");
    store
        .set_task_merge(
            auto.id,
            headwork_core::MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let mut see = |task: &Task, number: i64, url: &str, state: &str| {
        store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "Ivan091/me-sim",
                    number,
                    url,
                    state,
                },
                Actor::Tick,
            )
            .unwrap();
    };
    see(&auto, 1, "https://example.test/pull/1", "open");
    see(&auto, 2, "https://example.test/pull/2", "open");
    see(&auto, 2, "https://example.test/pull/2", "merged");
    see(&auto, 1, "https://example.test/pull/1", "merged");
    see(&auto, 3, "https://example.test/pull/3", "closed");
    see(&ask, 4, "https://example.test/pull/4", "merged");
    let merged = store.digest_merged().unwrap();
    assert_eq!(merged.len(), 1, "{merged:?}");
    assert_eq!(merged[0].task, "me-sim-auto");
    assert_eq!(
        merged[0].urls,
        ["https://example.test/pull/2", "https://example.test/pull/1"],
        "event order, merged only"
    );
}

#[test]
fn merged_for_you_leaves_out_a_standing_session_that_closed_or_merged() {
    let (mut store, config) = store();
    let plain = task(&mut store, &config, "plain");
    let standing = task_keeping(&mut store, &config, "standing", true);
    for (number, task) in (1..).zip([&plain, &standing]) {
        store
            .append_event(
                Actor::Tick,
                Some(task.id),
                None,
                headwork_store::EVENT_AUTO_CLOSED,
                &serde_json::json!({ "prs": [] }),
            )
            .unwrap();
        store
            .set_task_merge(
                task.id,
                headwork_core::MergeMode::Auto,
                headwork_core::DecidedBy::User,
                Actor::User,
            )
            .unwrap();
        let url = format!("https://example.test/pull/{number}");
        for state in ["open", "merged"] {
            store
                .record_pr(
                    task.id,
                    &PrSeen {
                        repo: "Ivan091/me-sim",
                        number,
                        url: &url,
                        state,
                    },
                    Actor::Tick,
                )
                .unwrap();
        }
    }
    let closed: Vec<String> = store
        .digest_closed()
        .unwrap()
        .into_iter()
        .map(|fact| fact.task)
        .collect();
    assert_eq!(closed, ["me-sim-plain"], "closed");
    let merged: Vec<String> = store
        .digest_merged()
        .unwrap()
        .into_iter()
        .map(|fact| fact.task)
        .collect();
    assert_eq!(merged, ["me-sim-plain"], "merged");
}

#[test]
fn a_standing_session_lists_a_stall_only_when_it_needs_an_action() {
    let (mut store, config) = store();
    for (slug, cause) in [
        ("conflict", StuckCause::PrConflicting(1)),
        ("quiet", StuckCause::OwnJob),
    ] {
        let task = task_keeping(&mut store, &config, slug, true);
        store
            .raise_finding(
                &format!("stuck:{slug}"),
                FindingId::Stuck,
                Some(task.id),
                &serde_json::to_value(cause.verdict()).unwrap(),
                Actor::Tick,
            )
            .unwrap();
    }
    let listed: Vec<Option<String>> = store
        .digest_findings()
        .unwrap()
        .into_iter()
        .map(|finding| finding.task)
        .collect();
    assert_eq!(listed, [Some("me-sim-conflict".to_owned())]);
}

#[test]
fn merged_for_you_reads_the_mode_stored_at_merge_time_and_leaves_out_a_day_old_merge() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let config = {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap()
    };
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config).unwrap();
    let flipped_to_auto = task(&mut store, &config, "flipped-to-auto");
    let flipped_to_ask = task(&mut store, &config, "flipped-to-ask");
    let stale = task(&mut store, &config, "stale");
    let mut set = |task: &Task, mode: headwork_core::MergeMode| {
        store
            .set_task_merge(task.id, mode, headwork_core::DecidedBy::User, Actor::User)
            .unwrap();
    };
    set(&flipped_to_ask, headwork_core::MergeMode::Auto);
    set(&stale, headwork_core::MergeMode::Auto);
    let see = |store: &mut Store, task: &Task, url: &str| {
        store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "Ivan091/me-sim",
                    number: 1,
                    url,
                    state: "merged",
                },
                Actor::Tick,
            )
            .unwrap();
    };
    see(&mut store, &flipped_to_auto, "https://example.test/pull/1");
    see(&mut store, &flipped_to_ask, "https://example.test/pull/2");
    see(&mut store, &stale, "https://example.test/pull/3");
    store
        .set_task_merge(
            flipped_to_auto.id,
            headwork_core::MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    store
        .set_task_merge(
            flipped_to_ask.id,
            headwork_core::MergeMode::Ask,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-25 hours') WHERE task_id = ?1 AND type = 'pr-state'",
        [stale.id.0],
    )
    .unwrap();
    let merged = store.digest_merged().unwrap();
    assert_eq!(
        merged.iter().map(|m| m.task.as_str()).collect::<Vec<_>>(),
        ["me-sim-flipped-to-ask"],
        "auto when it merged and ask now is listed; ask when it merged and auto now, and a day-old merge, are not"
    );
}

#[test]
fn closed_for_you_leaves_out_a_close_older_than_a_day_and_keeps_an_orphan_event_out() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let config = {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        Config::parse(&std::fs::read_to_string(fixture).unwrap(), "config.toml").unwrap()
    };
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config).unwrap();
    let fresh = task(&mut store, &config, "fresh");
    let old = task(&mut store, &config, "old");
    for (id, urls) in [(Some(fresh.id), "[]"), (Some(old.id), "[]"), (None, "[]")] {
        store
            .append_event(
                Actor::Tick,
                id,
                None,
                headwork_store::EVENT_AUTO_CLOSED,
                &serde_json::json!({ "prs": serde_json::from_str::<serde_json::Value>(urls).unwrap() }),
            )
            .unwrap();
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-25 hours') WHERE task_id = ?1 AND type = 'auto-closed'",
        [old.id.0],
    )
    .unwrap();
    let closed = store.digest_closed().unwrap();
    assert_eq!(
        closed.iter().map(|c| c.task.as_str()).collect::<Vec<_>>(),
        ["me-sim-fresh"],
        "the day-old close and the task-less event are out"
    );
}

#[test]
fn a_stuck_finding_shows_its_cause_and_next_action_whether_or_not_it_can_act() {
    let (mut store, config) = store();
    let task = task(&mut store, &config, "one");
    for (key, acts) in [("stuck:a", true), ("stuck:b", false)] {
        let verdict = headwork_core::stuck::StuckVerdict {
            word: "w".to_owned(),
            cause: "ended its turn".to_owned(),
            next_action: "nudge it".to_owned(),
            acts,
            state: None,
            stall: None,
        };
        store
            .raise_finding(
                key,
                FindingId::Stuck,
                Some(task.id),
                &serde_json::to_value(&verdict).unwrap(),
                Actor::Tick,
            )
            .unwrap();
    }
    let findings = store.digest_findings().unwrap();
    assert_eq!(findings.len(), 2, "both are listed");
    assert!(
        findings
            .iter()
            .all(|finding| finding.why.as_deref() == Some("ended its turn; next: nudge it")),
        "{findings:?}"
    );
}

#[test]
fn refreshing_a_finding_detail_returns_the_old_one_only_when_it_changed() {
    let (mut store, config) = store();
    let task = task(&mut store, &config, "one");
    store
        .raise_finding(
            "stuck:a",
            FindingId::Stuck,
            Some(task.id),
            &serde_json::json!({ "n": 1 }),
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        store
            .refresh_finding_detail("stuck:a", &serde_json::json!({ "n": 1 }))
            .unwrap(),
        None,
        "same"
    );
    let old = store
        .refresh_finding_detail("stuck:a", &serde_json::json!({ "n": 2 }))
        .unwrap()
        .unwrap();
    assert_eq!(old, r#"{"n":1}"#, "changed");
    assert_eq!(
        store
            .refresh_finding_detail("stuck:none", &serde_json::json!({}))
            .unwrap(),
        None,
        "no such finding"
    );
}

#[test]
fn the_open_ask_of_a_task_counts_the_asks_of_its_review_part() {
    let (mut store, config) = store();
    let lead = task(&mut store, &config, "lead");
    let part = task(&mut store, &config, "part");
    let ask = |store: &mut Store, task: &Task, question: &str| {
        store
            .open_ask(
                &NewAsk {
                    task_id: Some(task.id),
                    session_id: None,
                    kind: AskKind::Question,
                    question: question.to_owned(),
                    options: vec!["yes".to_owned()],
                    header: None,
                },
                Actor::Hook,
            )
            .unwrap()
    };
    assert_eq!(store.open_ask_for_task(lead.id).unwrap(), None, "none yet");
    let review = store
        .request_review(
            lead.id,
            "code",
            headwork_core::review::Level::Standard,
            "",
            Actor::User,
        )
        .unwrap();
    store
        .set_review_target(review.id, Some(part.id), "base", "head", Actor::Tick)
        .unwrap();
    let on_part = ask(&mut store, &part, "On the part");
    let found = store.open_ask_for_task(lead.id).unwrap().unwrap();
    assert_eq!(found.0, on_part.0, "the part's ask");
    let own = ask(&mut store, &lead, "On the lead");
    let found = store.open_ask_for_task(lead.id).unwrap().unwrap();
    assert_eq!(found.0, on_part.0.min(own.0), "the oldest");
    store.answer_ask(on_part, "yes", Actor::User).unwrap();
    store.answer_ask(own, "yes", Actor::User).unwrap();
    assert_eq!(store.open_ask_for_task(lead.id).unwrap(), None, "answered");
}

#[test]
fn the_asks_of_an_ended_review_part_no_longer_count() {
    for trigger in [ReviewTrigger::Cancel, ReviewTrigger::Fail] {
        let (mut store, config) = store();
        let lead = task(&mut store, &config, "lead");
        let part = task(&mut store, &config, "part");
        let review = store
            .request_review(
                lead.id,
                "code",
                headwork_core::review::Level::Standard,
                "",
                Actor::User,
            )
            .unwrap();
        store
            .set_review_target(review.id, Some(part.id), "base", "head", Actor::Tick)
            .unwrap();
        store
            .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
            .unwrap();
        store
            .open_ask(
                &NewAsk {
                    task_id: Some(part.id),
                    session_id: None,
                    kind: AskKind::Question,
                    question: "On the part".to_owned(),
                    options: vec!["yes".to_owned()],
                    header: None,
                },
                Actor::Hook,
            )
            .unwrap();
        assert!(
            store.open_ask_for_task(lead.id).unwrap().is_some(),
            "{trigger:?}: counts while the review runs"
        );
        store
            .move_review(review.id, trigger, false, false, Actor::Tick)
            .unwrap();
        assert_eq!(
            store.open_ask_for_task(lead.id).unwrap(),
            None,
            "{trigger:?}: an ended review's part ask does not count"
        );
    }
}

#[test]
fn a_task_waits_on_its_dependency_until_that_merges() {
    let (mut store, config) = store();
    let first = task(&mut store, &config, "first");
    let mut second = task(&mut store, &config, "second");
    assert!(store.waiting_dependency(&second).unwrap().is_none(), "none");
    second.depends_on = Some(first.id);
    let waiting = store.waiting_dependency(&second).unwrap().unwrap();
    assert_eq!(waiting.id, first.id, "waits on the first");
}

#[test]
fn only_a_merge_choice_the_user_made_counts_as_the_users() {
    let (mut store, config) = store();
    let hooked = task(&mut store, &config, "hooked");
    let chosen = task(&mut store, &config, "chosen");
    let set = |store: &mut Store, id, actor| {
        store
            .set_task_merge(
                id,
                headwork_core::MergeMode::Ask,
                headwork_core::DecidedBy::User,
                actor,
            )
            .unwrap();
    };
    set(&mut store, hooked.id, Actor::Hook);
    set(&mut store, chosen.id, Actor::User);
    assert!(
        !store.merge_chosen_by_user(hooked.id).unwrap(),
        "a hook-logged event is not the user's"
    );
    assert!(
        store.merge_chosen_by_user(chosen.id).unwrap(),
        "a user-logged event is"
    );
}

#[test]
fn a_kept_loop_and_its_parts_merge_their_own_pull_requests_so_none_waits() {
    let (mut store, config) = store();
    let spec = LoopSpec::new("fewer spawns", None, None).unwrap();
    let lead = headwork_core::TaskShape::Lead;
    let kept = new_task(&mut store, &config, "loop", false, Some(spec.clone()), lead);
    let part = headwork_core::TaskShape::Part { parent: kept.id };
    let part = new_task(&mut store, &config, "loop-part", false, None, part);
    let released = new_task(&mut store, &config, "released", false, Some(spec), lead);
    store
        .clear_task_keep(released.id, "tab", Actor::User)
        .unwrap();
    for (number, task) in [(1, &kept), (2, &part), (3, &released)] {
        let task = to_review(&mut store, task);
        open_pr(&mut store, &task, number);
    }
    let plain = in_review(&mut store, &config, "plain");
    open_pr(&mut store, &plain, 4);
    let listed: Vec<String> = store
        .digest_prs()
        .unwrap()
        .into_iter()
        .map(|pr| pr.task)
        .collect();
    assert_eq!(listed, ["me-sim-released", "me-sim-plain"]);
}

#[test]
fn a_stalled_epic_child_finding_carries_its_item_and_reason() {
    let (mut store, _) = store();
    store
        .raise_finding(
            "epic-child-stalled:9:379",
            FindingId::EpicChildStalled,
            None,
            &serde_json::json!({ "item": 379, "epic": 9, "reason": "kind" }),
            Actor::Tick,
        )
        .unwrap();
    let findings = store.digest_findings().unwrap();
    let finding = findings.first().unwrap();
    assert_eq!(
        (finding.item, finding.reason.as_deref()),
        (Some(379), Some("kind")),
        "item and reason from the detail"
    );
}
