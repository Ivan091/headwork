//! Outputs stored on a ticket: supersession, roll-up, exports and the event.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, ItemKind, MoveVia, OutputKind, OutputRefusal, Target,
};
use headwork_core::lifecycle::{CleanupFacts, Trigger, WorktreeEnd};
use headwork_core::{Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{
    BacklogMove, ItemShape, NewOutput, NewTask, Replaces, Store, StoreError, Task, TaskItems,
};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = BacklogDraft::from_line("me-sim", text);
    draft.status = BacklogStatus::Backlog;
    draft
}

fn shaped(store: &mut Store, text: &str, shape: &ItemShape) -> i64 {
    store
        .add_backlog_item_shaped(&draft(text), Actor::User, BacklogActor::User, None, shape)
        .unwrap()
        .id
}

fn plain(store: &mut Store, text: &str) -> i64 {
    shaped(store, text, &ItemShape::default())
}

fn task(store: &mut Store, config: &Config, slug: &str) -> Task {
    store
        .create_task(
            config,
            &NewTask {
                loop_spec: None,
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
            Actor::User,
        )
        .unwrap()
}

const fn output<'a>(
    item_id: i64,
    kind: OutputKind,
    title: &'a str,
    body: &'a str,
) -> NewOutput<'a> {
    NewOutput {
        item_id,
        task_id: None,
        kind,
        title,
        body,
        url: None,
        path: None,
        meta: None,
        created_by: "orchestrator",
    }
}

fn add(store: &mut Store, new: &NewOutput<'_>) -> headwork_store::ItemOutput {
    store.add_output(new, Actor::User).unwrap()
}

#[test]
fn an_output_is_stored_and_read_back() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Item");
    let meta = serde_json::json!({"a": 1});
    let stored = add(
        &mut store,
        &NewOutput {
            meta: Some(&meta),
            url: Some(" https://example.com "),
            ..output(id, OutputKind::Note, " Title ", "body")
        },
    );
    assert_eq!(stored.title, "Title", "the title is trimmed");
    assert_eq!(stored.kind, "note", "the kind word is stored");
    assert_eq!(
        stored.url.as_deref(),
        Some("https://example.com"),
        "the url is trimmed"
    );
    assert_eq!(stored.meta, meta, "the meta round trips");
    assert_eq!(
        stored.superseded_by, None,
        "a first output replaces nothing"
    );
    assert_eq!(
        store.output(stored.id).unwrap(),
        stored,
        "it reads back by id"
    );
    let outputs = store.item_outputs(id).unwrap();
    assert_eq!(
        outputs.current,
        vec![stored],
        "it is the one current output"
    );
    assert!(outputs.history.is_empty(), "there is no history");
}

#[test]
fn the_same_kind_and_title_supersedes() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Item");
    let first = add(&mut store, &output(id, OutputKind::Note, "T", "one"));
    let second = add(&mut store, &output(id, OutputKind::Note, "T", "two"));
    let outputs = store.item_outputs(id).unwrap();
    assert_eq!(outputs.current.len(), 1, "one current output");
    assert_eq!(outputs.current[0].id, second.id, "the new one is current");
    assert_eq!(outputs.history.len(), 1, "one replaced output");
    assert_eq!(outputs.history[0].id, first.id, "the old one is history");
    assert_eq!(
        outputs.history[0].superseded_by,
        Some(second.id),
        "it points at its replacement"
    );
}

#[test]
fn a_path_supersedes_by_path_not_by_title() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Item");
    let with_path = |title, body| NewOutput {
        path: Some("notes/a.md"),
        ..output(id, OutputKind::Report, title, body)
    };
    let first = add(&mut store, &with_path("First title", "one"));
    let second = add(&mut store, &with_path("Other title", "two"));
    let outputs = store.item_outputs(id).unwrap();
    assert_eq!(
        outputs.current.len(),
        1,
        "same path replaces despite another title"
    );
    assert_eq!(outputs.current[0].id, second.id, "the new one is current");
    assert_eq!(outputs.history[0].id, first.id, "the old one is history");
    add(
        &mut store,
        &output(id, OutputKind::Report, "First title", "three"),
    );
    assert_eq!(
        store.item_outputs(id).unwrap().current.len(),
        2,
        "no path does not match a path output"
    );
}

