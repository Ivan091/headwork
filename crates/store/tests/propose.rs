//! A lead's proposal lands in one transaction: the agent item, blocked `decision`, and its `item-proposed` event, under a
//! cap the store checks.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, PROPOSE_CAP, parse,
};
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
    store
        .create_task(config, &new, Actor::Orchestrator)
        .unwrap()
}

fn draft(text: &str) -> BacklogDraft {
    let mut draft = parse(&format!("## me-sim\n\n- [ ] {text}\n"))
        .items
        .remove(0);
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
            lead,
            lead_item: Some(7),
            by: Actor::Worker,
            has_project: true,
        })
        .map(|item| item.id)
}

#[test]
fn a_proposal_lands_blocked_for_a_decision_with_its_event() {
    let (mut store, config) = store();
    let lead = lead(&mut store, &config, "big");
    let id = propose(&mut store, &lead, "Do the thing").unwrap();
    let item = store.backlog_item(id).unwrap();
    assert_eq!(item.title, "A proposal");
    assert_eq!(item.draft.owner, BacklogOwner::Agent);
    let block = item.draft.status.block().unwrap();
    assert_eq!(block.reason, BlockReason::Decision);
    assert!(
        block
            .note
            .as_deref()
            .is_some_and(|note| note.contains("lead me-sim-big (item #7)")),
        "{block:?}"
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
fn the_store_refuses_a_proposal_over_the_cap_and_writes_nothing() {
    let (mut store, config) = store();
    let lead = lead(&mut store, &config, "big");
    for n in 0..PROPOSE_CAP {
        propose(&mut store, &lead, &format!("Proposal {n}")).unwrap();
    }
    let before = store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .len();
    let error = propose(&mut store, &lead, "One too many").unwrap_err();
    assert!(matches!(error, StoreError::BacklogAddRefused(_)), "{error}");
    let after = store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .len();
    assert_eq!(before, after);
    assert_eq!(
        store
            .task_event_count(lead.id, EVENT_ITEM_PROPOSED)
            .unwrap(),
        u64::try_from(PROPOSE_CAP).unwrap()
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
            lead: &lead,
            lead_item: None,
            by: Actor::Worker,
            has_project: true,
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
