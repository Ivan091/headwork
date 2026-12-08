//! The idea flow in the store (`docs/backlog.md`, section 15): the analyze move, the analyzer's end into the analysis
//! block, a later, the bare start an unanalyzed item is refused, `item_analyzed`, `is_analyzer` and `make_epic`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogOwner, BacklogStatus, Block, BlockReason,
    ItemKind, MoveVia, ReturnTo, Target, parse,
};
use headwork_core::lifecycle::{CleanupFacts, MergePolicy, MergeSource, SessionFacts, WorktreeEnd};
use headwork_core::{
    Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest, TaskState, Trigger,
};
use headwork_store::{
    BacklogMove, EVENT_BACKLOG_KIND, EVENT_BACKLOG_MOVED, EventFilter, ItemShape, NewTask, Store,
    StoreError, Task, TaskId,
};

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

fn add(store: &mut Store, text: &str, shape: &ItemShape) -> i64 {
    store
        .add_backlog_item_shaped(
            &draft(text),
            Actor::Orchestrator,
            BacklogActor::Orchestrator,
            None,
            shape,
        )
        .unwrap()
        .id
}

fn plain(store: &mut Store, text: &str) -> i64 {
    add(store, text, &ItemShape::default())
}

fn epic(store: &mut Store, text: &str) -> i64 {
    add(
        store,
        text,
        &ItemShape {
            kind: Some(ItemKind::Epic),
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
            Actor::Orchestrator,
        )
        .unwrap()
}

fn start(via: MoveVia, link: Option<TaskId>) -> BacklogMove<'static> {
    BacklogMove {
        link,
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Orchestrator,
            Actor::Orchestrator,
            true,
        )
        .with_via(via)
    }
}

fn analyze(store: &mut Store, config: &Config, id: i64, slug: &str) -> Task {
    let analyzer = task(store, config, slug);
    store
        .set_task_epic(analyzer.id, id, Actor::Orchestrator)
        .unwrap();
    store
        .move_backlog_item(id, &start(MoveVia::Analyze, Some(analyzer.id)))
        .unwrap();
    analyzer
}

fn close(store: &mut Store, task: &Task, first: &[Trigger]) {
    for trigger in first {
        store
            .transition(task.id, trigger, Actor::Orchestrator)
            .unwrap();
    }
    store
        .transition(
            task.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
}

fn to_merged(store: &mut Store, worker: &Task) {
    store.start_task(worker.id, Actor::Tick).unwrap();
    for trigger in [
        Trigger::SessionStarted(SessionFacts {
            session_matches: true,
            launcher_alive: true,
        }),
        Trigger::ReviewOpened { repo_allowed: true },
        Trigger::Merged {
            source: MergeSource::GitHost,
            policy: MergePolicy::Deliver,
        },
    ] {
        store.transition(worker.id, &trigger, Actor::Tick).unwrap();
    }
    assert_eq!(
        store.task(worker.id).unwrap().state,
        TaskState::Merged,
        "merged"
    );
}

fn refusal(result: Result<BacklogItem, StoreError>) -> String {
    match result {
        Err(StoreError::BacklogRefused { reason, .. }) => reason,
        other => format!("not a refusal: {other:?}"),
    }
}

fn kinds(store: &Store, item: i64) -> Vec<String> {
    store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EVENT_BACKLOG_MOVED && event.data["item"] == item)
        .map(|event| event.data["kind"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn in_review(name: &str) -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason: BlockReason::Decision,
        note: Some(format!("analysis ready: task {name} ended")),
        before: ReturnTo::InProgress,
    })
}

#[test]
fn a_bare_start_of_an_unanalyzed_item_is_refused_and_a_spawn_passes() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Fresh idea");
    assert!(!store.item_analyzed(id).unwrap());
    let bare = store.move_backlog_item(id, &start(MoveVia::Plain, None));
    assert!(refusal(bare).contains("never analyzed"));
    let worker = task(&mut store, &config, "spawned");
    let spawned = store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    assert_eq!(spawned.draft.status, BacklogStatus::InProgress);
    let other = plain(&mut store, "Runner claim");
    let claim = BacklogMove::new(
        Target::InProgress,
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    assert!(
        store.move_backlog_item(other, &claim).is_ok(),
        "headwork passes as today"
    );
}

#[test]
fn an_epic_child_and_a_for_you_item_count_as_analyzed() {
    let (mut store, _) = store();
    let big = epic(&mut store, "Big epic");
    let child = add(
        &mut store,
        "A child",
        &ItemShape {
            parent: Some(big),
            ..ItemShape::default()
        },
    );
    assert!(store.item_analyzed(child).unwrap());
    assert!(!store.item_analyzed(big).unwrap());
    let mine = store
        .add_backlog_item(
            &BacklogDraft {
                owner: BacklogOwner::User,
                ..draft("Mine")
            },
            Actor::User,
        )
        .unwrap()
        .id;
    assert!(store.item_analyzed(mine).unwrap());
    assert!(
        store
            .move_backlog_item(mine, &start(MoveVia::Plain, None))
            .is_ok()
    );
}