#[test]
fn different_titles_both_stay_current_and_newest_picks_the_latest() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Item");
    add(&mut store, &output(id, OutputKind::Note, "A", "a"));
    let b = add(&mut store, &output(id, OutputKind::Note, "B", "b"));
    let plan = add(&mut store, &output(id, OutputKind::Plan, "P", "p"));
    let outputs = store.item_outputs(id).unwrap();
    assert_eq!(outputs.current.len(), 3, "all three stay current");
    assert_eq!(
        outputs.newest(OutputKind::Note).unwrap().id,
        b.id,
        "newest note is the last added"
    );
    assert_eq!(
        outputs.newest(OutputKind::Plan).unwrap().id,
        plan.id,
        "newest plan"
    );
    assert!(outputs.newest(OutputKind::Link).is_none(), "no link output");
}

#[test]
fn refused_outputs() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Item");
    let unknown = store.add_output(&output(9999, OutputKind::Note, "T", "b"), Actor::User);
    assert!(
        matches!(unknown, Err(StoreError::UnknownBacklogItem(9999))),
        "unknown item: {unknown:?}"
    );
    let untitled = store.add_output(&output(id, OutputKind::Note, "  ", "b"), Actor::User);
    assert!(
        matches!(
            untitled,
            Err(StoreError::OutputRefused(OutputRefusal::NoTitle))
        ),
        "empty title: {untitled:?}"
    );
    let meta = serde_json::json!([1]);
    let bad = store.add_output(
        &NewOutput {
            meta: Some(&meta),
            ..output(id, OutputKind::Note, "T", "b")
        },
        Actor::User,
    );
    assert!(
        matches!(bad, Err(StoreError::OutputRefused(OutputRefusal::BadMeta))),
        "non-object meta: {bad:?}"
    );
    assert!(
        matches!(
            store.item_outputs(9999),
            Err(StoreError::UnknownBacklogItem(9999))
        ),
        "unknown item list"
    );
    assert!(
        matches!(store.output(9999), Err(StoreError::UnknownOutput(9999))),
        "unknown output"
    );
}

#[test]
fn an_epic_rolls_up_its_childrens_current_outputs() {
    let (mut store, _) = store();
    let epic = shaped(
        &mut store,
        "Epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = shaped(
        &mut store,
        "Child",
        &ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    add(&mut store, &output(child, OutputKind::Note, "old", "x"));
    let new = add(&mut store, &output(child, OutputKind::Note, "old", "y"));
    let own = add(&mut store, &output(epic, OutputKind::Plan, "plan", "p"));
    let outputs = store.item_outputs(epic).unwrap();
    assert_eq!(outputs.children.len(), 1, "only the current child output");
    assert_eq!(outputs.children[0].id, new.id, "it is the newest version");
    assert_eq!(
        outputs.current[0].id, own.id,
        "the epic's own output stays in current"
    );
    assert!(
        store.item_outputs(child).unwrap().children.is_empty(),
        "a plain item has no children"
    );
}

#[test]
fn the_item_view_carries_outputs_and_the_event_is_logged() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Item");
    let stored = add(&mut store, &output(id, OutputKind::Note, "T", "b"));
    assert_eq!(
        store.item_view(id).unwrap().outputs.current,
        vec![stored],
        "the view lists it"
    );
    assert!(
        store
            .item_event_logged(headwork_store::EVENT_OUTPUT_ADDED, id)
            .unwrap(),
        "item-output-added is logged"
    );
    assert!(
        !store
            .item_event_logged(headwork_store::EVENT_OUTPUT_ADDED, id + 1)
            .unwrap(),
        "only for that item"
    );
}

