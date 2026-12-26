//! A proposal lands in one transaction: the agent item, unblocked in the backlog, its note and its `item-proposed` event.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{BacklogDraft, BacklogOwner, BacklogStatus};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, PermissionMode, ProjectName, Slug, TaskRequest, TaskShape,
};
use headwork_store::{
    BacklogFilter, EVENT_ITEM_PROPOSED, EventFilter, ItemShape, NewTask, Proposal, Store,
    StoreError, Task,
};

fn store() -> (Store, Config) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    (store, config)
}

fn lead(store: &mut Store, config: &Config, slug: &str) -> Task {
    let new = NewTask {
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
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    store.create_task(config, &new, Actor::User).unwrap()
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = BacklogDraft::from_line("me-sim", text);
    draft.status = BacklogStatus::Backlog;
    draft.owner = BacklogOwner::Agent;
    draft
}

fn propose(store: &mut Store, lead: &Task, text: &str) -> Result<i64, StoreError> {
    let shape = ItemShape::default();
    let draft = draft(text);
    store
        .propose_backlog_item(&Proposal {
            draft: &draft,
            title: Some("A proposal"),
            shape: &shape,
            task: lead,
            lead_item: Some(7),
            by: Actor::Worker,
        })
        .map(|item| item.id)
}

#[test]
fn a_proposal_lands_in_the_backlog_with_its_note_and_event() {
    let (mut store, config) = store();
    let lead = lead(&mut store, &config, "big");
    let id = propose(&mut store, &lead, "Do the thing").unwrap();
    let item = store.backlog_item(id).unwrap();
    assert_eq!(item.title, "A proposal");
    assert_eq!(item.draft.owner, BacklogOwner::Agent);
    assert_eq!(item.draft.status, BacklogStatus::Backlog);
    assert!(item.task.is_none(), "{item:?}");
    assert_eq!(item.draft.notes, ["Proposed by me-sim-big (item #7)"]);
    let candidates = store.analysis_candidates().unwrap();
    assert!(
        candidates.iter().any(|item| item.id == id),
        "{candidates:?}"
    );
    assert_eq!(
        store
            .task_event_count(lead.id, EVENT_ITEM_PROPOSED)
            .unwrap(),
        1
    );
    let events = store
        .events(EventFilter {
            task: Some(lead.id),
            limit: 50,
        })
        .unwrap();
    let proposed = events
        .iter()
        .find(|event| event.kind == EVENT_ITEM_PROPOSED)
        .unwrap();
    assert_eq!(proposed.data["item"], id);
}

#[test]
fn a_task_may_propose_many_items() {
    let (mut store, config) = store();
    let lead = lead(&mut store, &config, "big");
    for n in 0..12 {
        propose(&mut store, &lead, &format!("Proposal {n}")).unwrap();
    }
    assert_eq!(store.analysis_candidates().unwrap().len(), 12);
    assert_eq!(
        store
            .task_event_count(lead.id, EVENT_ITEM_PROPOSED)
            .unwrap(),
        12
    );
}

#[test]
fn a_bad_title_leaves_no_item_behind() {
    let (mut store, config) = store();
    let lead = lead(&mut store, &config, "big");
    let shape = ItemShape::default();
    let draft = draft("Do the thing");
    let error = store
        .propose_backlog_item(&Proposal {
            draft: &draft,
            title: Some("a\nb"),
            shape: &shape,
            task: &lead,
            lead_item: None,
            by: Actor::Worker,
        })
        .unwrap_err();
    assert!(
        matches!(error, StoreError::InvalidBacklogItem(_)),
        "{error}"
    );
    assert_eq!(
        store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        store
            .task_event_count(lead.id, EVENT_ITEM_PROPOSED)
            .unwrap(),
        0
    );
}