#[test]
fn analyze_links_the_analyzer_and_its_close_blocks_the_item_for_review() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Idea to weigh");
    let analyzer = analyze(&mut store, &config, id, "idea-1");
    let item = store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert_eq!(item.task.map(|task| task.id), Some(analyzer.id.0));
    assert!(store.is_analyzer(id, analyzer.id).unwrap());
    assert_eq!(store.task(analyzer.id).unwrap().epic, Some(id));
    close(&mut store, &analyzer, &[Trigger::ForceClose]);
    let item = store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, in_review("me-sim-idea-1"));
    assert_eq!(item.task, None, "the analysis block ends the link");
    assert_eq!(kinds(&store, id), ["analyze", "analysis"]);
    assert!(store.item_analyzed(id).unwrap());
    assert!(store.analysis_blocked(id).unwrap());
}

#[test]
fn a_merged_analyzer_blocks_its_epic_for_review_and_never_releases_it() {
    let (mut store, config) = store();
    let id = epic(&mut store, "Epic to weigh");
    let analyzer = analyze(&mut store, &config, id, "idea-2");
    assert!(store.analysis_unfinished(analyzer.id).unwrap());
    to_merged(&mut store, &analyzer);
    assert!(
        !store.analysis_unfinished(analyzer.id).unwrap(),
        "the merge blocked the item, so the merged-grace close is never held"
    );
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        in_review("me-sim-idea-2")
    );
    close(&mut store, &analyzer, &[Trigger::ForceClose]);
    let item = store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.status,
        in_review("me-sim-idea-2"),
        "the close moves it no more"
    );
    assert_eq!(kinds(&store, id), ["analyze", "analysis"]);
}

#[test]
fn a_dropped_analyzer_loses_its_item_and_a_re_analysis_takes_it_back() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Lost idea");
    let analyzer = analyze(&mut store, &config, id, "idea-3");
    store.drop_task(analyzer.id, Actor::Orchestrator).unwrap();
    let item = store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.status.block().map(|block| block.reason),
        Some(BlockReason::TaskLost)
    );
    assert!(!store.item_analyzed(id).unwrap(), "a lost analysis is none");
    let again = analyze(&mut store, &config, id, "idea-3-2");
    assert!(store.is_analyzer(id, again.id).unwrap());
    assert!(
        store.is_analyzer(id, analyzer.id).unwrap(),
        "the first analyze is still logged"
    );
    assert_eq!(kinds(&store, id), ["analyze", "block", "analyze"]);
}

#[test]
fn a_task_linked_by_a_start_is_no_analyzer_and_its_end_finishes_the_item() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Worked idea");
    let worker = task(&mut store, &config, "worker");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    assert!(!store.is_analyzer(id, worker.id).unwrap());
    close(&mut store, &worker, &[Trigger::ForceClose]);
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::Done
    );
}

#[test]
fn a_later_parks_an_item_in_review_and_a_re_analysis_starts_from_the_block() {
    let (mut store, config) = store();
    let parked = plain(&mut store, "Park it");
    let analyzer = analyze(&mut store, &config, parked, "idea-4");
    close(&mut store, &analyzer, &[Trigger::ForceClose]);
    let later = BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true);
    let item = store.move_backlog_item(parked, &later).unwrap();
    assert_eq!(
        (item.draft.status, item.task),
        (BacklogStatus::Backlog, None)
    );
    assert_eq!(
        kinds(&store, parked).last().map(String::as_str),
        Some("later")
    );
    assert!(
        store
            .move_backlog_item(parked, &start(MoveVia::Plain, None))
            .is_ok(),
        "analyzed once, a bare start passes"
    );
    let again = plain(&mut store, "Weigh again");
    let first = analyze(&mut store, &config, again, "idea-5");
    close(&mut store, &first, &[Trigger::ForceClose]);
    let second = analyze(&mut store, &config, again, "idea-5-2");
    assert_eq!(
        store.backlog_item(again).unwrap().draft.status,
        BacklogStatus::InProgress
    );
    assert!(store.is_analyzer(again, second.id).unwrap());
    let refused = store.move_backlog_item(again, &later);
    assert!(
        refusal(refused).contains("may not move"),
        "an item in progress is not parked"
    );
}

#[test]
fn an_unblock_of_an_analysis_block_takes_the_item_back_to_in_progress() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Approve it");
    let analyzer = analyze(&mut store, &config, id, "idea-6");
    close(&mut store, &analyzer, &[Trigger::ForceClose]);
    let unblock = BacklogMove::new(Target::Unblock, BacklogActor::User, Actor::User, true);
    let item = store.move_backlog_item(id, &unblock).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert!(!store.analysis_blocked(id).unwrap());
    let worker = task(&mut store, &config, "item-6-approve-it");
    let relinked = store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    assert_eq!(relinked.task.map(|task| task.id), Some(worker.id.0));
}

