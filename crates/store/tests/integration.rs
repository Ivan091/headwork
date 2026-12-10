//! The epic integration branch in the store (`docs/decisions/2026-11-29-epic-integration-branch.md`): epic branches and
//! part bases, the code-done facts of a child's dependencies, the early claim, and the findings that hold the final merge.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::collections::BTreeSet;
use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, BlockReason, ItemKind, ItemStatus, MoveVia, Target,
    parse,
};
use headwork_core::lifecycle::{MergePolicy, MergeSource, SessionFacts};
use headwork_core::review::{Flow, Level, ReviewTrigger, ready};
use headwork_core::{
    Actor, Config, EXPLORE_KIND, NodeState, PermissionMode, ProjectName, Resolution, Severity,
    Slug, TaskRequest, TaskShape, Trigger,
};
use headwork_store::{
    BacklogMove, EVENT_EPIC_REBASE_DUE, EVENT_GATE_RELEASED, EpicClaim, EventFilter, EventRecord,
    ItemPlan, ItemShape, NewFinding, NewTask, PrSeen, Store, StoreError, Task, TaskId,
};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = parse(&format!("## demo\n\n- [ ] {text}\n")).items.remove(0);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn shaped(store: &mut Store, text: &str, shape: &ItemShape) -> i64 {
    store
        .add_backlog_item_shaped(&draft(text), Actor::User, BacklogActor::User, None, shape)
        .unwrap()
        .id
}

