//! The loop of a backlog item and of a task, written and read back.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::AdmissionRefusal;
use headwork_core::backlog::{BacklogActor, BacklogDraft, ItemKind, LoopSpec, TaskHolds};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, PermissionMode, ProjectName, Slug, TaskRequest, TaskShape,
};
use headwork_store::{BacklogEdit, ItemPlan, ItemShape, NewTask, Store, StoreError};

fn spec() -> LoopSpec {
    LoopSpec::new("fewer spawns", Some(5), Some("bash count.sh".to_owned())).unwrap()
}

#[test]
fn an_items_loop_is_stored_kept_by_an_edit_without_one_and_replaced_by_one_with_one() {
    let mut store = Store::open_in_memory().unwrap();
    let shape = ItemShape {
        kind: Some(ItemKind::Item),
        plan: ItemPlan {
            loop_spec: Some(Box::new(spec())),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let id = store
        .add_backlog_item_shaped(
            &BacklogDraft::from_line("me-sim", "Improve"),
            Actor::User,
            BacklogActor::User,
            None,
            &shape,
        )
        .unwrap()
        .id;
    assert_eq!(
        store.backlog_plan(id).unwrap().loop_spec,
        Some(Box::new(spec()))
    );
    assert_eq!(store.backlog_item(id).unwrap().loop_spec, Some(spec()));
    let edit = |store: &mut Store, edit: BacklogEdit| {
        store.edit_backlog_item(id, &edit, Actor::User).unwrap()
    };
    let other = BacklogEdit {
        plan: ItemPlan {
            keep: Some(false),
            ..ItemPlan::default()
        },
        ..BacklogEdit::default()
    };
    assert_eq!(edit(&mut store, other).loop_spec, Some(spec()), "kept");
    let bare = LoopSpec::new("smaller binary", None, None).unwrap();
    let replaced = BacklogEdit {
        loop_change: headwork_core::backlog::LoopChange::Set(bare.clone()),
        ..BacklogEdit::default()
    };
    assert_eq!(edit(&mut store, replaced).loop_spec, Some(bare), "replaced");
}

#[test]
fn a_task_with_a_loop_is_a_standing_session_and_counts_against_the_cap() {
    let mut config = Config::parse_tuned(
        "[machine]\n\n[project.me-sim]\nmain = \"S:/demo\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{main}-{slug}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n",
        "test",
    )
    .unwrap();
    config.standing.max = 1;
    let mut store = Store::open_in_memory().unwrap();
    store.sync_projects(&config).unwrap();
    let looping = |slug: &str| NewTask {
        loop_spec: Some(spec()),
        request: TaskRequest {
            project: ProjectName::new("me-sim").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "code".to_owned(),
            model: None,
            effort: None,
            in_main: false,
            keep: false,
            close: CloseMode::Confirm,
            review: None,
            decision: None,
            merge: MergeMode::Ask,
        },
        brief_path: "brief.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Plain,
        holds: TaskHolds::default(),
    };
    let made = store
        .create_task(&config, &looping("looping"), Actor::User)
        .unwrap();
    let task = store.task(made.id).unwrap();
    assert_eq!(task.loop_spec, Some(spec()));
    assert!(task.keep, "keep");
    let refused = store.create_task(&config, &looping("second"), Actor::User);
    assert!(
        matches!(
            refused,
            Err(StoreError::NotAdmitted(
                AdmissionRefusal::StandingCap { .. }
            ))
        ),
        "{refused:?}"
    );
}
