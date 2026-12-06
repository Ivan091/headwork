//! Unread results: the column, the query, and marking read and unread.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, OutputKind, Target, parse,
};
use headwork_core::{Actor, Config};
use headwork_store::{
    BacklogMove, EVENT_ITEM_READ, EVENT_ITEM_UNREAD, EventFilter, ItemShape, MIGRATIONS, NewOutput,
    Store,
};

fn store() -> Store {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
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
fn the_migration_is_the_fiftieth() {
    assert_eq!(MIGRATIONS.len(), 50);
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