fn epic(store: &mut Store) -> i64 {
    let id = shaped(
        store,
        "The epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    store.move_backlog_item(id, &start).unwrap();
    id
}

fn child(store: &mut Store, epic: i64, text: &str, kind: &str, after: &[i64]) -> i64 {
    shaped(
        store,
        text,
        &ItemShape {
            parent: Some(epic),
            after: after.to_vec(),
            plan: ItemPlan {
                task_kind: Some(kind.to_owned()),
                ..ItemPlan::default()
            },
            ..ItemShape::default()
        },
    )
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    store
        .create_task(
            config,
            &NewTask {
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new(slug).unwrap(),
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
                brief_path: format!("briefs/me-sim-{slug}.md"),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: TaskShape::Lead,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
}

fn started(store: &mut Store, config: &Config, slug: &str) -> Task {
    let task = task(store, config, slug);
    store.start_task(task.id, Actor::Tick).unwrap();
    store
        .transition(
            task.id,
            &Trigger::SessionStarted(SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Tick,
        )
        .unwrap();
    store
        .record_worktree(task.id, &format!("S:/w/{slug}"), slug, Actor::Tick)
        .unwrap();
    store.task(task.id).unwrap()
}

fn to_review(store: &mut Store, task: TaskId) {
    store
        .transition(
            task,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Tick,
        )
        .unwrap();
}

fn open_pr(store: &mut Store, task: TaskId, number: i64) {
    store
        .record_pr(
            task,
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

fn gate(store: &Store, task: TaskId, exit: u8) {
    gate_of(store, task, "bash scripts/check.sh", exit);
}

fn gate_of(store: &Store, task: TaskId, command: &str, exit: u8) {
    store
        .append_event(
            Actor::Worker,
            Some(task),
            None,
            EVENT_GATE_RELEASED,
            &serde_json::json!({ "class": "cpu", "command": command, "held_s": 1, "exit": exit }),
        )
        .unwrap();
}

fn link(store: &mut Store, item: i64, task: TaskId) {
    let start = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Headwork,
            Actor::Tick,
            true,
        )
    };
    store.move_backlog_item(item, &start).unwrap();
}

/// An epic with child `a` in progress, linked to task `t-a` in review with an open pull request, and `b` waiting on it.
fn code_done_pair(store: &mut Store, config: &Config) -> (i64, i64, i64, Task) {
    let ep = epic(store);
    let a = child(store, ep, "A", "code", &[]);
    let b = child(store, ep, "B", "code", &[a]);
    let t = started(store, config, "t-a");
    link(store, a, t.id);
    to_review(store, t.id);
    open_pr(store, t.id, 1);
    (ep, a, b, t)
}

fn events_of(store: &Store, kind: &str) -> Vec<EventRecord> {
    store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .collect()
}

fn deps_of(store: &Store, epic: i64, child: i64) -> Vec<(i64, bool, Option<String>)> {
    store
        .epic_facts(epic, true, |_, _| None)
        .unwrap()
        .children
        .into_iter()
        .find(|found| found.id == child)
        .unwrap()
        .deps
        .into_iter()
        .map(|dep| (dep.item, dep.done, dep.code_done))
        .collect()
}

#[test]
fn an_epic_branch_is_recorded_once_with_its_integration_child_and_one_migration() {
    let (mut db, _) = store();
    let ep = epic(&mut db);
    let other = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[]);
    assert_eq!(db.epic_branch(ep).unwrap(), None, "none yet");
    let row = db
        .record_epic_branch(ep, "demo", "epic-1-the-epic")
        .unwrap();
    assert_eq!((row.epic, row.branch.as_str()), (ep, "epic-1-the-epic"));
    let again = db.record_epic_branch(ep, "demo", "epic-1-other").unwrap();
    assert_eq!(again, row, "an existing row comes back unchanged");
    assert!(
        db.record_epic_branch(other, "demo", "epic-1-the-epic")
            .is_err(),
        "one branch per epic"
    );
    db.set_integration_item(ep, b).unwrap();
    assert_eq!(
        db.claim_epic_migration(ep, a).unwrap(),
        a,
        "the first takes it"
    );
    assert_eq!(
        db.claim_epic_migration(ep, b).unwrap(),
        a,
        "the second sees the holder"
    );
    assert_eq!(
        db.claim_epic_migration(ep, a).unwrap(),
        a,
        "the holder keeps it"
    );
    let row = db.epic_branch(ep).unwrap().unwrap();
    assert_eq!(
        (row.integration_item, row.migration_item),
        (Some(b), Some(a))
    );
    assert!(matches!(
        db.set_integration_item(other, a),
        Err(StoreError::NoEpicBranch(found)) if found == other
    ));
    assert!(matches!(
        db.claim_epic_migration(other, a),
        Err(StoreError::NoEpicBranch(_))
    ));
}

#[test]
fn a_part_base_moves_to_the_epic_branch_once_and_logs_the_rebase() {
    let (mut db, config) = store();
    let (ep, a, b, _) = code_done_pair(&mut db, &config);
    db.record_epic_branch(ep, "demo", "epic-1-the-epic")
        .unwrap();
    assert!(matches!(
        db.claim_epic_child_early(b, a, 0, Actor::Tick).unwrap(),
        EpicClaim::Claimed(_)
    ));
    let part = started(&mut db, &config, "t-b");
    let relink = BacklogMove {
        link: Some(part.id),
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Headwork,
            Actor::Tick,
            true,
        )
        .with_via(MoveVia::EarlyStart)
    };
    db.move_backlog_item(b, &relink).unwrap();
    assert_eq!(db.task_base(part.id).unwrap(), None);
    let base = db.record_task_base(part.id, ep, "t-a", Some(a)).unwrap();
    assert_eq!((base.base_branch.as_str(), base.dep_item), ("t-a", Some(a)));
    assert!(!base.adds_migration && base.notified_base.is_none());
    db.set_adds_migration(part.id, true).unwrap();
    let parts = db.live_parts_of_integration_epics().unwrap();
    assert_eq!(parts.len(), 1, "{parts:?}");
    let found = &parts[0];
    assert_eq!(found.task, part.id);
    assert_eq!(found.name, "me-sim-t-b");
    assert_eq!(found.dep_status, Some(ItemStatus::InProgress));
    assert_eq!(found.worktree.as_deref(), Some("S:/w/t-b"));
    assert_eq!(found.branch.as_deref(), Some("t-b"));
    assert!(found.adds_migration);
    assert!(db.move_base_to_epic(part.id, Actor::Tick).unwrap(), "moved");
    assert!(
        !db.move_base_to_epic(part.id, Actor::Tick).unwrap(),
        "already there"
    );
    let base = db.task_base(part.id).unwrap().unwrap();
    assert_eq!(
        (base.base_branch.as_str(), base.dep_item),
        ("epic-1-the-epic", None)
    );
    let events = events_of(&db, EVENT_EPIC_REBASE_DUE);
    assert_eq!(events.len(), 1, "logged once");
    assert_eq!(events[0].data["from"], "t-a");
    assert_eq!(events[0].data["to"], "epic-1-the-epic");
    db.mark_rebase_notified(part.id, "epic-1-the-epic").unwrap();
    assert_eq!(
        db.task_base(part.id)
            .unwrap()
            .unwrap()
            .notified_base
            .as_deref(),
        Some("epic-1-the-epic")
    );
    let stranger = TaskId(9999);
    assert!(matches!(
        db.move_base_to_epic(stranger, Actor::Tick),
        Err(StoreError::NoTaskBase(9999))
    ));
    assert!(matches!(
        db.set_adds_migration(stranger, true),
        Err(StoreError::NoTaskBase(_))
    ));
}

#[test]
fn a_dependency_is_code_done_in_review_with_an_open_pull_request_and_no_failed_gate() {
    let (mut db, config) = store();
    let ep = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[a]);
    assert_eq!(
        deps_of(&db, ep, b),
        vec![(a, false, None)],
        "in the backlog"
    );
    let t = started(&mut db, &config, "t-a");
    link(&mut db, a, t.id);
    assert_eq!(deps_of(&db, ep, b), vec![(a, false, None)], "working");
    to_review(&mut db, t.id);
    assert_eq!(
        deps_of(&db, ep, b),
        vec![(a, false, None)],
        "no pull request"
    );
    open_pr(&mut db, t.id, 1);
    let code_done = vec![(a, false, Some("t-a".to_owned()))];
    assert_eq!(
        deps_of(&db, ep, b),
        code_done,
        "no gate run counts as passed"
    );
    gate(&db, t.id, 1);
    assert_eq!(
        deps_of(&db, ep, b),
        vec![(a, false, None)],
        "the newest gate failed"
    );
    gate(&db, t.id, 0);
    assert_eq!(deps_of(&db, ep, b), code_done, "the newest gate passed");
    gate_of(&db, t.id, "cargo test -p headwork-core", 1);
    assert_eq!(
        deps_of(&db, ep, b),
        code_done,
        "a failed test run is not the full gate"
    );
    gate(&db, t.id, 1);
    gate_of(&db, t.id, "cargo test -p headwork-core", 0);
    assert_eq!(
        deps_of(&db, ep, b),
        vec![(a, false, None)],
        "a passed test run does not clear a failed check"
    );
    gate(&db, t.id, 0);
    let facts = db.epic_facts(ep, true, |_, _| None).unwrap();
    assert!(facts.integration);
    assert_eq!(
        (facts.branch.as_deref(), facts.integration_item),
        (None, None)
    );
    db.record_epic_branch(ep, "demo", "epic-1-the-epic")
        .unwrap();
    db.set_integration_item(ep, b).unwrap();
    let facts = db.epic_facts(ep, false, |_, _| None).unwrap();
    assert!(!facts.integration);
    assert_eq!(
        (facts.branch.as_deref(), facts.integration_item),
        (Some("epic-1-the-epic"), Some(b))
    );
}

#[test]
fn an_early_claim_starts_a_child_on_its_one_code_done_dependency() {
    let (mut db, config) = store();
    let (_, a, b, _) = code_done_pair(&mut db, &config);
    let claim = db.claim_epic_child_early(b, a, 0, Actor::Tick).unwrap();
    let EpicClaim::Claimed(item) = claim else {
        unreachable!("{claim:?}")
    };
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert!(item.task.is_none(), "no task yet");
    let kind = events_of(&db, headwork_store::EVENT_BACKLOG_MOVED)
        .into_iter()
        .rev()
        .find(|event| event.data["item"] == b)
        .unwrap()
        .data["kind"]
        .clone();
    assert_eq!(kind, "early_start");
    assert!(
        matches!(
            db.claim_epic_child_early(b, a, 0, Actor::Tick).unwrap(),
            EpicClaim::Skipped(_)
        ),
        "a second claim finds it in progress"
    );
}

#[test]
fn an_early_claim_skips_when_the_facts_no_longer_hold() {
    let (mut db, config) = store();
    let (ep, first, second, t) = code_done_pair(&mut db, &config);
    let (a, b) = (first, second);
    let skipped = |db: &mut Store, child: i64, dep: i64, max: u32| {
        matches!(
            db.claim_epic_child_early(child, dep, max, Actor::Tick)
                .unwrap(),
            EpicClaim::Skipped(_)
        )
    };
    assert!(skipped(&mut db, b, a, 1), "max_parallel 1: a runs");
    let free = child(&mut db, ep, "C", "code", &[]);
    let two = child(&mut db, ep, "D", "code", &[a, free]);
    assert!(skipped(&mut db, two, a, 0), "two dependencies are not done");
    let explorer = child(&mut db, ep, "E", EXPLORE_KIND, &[a]);
    assert!(
        skipped(&mut db, explorer, a, 0),
        "an explore child never starts early"
    );
    db.record_epic_branch(ep, "demo", "epic-1-the-epic")
        .unwrap();
    let last = child(&mut db, ep, "F", "code", &[a]);
    db.set_integration_item(ep, last).unwrap();
    assert!(
        skipped(&mut db, last, a, 0),
        "the integration child never starts early"
    );
    gate(&db, t.id, 2);
    assert!(skipped(&mut db, b, a, 0), "a failed gate: not code-done");
    gate(&db, t.id, 0);
    assert!(skipped(&mut db, b, free, 0), "not its dependency");
    assert!(skipped(&mut db, free, a, 0), "in the backlog, not blocked");
    assert!(!skipped(&mut db, b, a, 0), "the facts hold again");
}

#[test]
fn an_early_child_stays_in_progress_when_its_dependency_is_done_or_cancelled() {
    for finish in [Target::Done, Target::Cancelled] {
        let (mut db, config) = store();
        let (_, a, b, t) = code_done_pair(&mut db, &config);
        assert!(matches!(
            db.claim_epic_child_early(b, a, 0, Actor::Tick).unwrap(),
            EpicClaim::Claimed(_)
        ));
        if finish == Target::Done {
            db.transition(
                t.id,
                &Trigger::Merged {
                    source: MergeSource::GitHost,
                    policy: MergePolicy::Deliver,
                },
                Actor::Tick,
            )
            .unwrap();
        } else {
            db.drop_task(t.id, Actor::User).unwrap();
            let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true)
                .with_reason(Some("not wanted"));
            db.move_backlog_item(a, &cancel).unwrap();
        }
        let dep = db.backlog_item(a).unwrap().draft.status.kind();
        assert_eq!(
            dep,
            if finish == Target::Done {
                ItemStatus::Done
            } else {
                ItemStatus::Cancelled
            }
        );
        assert_eq!(
            db.backlog_item(b).unwrap().draft.status,
            BacklogStatus::InProgress,
            "{finish:?}"
        );
    }
}

fn code() -> Flow {
    Flow::parse(include_str!("../../../flows/code.toml")).unwrap()
}

