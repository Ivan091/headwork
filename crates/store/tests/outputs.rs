//! Outputs stored on a ticket: supersession, roll-up, exports and the event.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, ItemKind, MoveVia, OutputKind, OutputRefusal,
    Target, parse,
};
use headwork_core::{Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{BacklogMove, ItemShape, NewOutput, NewTask, Store, StoreError, Task};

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

fn shaped(store: &mut Store, text: &str, shape: &ItemShape) -> i64 {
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
    shaped(store, text, &ItemShape::default())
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
                },
                brief_path: format!("briefs/me-sim-{slug}.md"),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
            },
            Actor::Orchestrator,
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
    store.add_output(new, Actor::Orchestrator).unwrap()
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
    let unknown = store.add_output(
        &output(9999, OutputKind::Note, "T", "b"),
        Actor::Orchestrator,
    );
    assert!(
        matches!(unknown, Err(StoreError::UnknownBacklogItem(9999))),
        "unknown item: {unknown:?}"
    );
    let untitled = store.add_output(
        &output(id, OutputKind::Note, "  ", "b"),
        Actor::Orchestrator,
    );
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
        Actor::Orchestrator,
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

#[test]
fn own_item_is_the_linked_item() {
    let (mut store, config) = store();
    let id = plain(&mut store, "Item");
    let worker = task(&mut store, &config, "work");
    assert_eq!(
        store.own_item(worker.id.0).unwrap(),
        None,
        "nothing linked yet"
    );
    store
        .move_backlog_item(
            id,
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
    assert_eq!(
        store.own_item(worker.id.0).unwrap(),
        Some(id),
        "the linked item"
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
