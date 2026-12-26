//! A task and the link to its backlog item are made in one transaction: of two starters over two connections the second
//! creates nothing and hears which task works on the item, and what a task needs on disk is there before anyone sees it.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::time::Duration;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, MoveVia, Target,
    TaskHolds,
};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, PermissionMode, ProjectName, Slug, TaskRequest, TaskShape,
};
use headwork_store::{
    AnalysisClaim, BacklogMove, NewTask, Store, StoreError, Task, TaskItem, TaskStart,
};

fn config() -> Config {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap()
}

fn draft(text: &str) -> BacklogDraft {
    BacklogDraft {
        project: "me-sim".to_owned(),
        section: None,
        text: text.to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    }
}

fn new_task(slug: &str) -> NewTask {
    NewTask {
        loop_spec: None,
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
        shape: TaskShape::Lead,
        holds: TaskHolds::default(),
    }
}

fn add(store: &mut Store, text: &str) -> i64 {
    store
        .add_backlog_item(&draft(text), Actor::User)
        .unwrap()
        .id
}

/// Who starts an item, and why.
type Starter = (Actor, MoveVia);

const USER: Starter = (Actor::User, MoveVia::Analyze);
const RUNNER: Starter = (Actor::Tick, MoveVia::Analyze);
const START_NOW: Starter = (Actor::User, MoveVia::StartNow);
const RETRY: Starter = (Actor::User, MoveVia::Spawn);

fn start_with(
    store: &mut Store,
    item: i64,
    slug: &str,
    (by, via): Starter,
    prepare: impl FnOnce() -> Result<(), StoreError>,
) -> Result<Task, StoreError> {
    let mover = if by == Actor::User {
        BacklogActor::User
    } else {
        BacklogActor::Headwork
    };
    let task = new_task(slug);
    let start = TaskStart {
        task: &task,
        item: TaskItem::Start {
            id: item,
            start: BacklogMove::new(Target::InProgress, mover, by, true).with_via(via),
        },
        explores: None,
    };
    store.create_task_on(&config(), &start, by, prepare)
}

fn start(store: &mut Store, item: i64, slug: &str, who: Starter) -> Result<Task, StoreError> {
    start_with(store, item, slug, who, || Ok(()))
}

#[test]
fn of_two_starters_of_one_item_the_second_makes_nothing_and_hears_who_works_on_it() {
    for (first, second) in [
        (USER, RUNNER),
        (RUNNER, USER),
        (START_NOW, RUNNER),
        (RUNNER, START_NOW),
        (START_NOW, START_NOW),
        (RETRY, RETRY),
    ] {
        for same_slug in [true, false] {
            let dir = common::tempdir();
            let path = dir.path().join("state.db");
            let mut one = Store::open(&path).unwrap();
            one.sync_projects(&config()).unwrap();
            let item = add(&mut one, "Raced work");
            if first == RETRY {
                let lost = BacklogMove::new(
                    Target::Blocked {
                        reason: BlockReason::TaskLost,
                        note: None,
                    },
                    BacklogActor::Headwork,
                    Actor::Tick,
                    true,
                );
                start(&mut one, item, "lost", RUNNER).unwrap();
                one.move_backlog_item(item, &lost).unwrap();
            }
            let other = path.clone();
            let slug = if same_slug { "winner" } else { "loser" };
            let mut racer = None;
            let won = start_with(&mut one, item, "winner", first, || {
                racer = Some(std::thread::spawn(move || {
                    let mut two = Store::open(&other).unwrap();
                    let mut prepared = false;
                    let answer = start_with(&mut two, item, slug, second, || {
                        prepared = true;
                        Ok(())
                    });
                    (answer.map(|task| task.id), prepared)
                }));
                std::thread::sleep(Duration::from_millis(50));
                Ok(())
            })
            .unwrap();
            let (lost, prepared) = racer.unwrap().join().unwrap();
            let why = lost.unwrap_err().to_string();
            assert!(
                why.contains("task me-sim-winner already works on it"),
                "{first:?} before {second:?}: {why}"
            );
            assert!(!prepared, "no brief is written for the loser");
            let linked = one.backlog_item(item).unwrap();
            assert_eq!(linked.draft.status, BacklogStatus::InProgress);
            assert_eq!(linked.task.map(|task| task.id), Some(won.id.0));
            assert!(one.find_task("me-sim-loser").unwrap().is_none(), "no task");
        }
    }
}