fn important(store: &mut Store, task: TaskId, summary: &str) -> i64 {
    let flow = code();
    let review = store
        .request_review(task, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    let review = store
        .move_review(review.id, ReviewTrigger::Start, false, false, Actor::Worker)
        .unwrap();
    let review = store
        .set_review_target(review.id, None, "base", "head", Actor::Tick)
        .unwrap();
    let first = ready(
        &flow,
        Level::Standard,
        &store.review_progress(&review).unwrap(),
    );
    store.take_review_nodes(&review, &first).unwrap();
    let finding = NewFinding {
        file: Some("src/lib.rs"),
        line: Some(7),
        severity: Severity::Important,
        summary,
        scenario: "x",
    };
    let instance = &first[0];
    store
        .finish_review_node(
            &review,
            instance,
            NodeState::Done,
            &[finding],
            &[],
            Actor::Worker,
        )
        .unwrap()[0]
}

#[test]
fn the_open_important_findings_of_every_task_of_the_epic_are_counted() {
    let (mut db, config) = store();
    let (ep, a, _, t) = code_done_pair(&mut db, &config);
    let other = epic(&mut db);
    let x = child(&mut db, other, "X", "code", &[]);
    let stranger = started(&mut db, &config, "t-x");
    link(&mut db, x, stranger.id);
    assert_eq!(db.epic_tasks_open_important_findings(ep).unwrap(), 0);
    let finding = important(&mut db, t.id, "off by one");
    let foreign = important(&mut db, stranger.id, "elsewhere");
    for (resolution, counted) in [
        (Resolution::Open, 1),
        (Resolution::FixRejected, 1),
        (Resolution::Asked, 1),
        (Resolution::ReviewerKept, 1),
        (Resolution::UserKept, 1),
        (Resolution::CitedAccepted, 0),
        (Resolution::Fixed, 0),
        (Resolution::UserDropped, 0),
    ] {
        db.resolve_finding(
            finding,
            resolution,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
        db.resolve_finding(
            foreign,
            Resolution::Open,
            None,
            false,
            headwork_store::FindingBy::Lead,
            Actor::Hook,
        )
        .unwrap();
        assert_eq!(
            db.epic_tasks_open_important_findings(ep).unwrap(),
            counted,
            "{resolution:?}"
        );
    }
    db.resolve_finding(
        finding,
        Resolution::Open,
        None,
        false,
        headwork_store::FindingBy::Lead,
        Actor::Hook,
    )
    .unwrap();
    db.drop_task(t.id, Actor::User).unwrap();
    assert_eq!(
        db.backlog_item(a).unwrap().task,
        None,
        "a lost task's link ends"
    );
    assert_eq!(
        db.epic_tasks_open_important_findings(ep).unwrap(),
        1,
        "an earlier link still counts"
    );
}

#[test]
fn the_integration_child_depends_on_every_open_child_but_the_explorer_s_own() {
    let (mut db, config) = store();
    let ep = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[a]);
    let own = child(&mut db, ep, "Re-plan", "explore", &[]);
    let explorer = started(&mut db, &config, "t-explorer");
    link(&mut db, own, explorer.id);
    let plan = ItemPlan {
        brief: Some("Goal: integrate".to_owned()),
        task_kind: Some("code".to_owned()),
        review: Some(1),
        merge: None,
        ..ItemPlan::default()
    };
    let integrate = draft("Integrate epic");
    let refused = db.add_integration_child(
        ep,
        Some(explorer.id),
        (&integrate, plan.clone()),
        "finished the epic",
        Actor::Worker,
    );
    assert!(
        matches!(refused, Err(StoreError::NoEpicBranch(_))),
        "{refused:?}"
    );
    db.record_epic_branch(ep, "me-sim", "epic-1-the-epic")
        .unwrap();
    let added = db
        .add_integration_child(
            ep,
            Some(explorer.id),
            (&integrate, plan.clone()),
            "finished the epic",
            Actor::Worker,
        )
        .unwrap();
    assert_eq!(added.parent, Some(ep));
    let mut deps = added.deps.clone();
    deps.sort_unstable();
    assert_eq!(deps, vec![a, b]);
    assert_eq!(
        db.epic_branch(ep).unwrap().unwrap().integration_item,
        Some(added.id)
    );
    assert_eq!(db.backlog_plan(added.id).unwrap().review, Some(1));
    assert_eq!(
        db.backlog_item(own).unwrap().draft.status,
        BacklogStatus::Done
    );
    let again = db.add_integration_child(
        ep,
        Some(explorer.id),
        (&integrate, plan),
        "finished the epic",
        Actor::Worker,
    );
    assert!(
        matches!(again, Err(StoreError::BacklogAddRefused(_))),
        "{again:?}"
    );
}

#[test]
fn the_epic_migration_slot_is_freed_only_by_a_cancelled_lost_or_clear_done_holder() {
    let (mut db, config) = store();
    let holder = |db: &mut Store, name: &str| {
        let ep = epic(db);
        db.record_epic_branch(ep, "demo", &format!("epic-{name}"))
            .unwrap();
        let item = child(db, ep, name, "code", &[]);
        let t = started(db, &config, name);
        link(db, item, t.id);
        db.record_task_base(t.id, ep, &format!("epic-{name}"), None)
            .unwrap();
        db.set_adds_migration(t.id, true).unwrap();
        assert_eq!(db.claim_epic_migration(ep, item).unwrap(), item);
        (ep, item, t)
    };
    let none = BTreeSet::new();
    let (kept_ep, _, _) = holder(&mut db, "t-keeps");
    let (respawn_ep, respawn_item, respawn_task) = holder(&mut db, "t-respawn");
    let (done_ep, done_item, _) = holder(&mut db, "t-done");
    let (clear_ep, clear_item, _) = holder(&mut db, "t-clear");
    let (lost_ep, lost, lost_task) = holder(&mut db, "t-lost");
    assert!(
        db.release_epic_migrations(&none).unwrap().is_empty(),
        "all still hold one"
    );
    db.set_adds_migration(respawn_task.id, false).unwrap();
    db.drop_task(lost_task.id, Actor::User).unwrap();
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    db.move_backlog_item(done_item, &finish).unwrap();
    db.move_backlog_item(clear_item, &finish).unwrap();
    let freed = db
        .release_epic_migrations(&BTreeSet::from([clear_ep, respawn_ep, kept_ep]))
        .unwrap();
    assert_eq!(freed, [(clear_ep, clear_item), (lost_ep, lost)]);
    let slot = |db: &Store, ep| db.epic_branch(ep).unwrap().unwrap().migration_item;
    assert_eq!(slot(&db, clear_ep), None, "done, none left on the branch");
    assert_eq!(slot(&db, lost_ep), None, "its task was lost");
    assert_eq!(
        slot(&db, respawn_ep),
        Some(respawn_item),
        "a respawned holder keeps it although its branch adds none for now"
    );
    assert_eq!(
        slot(&db, done_ep),
        Some(done_item),
        "a done holder keeps it while its migration is on the epic branch"
    );
    assert!(slot(&db, kept_ep).is_some(), "an active holder keeps it");
    assert_eq!(
        db.done_migration_holders().unwrap(),
        [(done_ep, "epic-t-done".to_owned(), "demo".to_owned())]
    );
    let (cancel_ep, cancelled, task) = holder(&mut db, "t-cancelled");
    db.drop_task(task.id, Actor::User).unwrap();
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(cancelled, &cancel).unwrap();
    assert_eq!(
        db.release_epic_migrations(&none).unwrap(),
        [(cancel_ep, cancelled)]
    );
}

fn integration_child(db: &mut Store) -> (i64, i64) {
    let ep = epic(db);
    db.record_epic_branch(ep, "demo", &format!("epic-x-{ep}"))
        .unwrap();
    let integration = child(db, ep, "Integrate", "code", &[]);
    db.set_integration_item(ep, integration).unwrap();
    (ep, integration)
}

#[test]
fn a_new_child_holds_a_waiting_integration_child_and_leaves_a_lost_one_alone() {
    let (mut db, _) = store();
    let (ep, integration) = integration_child(&mut db);
    let first = child(&mut db, ep, "First", "code", &[]);
    assert_eq!(
        db.backlog_item(integration).unwrap().deps,
        vec![first],
        "the backlog case still adds the edge"
    );

    let (ep, integration) = integration_child(&mut db);
    assert!(matches!(
        db.claim_epic_child(integration, 0, Actor::Tick).unwrap(),
        EpicClaim::Claimed(_)
    ));
    let lost = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some("task failed".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    db.move_backlog_item(integration, &lost).unwrap();
    let late = child(&mut db, ep, "Late", "code", &[]);
    assert_eq!(
        db.backlog_item(integration).unwrap().deps,
        Vec::<i64>::new(),
        "a lost integration child takes no edge it would refuse"
    );
    let shape = ItemShape {
        parent: Some(ep),
        plan: ItemPlan {
            task_kind: Some(EXPLORE_KIND.to_owned()),
            brief: Some("Goal: re-plan".to_owned()),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let added = db
        .add_epic_replan(
            &headwork_store::NewReplan {
                epic: ep,
                draft: &draft("Re-plan"),
                shape: &shape,
                reason: "lost",
                causes: &[headwork_store::ReplanRow {
                    item: late,
                    event: None,
                }],
            },
            |_, _| None,
            Actor::Tick,
        )
        .unwrap();
    assert!(
        added.is_some(),
        "the re-plan child is added, not rolled back"
    );
    assert_eq!(
        db.backlog_item(integration).unwrap().deps,
        Vec::<i64>::new()
    );
}

#[test]
fn an_epic_whose_only_started_child_lost_its_task_or_was_cancelled_still_counts_as_started() {
    let (mut db, config) = store();
    let ep = epic(&mut db);
    let waiting = child(&mut db, ep, "Waiting", "code", &[]);
    let explorer = child(&mut db, ep, "Re-plan", EXPLORE_KIND, &[]);
    let t_explorer = started(&mut db, &config, "t-explore");
    link(&mut db, explorer, t_explorer.id);
    assert!(
        !db.epic_started_part(ep).unwrap(),
        "only an explore child ran"
    );
    let t_part = started(&mut db, &config, "t-part");
    link(&mut db, waiting, t_part.id);
    assert!(db.epic_started_part(ep).unwrap(), "in progress now");
    let lost = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some("task failed".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    db.move_backlog_item(waiting, &lost).unwrap();
    let after = db.backlog_item(waiting).unwrap();
    assert!(after.task.is_none(), "the link was cleared");
    assert!(db.epic_started_part(ep).unwrap(), "it ever had a task");

    let other = epic(&mut db);
    let once = child(&mut db, other, "Once", "code", &[]);
    let t_once = started(&mut db, &config, "t-once");
    link(&mut db, once, t_once.id);
    db.move_backlog_item(once, &lost).unwrap();
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(once, &cancel).unwrap();
    assert!(
        db.epic_started_part(other).unwrap(),
        "cancelled after a task ran"
    );

    let user_epic = epic(&mut db);
    let by_hand = child(&mut db, user_epic, "By hand", "code", &[]);
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(by_hand, &finish).unwrap();
    assert!(
        !db.epic_started_part(user_epic).unwrap(),
        "a child marked done by hand ran no task"
    );
}

#[test]
fn a_done_child_of_a_cancelled_integration_epic_blocks_its_dependants_dep_cancelled() {
    let (mut db, _) = store();
    let e1 = epic(&mut db);
    let e2 = epic(&mut db);
    db.record_epic_branch(e2, "demo", "epic-e2").unwrap();
    let b = child(&mut db, e2, "B", "code", &[]);
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(b, &finish).unwrap();
    let a = child(&mut db, e1, "A", "code", &[b]);
    assert_eq!(
        db.backlog_item(a).unwrap().draft.status,
        BacklogStatus::Backlog,
        "B is done and its epic runs"
    );
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(e2, &cancel).unwrap();
    let blocked = db.backlog_item(a).unwrap().draft.status;
    let block = blocked.block().unwrap();
    assert_eq!(block.reason, BlockReason::DepCancelled);
    assert_eq!(
        block.note.as_deref(),
        Some(format!("#{b} cancelled").as_str())
    );
}

#[test]
fn a_partial_holder_keeps_the_migration_slot_while_its_migration_is_on_the_epic_branch() {
    let (mut db, config) = store();
    let holder = |db: &mut Store, name: &str| {
        let ep = epic(db);
        db.record_epic_branch(ep, "demo", &format!("epic-{name}"))
            .unwrap();
        let item = child(db, ep, name, "code", &[]);
        let t = started(db, &config, name);
        link(db, item, t.id);
        db.record_task_base(t.id, ep, &format!("epic-{name}"), None)
            .unwrap();
        db.set_adds_migration(t.id, true).unwrap();
        assert_eq!(db.claim_epic_migration(ep, item).unwrap(), item);
        let partial = BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Partial,
                note: Some("partial".to_owned()),
            },
            BacklogActor::Headwork,
            Actor::Tick,
            true,
        );
        db.move_backlog_item(item, &partial).unwrap();
        (ep, item)
    };
    let (merged_ep, merged) = holder(&mut db, "t-merged");
    let (clear_ep, clear) = holder(&mut db, "t-clear");
    assert_eq!(
        db.done_migration_holders()
            .unwrap()
            .iter()
            .map(|row| row.0)
            .collect::<Vec<_>>(),
        [merged_ep, clear_ep],
        "a partial holder needs a verdict too"
    );
    let freed = db
        .release_epic_migrations(&BTreeSet::from([clear_ep]))
        .unwrap();
    assert_eq!(freed, [(clear_ep, clear)]);
    let slot = |db: &Store, ep| db.epic_branch(ep).unwrap().unwrap().migration_item;
    assert_eq!(
        slot(&db, merged_ep),
        Some(merged),
        "its migration is on the branch"
    );
    assert_eq!(slot(&db, clear_ep), None, "the branch adds none");
}

fn move_parent(
    db: &mut Store,
    id: i64,
    edit: &headwork_store::BacklogEdit,
) -> Result<(), StoreError> {
    db.edit_backlog_item(id, edit, Actor::User).map(drop)
}

fn join(db: &mut Store, id: i64, epic: i64) -> Result<(), StoreError> {
    let edit = headwork_store::BacklogEdit {
        parent: Some(Some(epic)),
        ..headwork_store::BacklogEdit::default()
    };
    move_parent(db, id, &edit)
}

fn leave(db: &mut Store, id: i64) -> Result<(), StoreError> {
    let edit = headwork_store::BacklogEdit {
        parent: Some(None),
        ..headwork_store::BacklogEdit::default()
    };
    move_parent(db, id, &edit)
}

#[test]
fn an_item_joining_an_epic_is_held_by_its_integration_child_and_released_on_leaving() {
    let (mut db, _) = store();
    let (ep, integration) = integration_child(&mut db);
    let loose = shaped(&mut db, "Loose", &ItemShape::default());
    join(&mut db, loose, ep).unwrap();
    assert_eq!(db.backlog_item(integration).unwrap().deps, vec![loose]);
    leave(&mut db, loose).unwrap();
    assert_eq!(
        db.backlog_item(integration).unwrap().deps,
        Vec::<i64>::new()
    );
    assert!(matches!(
        db.backlog_item(integration).unwrap().draft.status,
        BacklogStatus::Backlog
    ));
}

#[test]
fn the_integration_child_cannot_leave_its_epic_and_a_moved_child_is_released_from_the_old_one() {
    let (mut db, _) = store();
    let (ep, integration) = integration_child(&mut db);
    let refusal = leave(&mut db, integration).unwrap_err();
    assert!(refusal.to_string().contains("integration"), "{refusal}");
    let other = epic(&mut db);
    let part = child(&mut db, ep, "Part", "code", &[]);
    join(&mut db, part, other).unwrap();
    assert_eq!(
        db.backlog_item(integration).unwrap().deps,
        Vec::<i64>::new()
    );
    assert_eq!(db.backlog_item(part).unwrap().parent, Some(other));
}

#[test]
fn integrating_an_epic_now_moves_its_open_children_to_a_follow_up_epic() {
    let (mut db, _config) = store();
    let ep = epic(&mut db);
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[a]);
    let c = child(&mut db, ep, "C", "code", &[]);
    let plan = || ItemPlan {
        brief: Some("Goal: integrate".to_owned()),
        task_kind: Some("code".to_owned()),
        review: Some(1),
        merge: None,
        ..ItemPlan::default()
    };
    let integrate = draft("Integrate epic");
    let rest = draft("The epic, the rest");
    let no_branch = db.integrate_epic_now(ep, (&integrate, plan()), &rest, Actor::User);
    assert!(
        matches!(no_branch, Err(StoreError::NoEpicBranch(_))),
        "{no_branch:?}"
    );
    db.record_epic_branch(ep, "me-sim", "epic-1-the-epic")
        .unwrap();
    let nothing_done = db.integrate_epic_now(ep, (&integrate, plan()), &rest, Actor::User);
    assert!(
        matches!(nothing_done, Err(StoreError::BacklogAddRefused(_))),
        "no finished stage yet: {nothing_done:?}"
    );
    let running = BacklogMove::new(
        Target::InProgress,
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    db.move_backlog_item(a, &running).unwrap();
    db.move_backlog_item(a, &finish).unwrap();
    let hold = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::Decision,
            note: Some("the user holds it".to_owned()),
        },
        BacklogActor::User,
        Actor::User,
        true,
    );
    db.move_backlog_item(c, &hold).unwrap();
    let live = child(&mut db, ep, "Live", "code", &[]);
    db.move_backlog_item(live, &running).unwrap();
    let refused = db
        .integrate_epic_now(ep, (&integrate, plan()), &rest, Actor::User)
        .unwrap_err()
        .to_string();
    assert!(refused.contains(&format!("#{live}")), "{refused}");
    assert_eq!(
        db.backlog_item(b).unwrap().parent,
        Some(ep),
        "nothing moved"
    );
    db.move_backlog_item(live, &finish).unwrap();

    let shipped = db
        .integrate_epic_now(ep, (&integrate, plan()), &rest, Actor::User)
        .unwrap();
    assert_eq!(shipped.moved, vec![b, c]);
    let follow = shipped.follow_up.unwrap();
    assert_eq!(follow.kind, ItemKind::Epic);
    assert_eq!(follow.draft.status, BacklogStatus::InProgress);
    assert_eq!(db.backlog_item(b).unwrap().parent, Some(follow.id));
    assert_eq!(db.backlog_item(c).unwrap().parent, Some(follow.id));
    assert_eq!(
        db.backlog_item(b).unwrap().deps,
        vec![a],
        "dependencies are kept"
    );
    assert!(matches!(
        db.backlog_item(c).unwrap().draft.status,
        BacklogStatus::Blocked(_)
    ));
    assert_eq!(shipped.integration.parent, Some(ep));
    assert!(
        shipped.integration.deps.is_empty(),
        "no open child to wait on"
    );
    assert_eq!(
        db.epic_branch(ep).unwrap().unwrap().integration_item,
        Some(shipped.integration.id)
    );
}

const fn claimed_start() -> BacklogMove<'static> {
    BacklogMove::new(
        Target::InProgress,
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    )
}

