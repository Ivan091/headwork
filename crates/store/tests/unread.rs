//! Unread results: the column, the query, and marking read and unread.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, MoveVia, OutputKind, Target, parse,
};
use headwork_core::{Actor, AskKind, Config, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{
    AskId, BacklogMove, EVENT_ITEM_READ, EVENT_ITEM_UNREAD, EventFilter, ItemShape, MIGRATIONS,
    NewAsk, NewOutput, NewTask, Store, Task,
};

fn config() -> Config {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap()
}

fn store() -> Store {
    let config = config();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    store
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = parse(&format!("## me-sim\n\n- [ ] {text}\n"))
        .items
        .remove(0);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn add(store: &mut Store, text: &str) -> i64 {
    store
        .add_backlog_item_shaped(
            &draft(text),
            Actor::Orchestrator,
            BacklogActor::Orchestrator,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id
}

fn finish(store: &mut Store, id: i64) {
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
}

fn finish_linked(store: &mut Store, id: i64) {
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true),
        )
        .unwrap();
}

fn store_output(store: &mut Store, item: i64, kind: OutputKind, title: &str, by: &str) {
    store
        .add_output(
            &NewOutput {
                item_id: item,
                task_id: None,
                kind,
                title,
                body: "body",
                url: None,
                path: None,
                meta: None,
                created_by: by,
            },
            Actor::Orchestrator,
        )
        .unwrap();
}

fn ids(store: &Store) -> Vec<i64> {
    store
        .unread_results()
        .unwrap()
        .iter()
        .map(|result| result.item)
        .collect()
}

#[test]
fn the_fifty_second_migration_is_listed() {
    assert!(MIGRATIONS.len() >= 52, "the go migration is listed");
}

#[test]
fn an_item_is_unread_only_when_done_with_an_orchestrator_result() {
    let mut store = store();
    let open = add(&mut store, "Open");
    let done = add(&mut store, "Done");
    let worker_only = add(&mut store, "Worker report");
    for item in [open, done, worker_only] {
        store_output(
            &mut store,
            item,
            OutputKind::Report,
            "Report",
            if item == worker_only {
                "some-task"
            } else {
                "orchestrator"
            },
        );
    }
    finish(&mut store, done);
    finish(&mut store, worker_only);
    assert_eq!(ids(&store), vec![done]);
    assert_eq!(store.backlog_item(done).unwrap().results_read_at, None);
    assert_eq!(store.item_view(done).unwrap().unread, 1);
    assert_eq!(store.digest_unread().unwrap()[0].item, done);
}

#[test]
fn marking_read_hides_it_and_a_new_output_or_marking_unread_shows_it_again() {
    let mut store = store();
    let item = add(&mut store, "Explored");
    store_output(
        &mut store,
        item,
        OutputKind::Report,
        "First",
        "orchestrator",
    );
    finish(&mut store, item);
    assert_eq!(
        store.mark_results_read(item, Actor::User).unwrap(),
        vec![item]
    );
    assert!(ids(&store).is_empty(), "read");
    assert!(store.backlog_item(item).unwrap().results_read_at.is_some());
    std::thread::sleep(std::time::Duration::from_millis(5));
    store_output(
        &mut store,
        item,
        OutputKind::Plan,
        "Later plan",
        "orchestrator",
    );
    assert_eq!(ids(&store), vec![item], "a newer output");
    store.mark_all_results_read(Actor::User).unwrap();
    assert!(ids(&store).is_empty(), "all read");
    store.mark_results_unread(item, Actor::User).unwrap();
    assert_eq!(ids(&store), vec![item], "marked unread");
    let kinds: Vec<String> = store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .filter(|kind| kind == EVENT_ITEM_READ || kind == EVENT_ITEM_UNREAD)
        .collect();
    assert_eq!(
        kinds,
        vec![EVENT_ITEM_READ, EVENT_ITEM_READ, EVENT_ITEM_UNREAD]
    );
}

fn explore_task(store: &mut Store, config: &Config, slug: &str) -> Task {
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

fn link(store: &mut Store, item: i64, worker: &Task) {
    store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(worker.id),
                ..BacklogMove::new(
                    Target::InProgress,
                    BacklogActor::Orchestrator,
                    Actor::Orchestrator,
                    true,
                )
                .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
}

fn open_ask(store: &mut Store, worker: Option<&Task>) -> AskId {
    store
        .open_ask(
            &NewAsk {
                task_id: worker.map(|task| task.id),
                session_id: None,
                kind: AskKind::Question,
                question: "Go?".to_owned(),
                options: vec!["Go".to_owned(), "Stop".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap()
}

#[test]
fn a_user_answer_marks_the_item_read_and_a_later_report_flips_it_back() {
    let (mut store, config) = (store(), config());
    let item = add(&mut store, "Explored");
    let explorer = explore_task(&mut store, &config, "explorer");
    link(&mut store, item, &explorer);
    store_output(
        &mut store,
        item,
        OutputKind::Report,
        "Findings",
        "orchestrator",
    );
    let ask = open_ask(&mut store, Some(&explorer));
    store.answer_ask(ask, "Go", Actor::Hook).unwrap();
    finish_linked(&mut store, item);
    assert!(ids(&store).is_empty(), "the answer read it");
    assert!(store.backlog_item(item).unwrap().results_read_at.is_some());
    std::thread::sleep(std::time::Duration::from_millis(5));
    store_output(
        &mut store,
        item,
        OutputKind::Report,
        "Later",
        "orchestrator",
    );
    assert_eq!(ids(&store), vec![item], "a later report is unread again");
}

#[test]
fn a_tick_settled_answer_and_an_ask_with_no_item_mark_nothing() {
    let (mut store, config) = (store(), config());
    let item = add(&mut store, "Explored");
    let bystander = add(&mut store, "Bystander");
    let explorer = explore_task(&mut store, &config, "explorer");
    link(&mut store, item, &explorer);
    finish_linked(&mut store, item);
    finish(&mut store, bystander);
    let settled = open_ask(&mut store, Some(&explorer));
    store
        .answer_ask(settled, "headwork: settled as kept", Actor::Tick)
        .unwrap();
    let tick_answer = open_ask(&mut store, Some(&explorer));
    store.answer_ask(tick_answer, "Go", Actor::Tick).unwrap();
    let unlinked = open_ask(&mut store, None);
    store.answer_ask(unlinked, "Go", Actor::User).unwrap();
    assert_eq!(store.backlog_item(item).unwrap().results_read_at, None);
    assert_eq!(store.backlog_item(bystander).unwrap().results_read_at, None);
}

#[test]
fn an_answer_does_not_mark_the_epic_or_its_children() {
    let (mut store, config) = (store(), config());
    let item = add(&mut store, "Explored");
    let sibling = add(&mut store, "Sibling");
    let explorer = explore_task(&mut store, &config, "explorer");
    link(&mut store, item, &explorer);
    let ask = open_ask(&mut store, Some(&explorer));
    store.answer_ask(ask, "Go", Actor::User).unwrap();
    assert!(store.backlog_item(item).unwrap().results_read_at.is_some());
    assert_eq!(store.backlog_item(sibling).unwrap().results_read_at, None);
}