#[test]
fn nobody_sees_the_task_before_it_is_prepared_and_a_failed_preparation_undoes_all() {
    let dir = common::tempdir();
    let path = dir.path().join("state.db");
    let mut store = Store::open(&path).unwrap();
    store.sync_projects(&config()).unwrap();
    let item = add(&mut store, "Prepared work");
    let reader = Store::open(&path).unwrap();
    start_with(&mut store, item, "ready", USER, || {
        assert!(reader.queued()?.is_empty(), "not in the queue yet");
        Err(StoreError::OutOfRange(7))
    })
    .unwrap_err();
    assert!(store.find_task("me-sim-ready").unwrap().is_none());
    assert_eq!(
        store.backlog_item(item).unwrap().draft.status,
        BacklogStatus::Backlog,
        "as it was"
    );
    start(&mut store, item, "ready", USER).unwrap();
    assert_eq!(reader.queued().unwrap().len(), 1, "now it may start");
}

#[test]
fn a_refused_task_leaves_its_item_alone() {
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config()).unwrap();
    let first = add(&mut store, "First");
    let second = add(&mut store, "Second");
    start(&mut store, first, "taken", USER).unwrap();
    start(&mut store, second, "taken", USER).unwrap_err();
    let item = store.backlog_item(second).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::Backlog);
    assert!(item.task.is_none());
}

#[test]
fn a_task_gets_an_item_of_its_own_in_the_same_step() {
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config()).unwrap();
    let (task, own) = (new_task("alone"), draft("Lonely work"));
    let start = TaskStart {
        task: &task,
        item: TaskItem::Own(&own),
        explores: None,
    };
    let task = store
        .create_task_on(&config(), &start, Actor::User, || Ok::<(), StoreError>(()))
        .unwrap();
    let items = store.backlog_items_of_task(task.id).unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0].draft.text, "Lonely work");
    assert_eq!(items[0].draft.status, BacklogStatus::InProgress);
}

#[test]
fn the_analyzer_cap_holds_when_the_user_starts_one_after_the_runner_s_claim() {
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config()).unwrap();
    let claimed = add(&mut store, "Claimed idea");
    let chosen = add(&mut store, "The user's idea");
    assert_eq!(
        store.claim_analysis(claimed, 1, Actor::Tick).unwrap(),
        AnalysisClaim::Claimed
    );
    let runner = BacklogMove::new(
        Target::InProgress,
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    )
    .with_via(MoveVia::Analyze)
    .with_analyzer_cap(1);
    let own = store.check_backlog_move(claimed, &runner);
    assert!(
        own.is_ok(),
        "its own claim does not stand in its way: {own:?}"
    );
    start(&mut store, chosen, "chosen", USER).unwrap();
    let why = store
        .check_backlog_move(claimed, &runner)
        .unwrap_err()
        .to_string();
    assert!(why.contains("max_analyzers 1"), "{why}");
}

#[test]
fn a_claim_given_back_frees_its_slot_and_its_item() {
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config()).unwrap();
    let item = add(&mut store, "Claimed idea");
    for _ in 0..2 {
        assert_eq!(
            store.claim_analysis(item, 1, Actor::Tick).unwrap(),
            AnalysisClaim::Claimed
        );
        assert_eq!(store.analyzers_holding().unwrap(), 1, "held");
        store.release_analysis_claim(item, Actor::Tick).unwrap();
        assert_eq!(store.analyzers_holding().unwrap(), 0, "free");
    }
}