fn capped(cap: u32) -> BacklogMove<'static> {
    BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn)
        .with_epic_cap(cap)
}

#[test]
fn a_start_under_a_cap_of_one_is_refused_in_the_move_naming_the_live_stage() {
    let (mut db, _config) = store();
    let ep = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[]);
    let explore = child(&mut db, ep, "Plan", EXPLORE_KIND, &[]);
    db.move_backlog_item(explore, &claimed_start()).unwrap();
    assert!(
        db.move_backlog_item(a, &capped(1)).is_ok(),
        "an explorer in progress is no stage"
    );
    let refused = db.move_backlog_item(b, &capped(1)).unwrap_err().to_string();
    assert!(
        refused.contains(&format!("stage #{a} (A)")) && refused.contains("one stage at a time"),
        "{refused}"
    );
    assert!(
        !refused.contains(&format!("#{explore} ")),
        "the explorer is not named: {refused}"
    );
    assert_eq!(
        db.backlog_item(b).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    assert!(
        db.check_backlog_move(b, &capped(1)).is_err(),
        "the check before a spawn refuses alike"
    );
    assert!(
        db.move_backlog_item(b, &claimed_start()).is_ok(),
        "a move with no cap checks none"
    );
}

#[test]
fn the_cap_of_a_start_skips_explore_children_items_in_progress_and_items_outside_an_epic() {
    let (mut db, config) = store();
    let ep = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[]);
    db.move_backlog_item(a, &claimed_start()).unwrap();
    db.move_backlog_item(b, &claimed_start()).unwrap();
    let explore = child(&mut db, ep, "Plan", EXPLORE_KIND, &[]);
    assert!(
        db.move_backlog_item(explore, &capped(1)).is_ok(),
        "an explore child is never capped"
    );
    let t = started(&mut db, &config, "t-a");
    let relink = BacklogMove {
        link: Some(t.id),
        ..capped(1)
    };
    assert!(
        db.move_backlog_item(a, &relink).is_ok(),
        "an item in progress already takes no new place"
    );
    assert_eq!(
        db.backlog_item(a).unwrap().task.map(|task| task.id),
        Some(t.id.0)
    );
    let loose = shaped(&mut db, "Loose", &ItemShape::default());
    assert!(
        db.move_backlog_item(loose, &capped(1)).is_ok(),
        "an item outside an epic has no cap"
    );
}