fn link(store: &mut Store, item: i64, worker: &Task) {
    store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(worker.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
}

fn end_task_and_release(store: &mut Store, item: i64, worker: &Task) {
    store
        .record_report(worker.id, "s", "done", "finished", &[], None)
        .unwrap();
    store
        .transition(worker.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    store
        .transition(
            worker.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    store
        .move_backlog_item(
            item,
            &BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
}

#[test]
fn task_items_lists_live_and_past_items_and_single_picks_one() {
    let (mut store, config) = store();
    let first = plain(&mut store, "First");
    let second = plain(&mut store, "Second");
    let worker = task(&mut store, &config, "work");
    let none = store.task_items(worker.id.0).unwrap();
    assert_eq!(none, TaskItems::default(), "nothing linked yet");
    assert_eq!(none.single(), None, "no item is no single item");
    assert!(
        !none.contains(first),
        "it does not contain an unlinked item"
    );

    link(&mut store, first, &worker);
    let one_live = store.task_items(worker.id.0).unwrap();
    assert_eq!(one_live.live, vec![first], "the linked item is live");
    assert!(one_live.past.is_empty(), "nothing is past");
    assert_eq!(one_live.single(), Some(first), "one live item is single");
    assert!(one_live.contains(first), "it contains the live item");
    assert!(!one_live.contains(second), "not the other");

    end_task_and_release(&mut store, first, &worker);
    let one_past = store.task_items(worker.id.0).unwrap();
    assert!(one_past.live.is_empty(), "nothing live now");
    assert_eq!(
        one_past.past,
        vec![first],
        "the item it was linked to is past"
    );
    assert_eq!(
        one_past.single(),
        Some(first),
        "none live and one past is single"
    );
    assert!(one_past.contains(first), "it contains the past item");

    link(&mut store, second, &worker);
    let both = store.task_items(worker.id.0).unwrap();
    assert_eq!(both.live, vec![second], "the new item is live");
    assert_eq!(both.past, vec![first], "the old one is past");
    assert_eq!(both.single(), Some(second), "one live wins over a past one");
    assert!(
        both.contains(first) && both.contains(second),
        "it contains both"
    );
}

#[test]
fn single_is_none_with_several_live_or_several_past_items() {
    let live = TaskItems {
        live: vec![1, 2],
        past: vec![],
    };
    assert_eq!(live.single(), None, "two live items");
    let past = TaskItems {
        live: vec![],
        past: vec![1, 2],
    };
    assert_eq!(past.single(), None, "none live and two past");
    let mixed = TaskItems {
        live: vec![1, 2],
        past: vec![3],
    };
    assert_eq!(mixed.single(), None, "several live and one past");
    assert!(
        mixed.contains(3) && !mixed.contains(4),
        "contains looks at both lists"
    );
}

#[test]
fn the_export_hash_round_trips() {
    let (mut store, _) = store();
    let id = plain(&mut store, "Item");
    let stored = add(&mut store, &output(id, OutputKind::Report, "R", "b"));
    assert_eq!(
        store.output_export_hash("notes/r.md").unwrap(),
        None,
        "nothing recorded"
    );
    store
        .record_output_export("notes/r.md", stored.id, "h1")
        .unwrap();
    assert_eq!(
        store.output_export_hash("notes/r.md").unwrap().as_deref(),
        Some("h1"),
        "recorded"
    );
    store
        .record_output_export("notes/r.md", stored.id, "h2")
        .unwrap();
    assert_eq!(
        store.output_export_hash("notes/r.md").unwrap().as_deref(),
        Some("h2"),
        "overwritten"
    );
}

#[test]
fn a_stored_file_output_is_never_marked_missing() {
    let (mut store, _) = store();
    let first = plain(&mut store, "First");
    let shot = add(
        &mut store,
        &NewOutput {
            path: Some("S:/shots/a.png"),
            ..output(first, OutputKind::Preview, "Shot", "")
        },
    );
    assert_eq!(
        shot.missing, None,
        "only the readers that look at the disk fill it in"
    );
}

#[test]
fn a_task_path_output_counts_as_a_shown_file_for_a_while() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Item");
    let worker = task(&mut store, &config, "shown");
    let other = task(&mut store, &config, "other");
    assert!(
        !store.path_output_within(worker.id, 600).unwrap(),
        "nothing stored yet"
    );
    add(
        &mut store,
        &NewOutput {
            task_id: Some(worker.id.0),
            ..output(id, OutputKind::Note, "No path", "body")
        },
    );
    assert!(
        !store.path_output_within(worker.id, 600).unwrap(),
        "an output without a path is not a file"
    );
    add(
        &mut store,
        &NewOutput {
            task_id: Some(worker.id.0),
            path: Some("/tmp/shot.png"),
            ..output(id, OutputKind::Preview, "Shot", "")
        },
    );
    assert!(
        store.path_output_within(worker.id, 600).unwrap(),
        "a path output counts"
    );
    assert!(
        !store.path_output_within(other.id, 600).unwrap(),
        "another task's does not"
    );
}

#[test]
fn own_replaces_only_what_the_writing_task_wrote() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Item");
    let task = task(&mut store, &config, "child").id;
    add(&mut store, &output(id, OutputKind::Note, "T", "other"));
    for body in ["first", "second"] {
        let new = NewOutput {
            task_id: Some(task.0),
            ..output(id, OutputKind::Note, "T", body)
        };
        store
            .add_output_replacing(&new, Replaces::Own, Actor::Worker)
            .unwrap();
    }
    let outputs = store.item_outputs(id).unwrap();
    let mut bodies: Vec<&str> = outputs.current.iter().map(|o| o.body.as_str()).collect();
    bodies.sort_unstable();
    assert_eq!(bodies, ["other", "second"]);
    assert_eq!(outputs.history.len(), 1, "only its own first one");
}