#[test]
fn a_decision_block_by_hand_is_no_analysis_block() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Decide it");
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::Decision,
            note: Some("ask the user".to_owned()),
        },
        BacklogActor::User,
        Actor::User,
        true,
    );
    store.move_backlog_item(id, &block).unwrap();
    assert!(!store.analysis_blocked(id).unwrap());
    assert!(!store.item_analyzed(id).unwrap());
    let later = BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true);
    assert!(
        refusal(store.move_backlog_item(id, &later)).contains("may not move"),
        "a later parks only an analysis block"
    );
}

#[test]
fn only_the_analyzer_makes_its_item_an_epic_once_while_it_runs() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Split me");
    let stranger = task(&mut store, &config, "stranger");
    let analyzer = analyze(&mut store, &config, id, "idea-7");
    assert!(refusal(store.make_epic(id, stranger.id, Actor::Worker)).contains("only its analyzer"));
    let made = store.make_epic(id, analyzer.id, Actor::Worker).unwrap();
    assert_eq!(made.kind, ItemKind::Epic);
    let logged = store
        .events(EventFilter {
            task: Some(analyzer.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == EVENT_BACKLOG_KIND)
        .unwrap();
    assert_eq!(
        logged.data,
        serde_json::json!({ "item": id, "from": "item", "to": "epic", "task": analyzer.id.0 })
    );
    assert!(refusal(store.make_epic(id, analyzer.id, Actor::Worker)).contains("epic already"));
    let child = add(
        &mut store,
        "Its child",
        &ItemShape {
            parent: Some(id),
            ..ItemShape::default()
        },
    );
    assert!(refusal(store.make_epic(child, analyzer.id, Actor::Worker)).contains("child"));
    let idle = plain(&mut store, "Not analyzed");
    assert!(
        refusal(store.make_epic(idle, analyzer.id, Actor::Worker)).contains("not under analysis")
    );
}

#[test]
fn an_analyzer_s_item_is_recorded_on_its_task_for_a_plain_item_but_never_for_a_child() {
    let (mut store, config) = store();
    let big = epic(&mut store, "Holder");
    let child = add(
        &mut store,
        "Child",
        &ItemShape {
            parent: Some(big),
            ..ItemShape::default()
        },
    );
    let id = plain(&mut store, "Loose");
    let analyzer = task(&mut store, &config, "idea-8");
    store
        .set_task_epic(analyzer.id, id, Actor::Orchestrator)
        .unwrap();
    assert_eq!(store.task(analyzer.id).unwrap().epic, Some(id));
    let other = task(&mut store, &config, "idea-9");
    let refused = store.set_task_epic(other.id, child, Actor::Orchestrator);
    assert!(
        matches!(&refused, Err(StoreError::BacklogRefused { reason, .. }) if reason.contains("not an epic")),
        "{refused:?}"
    );
}

#[test]
fn a_churn_block_is_no_analysis_block_and_refuses_a_later() {
    let (mut store, _) = store();
    let id = epic(&mut store, "Churning epic");
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, None))
        .unwrap();
    store.block_epic_churn(id, 3, Actor::Tick).unwrap().unwrap();
    assert!(!store.analysis_blocked(id).unwrap());
    let later = BacklogMove::new(
        Target::Backlog,
        BacklogActor::Orchestrator,
        Actor::Orchestrator,
        true,
    );
    assert!(
        refusal(store.move_backlog_item(id, &later)).contains("may not move"),
        "a churn block is the runner's, not a review"
    );
}

#[test]
fn analyzed_stays_true_for_good_through_text_edits_a_cancel_and_a_reopen() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Lasting idea");
    let analyzer = analyze(&mut store, &config, id, "idea-10");
    close(&mut store, &analyzer, &[Trigger::ForceClose]);
    let later = BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true);
    store.move_backlog_item(id, &later).unwrap();
    store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                text: Some("A new wording".to_owned()),
                ..headwork_store::BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    store.move_backlog_item(id, &cancel).unwrap();
    store.move_backlog_item(id, &later).unwrap();
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    assert!(
        store.item_analyzed(id).unwrap(),
        "the analysis is never forgotten"
    );
    assert!(
        store
            .move_backlog_item(id, &start(MoveVia::Plain, None))
            .is_ok(),
        "a bare start passes after a reopen"
    );
}

#[test]
fn an_analyzer_is_unfinished_while_its_item_is_under_analysis_and_a_plain_worker_never_is() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Weigh me");
    let analyzer = analyze(&mut store, &config, id, "idea-9");
    assert!(store.analysis_unfinished(analyzer.id).unwrap());
    let ready = BacklogMove {
        actor_task: Some(analyzer.id),
        ..BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some("analysis ready: single".to_owned()),
            },
            BacklogActor::Worker,
            Actor::Worker,
            true,
        )
        .with_via(MoveVia::Analysis)
    };
    store.move_backlog_item(id, &ready).unwrap();
    assert!(
        !store.analysis_unfinished(analyzer.id).unwrap(),
        "the analysis block ends it"
    );
    let other = plain(&mut store, "Worked");
    let worker = task(&mut store, &config, "worker-9");
    store
        .move_backlog_item(other, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    assert!(!store.analysis_unfinished(worker.id).unwrap());
}