#[test]
fn a_cap_other_than_one_admits_that_many_stages_and_zero_admits_any() {
    let (mut db, _config) = store();
    let ep = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[]);
    let c = child(&mut db, ep, "C", "code", &[]);
    let d = child(&mut db, ep, "D", "code", &[]);
    db.move_backlog_item(a, &capped(2)).unwrap();
    assert!(
        db.move_backlog_item(b, &capped(2)).is_ok(),
        "one stage live, cap 2"
    );
    let refused = db.move_backlog_item(c, &capped(2)).unwrap_err().to_string();
    assert!(
        refused.contains("at most 2 stages")
            && refused.contains(&format!("stage #{a}"))
            && refused.contains(&format!("stage #{b}")),
        "{refused}"
    );
    assert!(
        db.move_backlog_item(c, &capped(3)).is_ok(),
        "cap 3 admits a third"
    );
    assert!(
        db.move_backlog_item(d, &capped(0)).is_ok(),
        "cap 0 is no limit"
    );
}

#[test]
fn a_claim_by_the_tick_fills_the_cap_a_start_by_hand_then_meets() {
    let (mut db, _config) = store();
    let ep = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[]);
    assert!(db.check_backlog_move(b, &capped(1)).is_ok());
    assert!(matches!(
        db.claim_epic_child(a, 1, Actor::Tick).unwrap(),
        EpicClaim::Claimed(_)
    ));
    let refused = db.move_backlog_item(b, &capped(1)).unwrap_err().to_string();
    assert!(refused.contains(&format!("stage #{a}")), "{refused}");
    assert!(matches!(
        db.claim_epic_child(b, 1, Actor::Tick).unwrap(),
        EpicClaim::Skipped(_)
    ));
}

fn integrate_plan() -> ItemPlan {
    ItemPlan {
        brief: Some("Goal: integrate".to_owned()),
        task_kind: Some("code".to_owned()),
        review: Some(1),
        merge: None,
        ..ItemPlan::default()
    }
}

fn integrate(db: &mut Store, ep: i64) -> Result<headwork_store::IntegratedNow, StoreError> {
    db.integrate_epic_now(
        ep,
        (&draft("Integrate epic"), integrate_plan()),
        &draft("The epic, the rest"),
        Actor::User,
    )
}

/// An epic in progress with a branch and one finished stage.
fn shippable(db: &mut Store) -> (i64, i64) {
    let ep = epic(db);
    db.record_epic_branch(ep, "me-sim", &format!("epic-{ep}-the-epic"))
        .unwrap();
    let done = child(db, ep, "Done", "code", &[]);
    db.move_backlog_item(done, &claimed_start()).unwrap();
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    db.move_backlog_item(done, &finish).unwrap();
    (ep, done)
}

fn refusal(result: Result<headwork_store::IntegratedNow, StoreError>) -> String {
    assert!(
        matches!(result, Err(StoreError::BacklogAddRefused(_))),
        "expected a refusal: {result:?}"
    );
    result
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default()
}

#[test]
fn integrating_now_refuses_an_epic_not_in_progress_and_one_with_a_live_explorer() {
    let (mut db, config) = store();
    let idle = shaped(
        &mut db,
        "Idle epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    db.record_epic_branch(idle, "me-sim", "epic-idle").unwrap();
    assert!(refusal(integrate(&mut db, idle)).contains("not an epic in progress"));

    let (ep, _) = shippable(&mut db);
    let open = child(&mut db, ep, "Open", "code", &[]);
    let explorer = started(&mut db, &config, "t-explorer");
    db.set_task_epic(explorer.id, ep, Actor::User).unwrap();
    assert!(refusal(integrate(&mut db, ep)).contains("explorer"));
    assert_eq!(
        db.backlog_item(open).unwrap().parent,
        Some(ep),
        "nothing moved"
    );
}

#[test]
fn integrating_now_takes_the_place_of_a_cancelled_integration_child_and_needs_no_open_child() {
    let (mut db, _config) = store();
    let (ep, _) = shippable(&mut db);
    let old = child(&mut db, ep, "Old integration", "code", &[]);
    db.set_integration_item(ep, old).unwrap();
    db.move_backlog_item(old, &claimed_start()).unwrap();
    assert!(refusal(integrate(&mut db, ep)).contains("it started or is done"));
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(old, &cancel).unwrap();
    let shipped = integrate(&mut db, ep).unwrap();
    assert!(
        shipped.follow_up.is_none(),
        "no open child: no follow-up epic"
    );
    assert_eq!(shipped.moved, Vec::<i64>::new(), "nothing moved");
    assert_eq!(
        db.epic_branch(ep).unwrap().unwrap().integration_item,
        Some(shipped.integration.id)
    );
}

#[test]
fn integrating_now_needs_a_finished_stage_that_is_not_an_explorer() {
    let (mut db, _config) = store();
    let ep = epic(&mut db);
    db.record_epic_branch(ep, "me-sim", "epic-explored")
        .unwrap();
    let plan = child(&mut db, ep, "Plan", EXPLORE_KIND, &[]);
    db.move_backlog_item(plan, &claimed_start()).unwrap();
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    db.move_backlog_item(plan, &finish).unwrap();
    assert!(refusal(integrate(&mut db, ep)).contains("no finished stage"));
}

#[test]
fn integrating_now_refuses_an_open_migration_holder_and_a_started_blocked_stage_by_name() {
    let (mut db, config) = store();
    let (ep, _) = shippable(&mut db);
    let holder = child(&mut db, ep, "Holder", "code", &[]);
    let waiting = child(&mut db, ep, "Waiting", "code", &[]);
    assert_eq!(db.claim_epic_migration(ep, holder).unwrap(), holder);
    let why = refusal(integrate(&mut db, ep));
    assert!(
        why.contains(&format!("#{holder}")) && why.contains("migration"),
        "{why}"
    );
    assert_eq!(
        db.backlog_item(waiting).unwrap().parent,
        Some(ep),
        "nothing moved"
    );

    let (ep, _) = shippable(&mut db);
    let stalled = child(&mut db, ep, "Stalled", "code", &[]);
    let t = started(&mut db, &config, "t-stalled");
    link(&mut db, stalled, t.id);
    let hold = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::Decision,
            note: Some("the user holds it".to_owned()),
        },
        BacklogActor::User,
        Actor::User,
        true,
    );
    db.move_backlog_item(stalled, &hold).unwrap();
    assert!(
        db.backlog_item(stalled).unwrap().task.is_some(),
        "the block keeps the link"
    );
    let why = refusal(integrate(&mut db, ep));
    assert!(
        why.contains(&format!("#{stalled} (me-sim-t-stalled)"))
            && why.contains("started on its branch"),
        "{why}"
    );
    assert_eq!(
        db.backlog_item(stalled).unwrap().parent,
        Some(ep),
        "nothing moved"
    );
}

#[test]
fn a_child_moved_by_integrating_now_does_not_make_the_follow_up_epic_started() {
    let (mut db, config) = store();
    let (ep, _) = shippable(&mut db);
    let lost_child = child(&mut db, ep, "Lost", "code", &[]);
    let t = started(&mut db, &config, "t-lost");
    link(&mut db, lost_child, t.id);
    let lost = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some("task failed".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    db.move_backlog_item(lost_child, &lost).unwrap();
    assert!(db.backlog_item(lost_child).unwrap().task.is_none());
    assert!(db.epic_started_part(ep).unwrap());
    let shipped = integrate(&mut db, ep).unwrap();
    let follow = shipped.follow_up.unwrap();
    assert_eq!(shipped.moved, vec![lost_child]);
    assert!(
        !db.epic_started_part(follow.id).unwrap(),
        "the task ran for the old epic"
    );
    let t2 = started(&mut db, &config, "t-again");
    let respawn = BacklogMove {
        link: Some(t2.id),
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Headwork,
            Actor::Tick,
            true,
        )
        .with_via(MoveVia::Spawn)
    };
    db.move_backlog_item(lost_child, &respawn).unwrap();
    db.move_backlog_item(lost_child, &lost).unwrap();
    assert!(db.backlog_item(lost_child).unwrap().task.is_none());
    assert!(
        db.epic_started_part(follow.id).unwrap(),
        "a task that ran in the follow-up epic counts"
    );
}

#[test]
fn integrating_now_makes_the_dependants_of_the_epic_wait_for_its_follow_up_too() {
    let (mut db, _config) = store();
    let (ep, _) = shippable(&mut db);
    let rest = child(&mut db, ep, "Rest", "code", &[]);
    let after = shaped(
        &mut db,
        "After the epic",
        &ItemShape {
            after: vec![ep],
            ..ItemShape::default()
        },
    );
    let shipped = integrate(&mut db, ep).unwrap();
    let follow = shipped.follow_up.unwrap();
    assert_eq!(db.backlog_item(rest).unwrap().parent, Some(follow.id));
    let deps = db.backlog_item(after).unwrap().deps;
    assert!(deps.contains(&ep) && deps.contains(&follow.id), "{deps:?}");
}

#[test]
fn an_item_in_progress_on_a_default_branch_task_cannot_join_an_epic_with_a_branch() {
    let (mut db, config) = store();
    let (branched, _) = integration_child(&mut db);
    let plain = epic(&mut db);
    let loose = shaped(&mut db, "Loose", &ItemShape::default());
    let t = started(&mut db, &config, "t-loose");
    link(&mut db, loose, t.id);
    let refused = join(&mut db, loose, branched).unwrap_err().to_string();
    assert!(
        refused.contains("t-loose") && refused.contains(&format!("epic #{branched}")),
        "{refused}"
    );
    assert_eq!(db.backlog_item(loose).unwrap().parent, None);
    assert!(
        join(&mut db, loose, plain).is_ok(),
        "an epic with no branch takes it"
    );
    let waiting = shaped(&mut db, "Waiting", &ItemShape::default());
    assert!(
        join(&mut db, waiting, branched).is_ok(),
        "an item not started joins"
    );
}

#[test]
fn an_early_integration_child_waits_on_every_open_child_and_finishes_nobody() {
    let (mut db, config) = store();
    let ep = epic(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let own = child(&mut db, ep, "Re-plan", "explore", &[]);
    let explorer = started(&mut db, &config, "t-explorer");
    link(&mut db, own, explorer.id);
    db.record_epic_branch(ep, "me-sim", "epic-1-the-epic")
        .unwrap();
    let added = db
        .add_integration_child(
            ep,
            None,
            (&draft("Integrate epic"), integrate_plan()),
            "finished the epic",
            Actor::Tick,
        )
        .unwrap();
    let mut deps = added.deps.clone();
    deps.sort_unstable();
    assert_eq!(
        deps,
        vec![a, own],
        "every open child, the explorer's own too"
    );
    assert!(matches!(added.draft.status, BacklogStatus::Blocked(_)));
    assert_eq!(
        db.epic_branch(ep).unwrap().unwrap().integration_item,
        Some(added.id)
    );
    assert_eq!(
        db.backlog_item(own).unwrap().draft.status,
        BacklogStatus::InProgress,
        "the explorer child stays as it was"
    );
    let later = child(&mut db, ep, "Later", "code", &[]);
    assert!(
        db.backlog_item(added.id).unwrap().deps.contains(&later),
        "a child added later is awaited too"
    );
    let again = db.add_integration_child(
        ep,
        None,
        (&draft("Integrate epic"), integrate_plan()),
        "finished the epic",
        Actor::Tick,
    );
    assert!(
        matches!(again, Err(StoreError::BacklogAddRefused(_))),
        "{again:?}"
    );
}

#[test]
fn integrating_now_keeps_an_integration_child_that_has_not_started() {
    let (mut db, _config) = store();
    let ep = epic(&mut db);
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    let running = BacklogMove::new(
        Target::InProgress,
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[a]);
    let c = child(&mut db, ep, "C", "code", &[]);
    db.record_epic_branch(ep, "me-sim", "epic-1-the-epic")
        .unwrap();
    let early = db
        .add_integration_child(
            ep,
            None,
            (&draft("Integrate epic"), integrate_plan()),
            "finished the epic",
            Actor::Tick,
        )
        .unwrap();
    db.move_backlog_item(a, &running).unwrap();
    db.move_backlog_item(a, &finish).unwrap();
    let rest = draft("The epic, the rest");
    let shipped = db
        .integrate_epic_now(
            ep,
            (&draft("Integrate epic"), integrate_plan()),
            &rest,
            Actor::User,
        )
        .unwrap();
    assert!(shipped.reused);
    assert_eq!(
        shipped.integration.id, early.id,
        "no second integration child"
    );
    assert_eq!(
        shipped.moved,
        vec![b, c],
        "the integration child does not move"
    );
    assert_eq!(
        shipped.integration.deps,
        vec![a],
        "only the done stage is left"
    );
    assert_eq!(
        shipped.integration.draft.status,
        BacklogStatus::Backlog,
        "nothing left to wait on"
    );
    assert_eq!(shipped.integration.parent, Some(ep));
    assert_eq!(
        db.epic_branch(ep).unwrap().unwrap().integration_item,
        Some(early.id)
    );
    assert_eq!(
        db.backlog_item(b).unwrap().parent,
        Some(shipped.follow_up.unwrap().id)
    );
}

#[test]
fn integrating_now_refuses_an_integration_child_that_started_and_replaces_a_cancelled_one() {
    let (mut db, _config) = store();
    let ep = epic(&mut db);
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    let running = BacklogMove::new(
        Target::InProgress,
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    let a = child(&mut db, ep, "A", "code", &[]);
    db.record_epic_branch(ep, "me-sim", "epic-1-the-epic")
        .unwrap();
    let early = db
        .add_integration_child(
            ep,
            None,
            (&draft("Integrate epic"), integrate_plan()),
            "finished the epic",
            Actor::Tick,
        )
        .unwrap();
    db.move_backlog_item(a, &running).unwrap();
    db.move_backlog_item(a, &finish).unwrap();
    db.move_backlog_item(early.id, &running).unwrap();
    let rest = draft("The epic, the rest");
    let refused = db
        .integrate_epic_now(
            ep,
            (&draft("Integrate epic"), integrate_plan()),
            &rest,
            Actor::User,
        )
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains(&format!("#{}", early.id)) && refused.contains("started or is done"),
        "{refused}"
    );
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true)
        .with_reason(Some("the user dropped it"));
    db.move_backlog_item(early.id, &cancel).unwrap();
    let replaced = db
        .integrate_epic_now(
            ep,
            (&draft("Integrate epic"), integrate_plan()),
            &rest,
            Actor::User,
        )
        .unwrap();
    assert!(!replaced.reused);
    assert_ne!(replaced.integration.id, early.id);
}

#[test]
fn live_tasks_on_an_epic_branch_are_those_with_a_worktree_on_it_or_a_base_for_the_epic() {
    let (mut db, config) = store();
    let ep = epic(&mut db);
    let branch = "epic-1-the-epic";
    let on_branch = started(&mut db, &config, "t-branch");
    let based = started(&mut db, &config, "t-based");
    let elsewhere = started(&mut db, &config, "t-elsewhere");
    db.record_worktree(on_branch.id, "/w/branch", branch, Actor::Tick)
        .unwrap();
    db.record_worktree(elsewhere.id, "/w/other", "t-elsewhere", Actor::Tick)
        .unwrap();
    db.record_task_base(based.id, ep, branch, None).unwrap();
    let names = db.live_tasks_on_epic(ep, branch).unwrap();
    assert_eq!(
        names,
        vec![
            format!("me-sim-{}", on_branch.slug().as_str()),
            format!("me-sim-{}", based.slug().as_str())
        ]
    );
    db.drop_task(based.id, Actor::User).unwrap();
    assert_eq!(db.live_tasks_on_epic(ep, branch).unwrap().len(), 1);
    db.drop_task(on_branch.id, Actor::User).unwrap();
    assert_eq!(
        db.live_tasks_on_epic(ep, branch).unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn the_integration_childs_own_interrupted_tasks_are_no_second_integrator_but_others_are() {
    let (mut db, config) = store();
    let (ep, integration) = integration_child(&mut db);
    let branch = format!("epic-x-{ep}");
    let own = started(&mut db, &config, "t-own");
    let other = started(&mut db, &config, "t-other");
    db.record_worktree(own.id, "/w/own", &branch, Actor::Tick)
        .unwrap();
    db.record_worktree(other.id, "/w/other", &branch, Actor::Tick)
        .unwrap();
    assert_eq!(db.live_tasks_on_epic(ep, &branch).unwrap().len(), 2);
    assert!(matches!(
        db.claim_epic_child(integration, 0, Actor::Tick).unwrap(),
        EpicClaim::Claimed(_)
    ));
    let link = BacklogMove {
        link: Some(own.id),
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Headwork,
            Actor::Tick,
            true,
        )
    };
    db.move_backlog_item(integration, &link).unwrap();
    let lost = Trigger::ProcessLost {
        machine: headwork_core::MachineMode::Normal,
    };
    for task in [own.id, other.id] {
        db.transition(task, &lost, Actor::Tick).unwrap();
        assert_eq!(
            db.task(task).unwrap().state,
            headwork_core::TaskState::Interrupted
        );
    }
    assert_eq!(
        db.live_tasks_on_epic(ep, &branch).unwrap(),
        vec![format!("me-sim-{}", other.slug().as_str())],
        "the integrator's own interrupted task is left out, another task's is not"
    );
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some("lost".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    db.move_backlog_item(integration, &block).unwrap();
    assert_eq!(
        db.live_tasks_on_epic(ep, &branch).unwrap().len(),
        1,
        "still left out after its link ended: its moves remember it"
    );
}

#[test]
fn a_cancelled_stage_is_released_by_the_integration_child_without_a_dep_cancelled_block() {
    let (mut db, _) = store();
    let (ep, integration) = integration_child(&mut db);
    let a = child(&mut db, ep, "A", "code", &[]);
    let b = child(&mut db, ep, "B", "code", &[]);
    assert_eq!(db.backlog_item(integration).unwrap().deps, vec![a, b]);
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(a, &cancel).unwrap();
    let held = db.backlog_item(integration).unwrap();
    assert_eq!(
        held.deps,
        vec![b],
        "the cancelled stage is no longer awaited"
    );
    assert_eq!(
        held.draft.status.block().map(|block| block.reason),
        Some(BlockReason::Depends)
    );
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(b, &finish).unwrap();
    assert_eq!(
        db.backlog_item(integration).unwrap().draft.status,
        BacklogStatus::Backlog,
        "it settles back once every other stage is done"
    );
    assert!(
        events_of(&db, "backlog-moved")
            .iter()
            .all(|event| event.data["blocked_reason"] != "dep_cancelled"),
        "the integration child never passed through dep_cancelled"
    );
    let facts = db.epic_facts(ep, true, |_, _| None).unwrap();
    assert!(facts.children.iter().all(|child| {
        child
            .status
            .block()
            .is_none_or(|block| block.reason != BlockReason::DepCancelled)
    }));
}

#[test]
fn a_plan_is_confirmed_only_by_a_done_plan_complete_re_plan_after_the_last_stage() {
    let (mut db, _) = store();
    let (ep, _) = integration_child(&mut db);
    let stage = child(&mut db, ep, "Stage", "code", &[]);
    let finish = BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    db.move_backlog_item(stage, &finish).unwrap();
    let confirmed = |db: &Store| db.epic_facts(ep, true, |_, _| None).unwrap().plan_confirmed;
    assert!(!confirmed(&db));
    let shape = ItemShape {
        parent: Some(ep),
        plan: ItemPlan {
            task_kind: Some(EXPLORE_KIND.to_owned()),
            brief: Some("Goal: re-plan".to_owned()),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let replan = |db: &mut Store, causes: &[headwork_store::ReplanRow]| {
        db.add_epic_replan(
            &headwork_store::NewReplan {
                epic: ep,
                draft: &draft("Re-plan"),
                shape: &shape,
                reason: "why",
                causes,
            },
            |_, _| None,
            Actor::Tick,
        )
        .unwrap()
        .unwrap()
        .id
    };
    let by_block = replan(
        &mut db,
        &[headwork_store::ReplanRow {
            item: stage,
            event: None,
        }],
    );
    db.move_backlog_item(by_block, &finish).unwrap();
    assert!(
        !confirmed(&db),
        "a done block re-plan does not confirm the plan"
    );
    let by_plan = replan(&mut db, &[]);
    assert!(!confirmed(&db), "an open plan-complete re-plan does not");
    db.move_backlog_item(by_plan, &finish).unwrap();
    assert!(confirmed(&db));
    child(&mut db, ep, "Later", "code", &[]);
    assert!(
        !confirmed(&db),
        "a stage added after the re-plan makes the answer stale"
    );
}

#[test]
fn an_epic_is_plain_until_it_opts_in_and_the_flag_reads_into_the_item_and_the_view() {
    let (mut db, _) = store();
    let ep = epic(&mut db);
    assert!(!db.epic_integration(ep).unwrap(), "plain by default");
    assert!(!db.backlog_item(ep).unwrap().integration);
    db.set_epic_integration(ep, true).unwrap();
    assert!(db.epic_integration(ep).unwrap());
    assert!(
        db.backlog_item(ep).unwrap().integration,
        "read into the item"
    );
    assert!(db.item_view(ep).unwrap().integration, "read into the view");
    db.set_epic_integration(ep, false).unwrap();
    assert!(
        !db.epic_integration(ep).unwrap(),
        "back to plain before any part"
    );
}

#[test]
fn the_integration_flag_is_refused_on_an_item_and_once_the_epic_has_a_branch_or_a_started_part() {
    let (mut db, config) = store();
    let plain = shaped(&mut db, "Not an epic", &ItemShape::default());
    let refusal = db
        .set_epic_integration(plain, true)
        .unwrap_err()
        .to_string();
    assert!(refusal.contains("not an epic"), "{refusal}");
    assert!(
        matches!(
            db.set_epic_integration(9999, true),
            Err(StoreError::UnknownBacklogItem(9999))
        ),
        "no such item"
    );
    assert!(
        !db.epic_integration(plain).unwrap(),
        "an item never reads on"
    );

    let started_epic = epic(&mut db);
    let part = child(&mut db, started_epic, "Part", "code", &[]);
    db.set_epic_integration(started_epic, true).unwrap();
    let t = started(&mut db, &config, "t-flag");
    link(&mut db, part, t.id);
    let refusal = db
        .set_epic_integration(started_epic, false)
        .unwrap_err()
        .to_string();
    assert!(refusal.contains("first part start"), "{refusal}");
    db.set_epic_integration(started_epic, true).unwrap();

    let branched = epic(&mut db);
    db.record_epic_branch(branched, "demo", "epic-x-branched")
        .unwrap();
    let refusal = db
        .set_epic_integration(branched, true)
        .unwrap_err()
        .to_string();
    assert!(
        refusal.contains("already has its integration branch"),
        "{refusal}"
    );
}

#[test]
fn migration_0058_sets_the_flag_for_epics_that_already_have_a_branch() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let before = headwork_store::MIGRATIONS
        .iter()
        .position(|sql| sql.contains("ADD COLUMN integration INTEGER"))
        .unwrap();
    for (number, sql) in headwork_store::MIGRATIONS.iter().take(before).enumerate() {
        conn.execute_batch(sql).unwrap();
        conn.pragma_update(None, "user_version", i64::try_from(number + 1).unwrap())
            .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO projects (name, main_path, config_hash) VALUES ('demo', 'S:/demo', 'h');
         INSERT INTO backlog_items (id, project, text, status, owner, position, kind, created_at, updated_at)
             VALUES (1, 'demo', 'on a branch', 'in_progress', 'agent', 1, 'epic', 'now', 'now'),
                    (2, 'demo', 'branchless', 'in_progress', 'agent', 2, 'epic', 'now', 'now'),
                    (3, 'demo', 'an item', 'backlog', 'agent', 3, 'item', 'now', 'now');
         INSERT INTO epic_branches (epic_id, project, branch, created_at) VALUES (1, 'demo', 'epic-1', 'now');",
    )
    .unwrap();
    headwork_store::migrate(&mut conn).unwrap();
    let flags: Vec<(i64, i64)> = conn
        .prepare("SELECT id, integration FROM backlog_items ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(flags, [(1, 1), (2, 0), (3, 0)]);
}

#[test]
fn an_early_claim_stops_at_the_in_progress_limit() {
    let (mut db, config) = store();
    let (_, a, b, _) = code_done_pair(&mut db, &config);
    db.set_column_limit(
        headwork_core::wip::ColumnKey::InProgress,
        std::num::NonZeroU32::MIN,
        Actor::User,
    )
    .unwrap();
    assert!(
        matches!(
            db.claim_epic_child_early(b, a, 0, Actor::Tick).unwrap(),
            EpicClaim::Skipped(_)
        ),
        "the dependency already fills the column"
    );
    db.clear_column_limit(headwork_core::wip::ColumnKey::InProgress, Actor::User)
        .unwrap();
    assert!(matches!(
        db.claim_epic_child_early(b, a, 0, Actor::Tick).unwrap(),
        EpicClaim::Claimed(_)
    ));
}
