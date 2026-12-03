//! The analyzer's grill in the store (`docs/backlog.md`, section 15, "The grill"): the answers and pick read back since the
//! newest analyze move, the analyzer's Park and Drop of its own analysis block in one transaction, and the answers output
//! that replaces its older copy.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, BlockReason, GrillPick, MoveVia, OutputKind, Target,
    parse,
};
use headwork_core::{Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{
    ANSWERS_OUTPUT_TITLE, BacklogMove, GrillReply, ItemShape, NewOutput, NewTask, Store, Task,
    TaskId,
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

fn item(store: &mut Store, text: &str) -> i64 {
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
            },
            Actor::Orchestrator,
        )
        .unwrap()
}

fn analyze(store: &mut Store, config: &Config, id: i64, slug: &str) -> Task {
    let analyzer = task(store, config, slug);
    store
        .set_task_epic(analyzer.id, id, Actor::Orchestrator)
        .unwrap();
    let request = BacklogMove {
        link: Some(analyzer.id),
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Orchestrator,
            Actor::Orchestrator,
            true,
        )
        .with_via(MoveVia::Analyze)
    };
    store.move_backlog_item(id, &request).unwrap();
    analyzer
}

fn reply(question: &str, answer: &str) -> GrillReply {
    GrillReply {
        header: "Scope".to_owned(),
        question: question.to_owned(),
        answer: answer.to_owned(),
    }
}

fn analysis_block(task: TaskId) -> BacklogMove<'static> {
    BacklogMove {
        actor_task: Some(task),
        ..BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some("analysis ready: single, park".to_owned()),
            },
            BacklogActor::Worker,
            Actor::Worker,
            true,
        )
        .with_via(MoveVia::Analysis)
    }
}

fn grill_move(task: TaskId, target: Target, reason: Option<&'static str>) -> BacklogMove<'static> {
    BacklogMove {
        actor_task: Some(task),
        ..BacklogMove::new(target, BacklogActor::Worker, Actor::Worker, true)
            .with_via(MoveVia::Grill)
            .with_reason(reason)
    }
}

#[test]
fn answers_and_the_pick_are_read_since_the_newest_analyze_move() {
    let (mut store, config) = store();
    let id = item(&mut store, "Voice ideas");
    let other = item(&mut store, "Other");
    let analyzer = analyze(&mut store, &config, id, "idea-1-voice");
    assert_eq!(store.grill_pick(analyzer.id, id).unwrap(), None);
    assert_eq!(
        store.grill_replies(analyzer.id, id).unwrap(),
        Vec::<GrillReply>::new()
    );
    store
        .record_grill_answers(analyzer.id, Some("s"), id, &[reply("Which?", "A")])
        .unwrap();
    store
        .record_grill_answers(analyzer.id, Some("s"), id, &[])
        .unwrap();
    store
        .record_grill_answers(analyzer.id, Some("s"), other, &[reply("Elsewhere?", "B")])
        .unwrap();
    store
        .record_grill_answers(
            analyzer.id,
            Some("s"),
            id,
            &[reply("Who?", "me"), reply("When?", "now")],
        )
        .unwrap();
    store
        .record_grill_pick(analyzer.id, Some("s"), id, GrillPick::Park)
        .unwrap();
    store
        .record_grill_pick(analyzer.id, Some("s"), id, GrillPick::Go)
        .unwrap();
    let questions: Vec<String> = store
        .grill_replies(analyzer.id, id)
        .unwrap()
        .into_iter()
        .map(|reply| reply.question)
        .collect();
    assert_eq!(questions, ["Which?", "Who?", "When?"]);
    assert_eq!(
        store.grill_pick(analyzer.id, id).unwrap(),
        Some(GrillPick::Go)
    );
    assert_eq!(store.grill_pick(analyzer.id, other).unwrap(), None);
    store
        .move_backlog_item(id, &analysis_block(analyzer.id))
        .unwrap();
    store
        .move_backlog_item(id, &grill_move(analyzer.id, Target::Backlog, None))
        .unwrap();
    let again = BacklogMove {
        link: Some(analyzer.id),
        ..BacklogMove::new(
            Target::InProgress,
            BacklogActor::Orchestrator,
            Actor::Orchestrator,
            true,
        )
        .with_via(MoveVia::Analyze)
    };
    store.move_backlog_item(id, &again).unwrap();
    assert_eq!(
        store.grill_pick(analyzer.id, id).unwrap(),
        None,
        "a re-analysis grills again"
    );
    assert_eq!(
        store.grill_replies(analyzer.id, id).unwrap(),
        Vec::<GrillReply>::new()
    );
}

#[test]
fn the_analyzer_parks_or_drops_right_after_its_block_in_one_transaction() {
    let (mut store, config) = store();
    let parked = item(&mut store, "Parked");
    let analyzer = analyze(&mut store, &config, parked, "idea-1-parked");
    let moved = store
        .move_backlog_item_steps(
            parked,
            &[
                analysis_block(analyzer.id),
                grill_move(analyzer.id, Target::Backlog, None),
            ],
        )
        .unwrap();
    assert_eq!(moved.len(), 2);
    assert_eq!(
        moved.last().map(|item| item.draft.status.clone()),
        Some(BacklogStatus::Backlog)
    );
    assert!(
        store.item_analyzed(parked).unwrap(),
        "parked stays analyzed"
    );

    let dropped = item(&mut store, "Dropped");
    let analyzer = analyze(&mut store, &config, dropped, "idea-2-dropped");
    store
        .move_backlog_item_steps(
            dropped,
            &[
                analysis_block(analyzer.id),
                grill_move(analyzer.id, Target::Cancelled, Some("dropped at the grill")),
            ],
        )
        .unwrap();
    let item_now = store.backlog_item(dropped).unwrap();
    assert_eq!(item_now.draft.status, BacklogStatus::Cancelled);
    assert_eq!(
        item_now.draft.done_note.as_deref(),
        Some("dropped at the grill")
    );
}

#[test]
fn a_refused_grill_move_leaves_the_item_under_analysis() {
    let (mut store, config) = store();
    let id = item(&mut store, "Kept");
    let analyzer = analyze(&mut store, &config, id, "idea-1-kept");
    let stranger = task(&mut store, &config, "stranger");
    let refused = store.move_backlog_item_steps(
        id,
        &[
            analysis_block(analyzer.id),
            grill_move(stranger.id, Target::Backlog, None),
        ],
    );
    assert!(refused.is_err(), "another task's grill move is refused");
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress,
        "nothing moved"
    );
    let no_reason = store.move_backlog_item_steps(
        id,
        &[
            analysis_block(analyzer.id),
            grill_move(analyzer.id, Target::Cancelled, None),
        ],
    );
    assert!(no_reason.is_err(), "a drop needs its reason");
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress
    );
}

#[test]
fn the_answers_output_replaces_its_older_copy_and_other_decisions_never_do() {
    let (mut store, _config) = store();
    let id = item(&mut store, "Answers");
    let output = |title: &'static str, body: &'static str| NewOutput {
        item_id: id,
        task_id: None,
        kind: OutputKind::Decision,
        title,
        body,
        url: None,
        path: None,
        meta: None,
        created_by: "hook",
    };
    store
        .add_output(&output(ANSWERS_OUTPUT_TITLE, "1. a"), Actor::Hook)
        .unwrap();
    store
        .add_output(&output(ANSWERS_OUTPUT_TITLE, "1. a\n2. b"), Actor::Hook)
        .unwrap();
    store
        .add_output(&output("Other", "x"), Actor::Hook)
        .unwrap();
    store
        .add_output(&output("Other", "y"), Actor::Hook)
        .unwrap();
    let outputs = store.item_outputs(id).unwrap();
    let answers: Vec<&str> = outputs
        .current
        .iter()
        .filter(|output| output.title == ANSWERS_OUTPUT_TITLE)
        .map(|output| output.body.as_str())
        .collect();
    assert_eq!(answers, ["1. a\n2. b"]);
    assert_eq!(
        outputs
            .current
            .iter()
            .filter(|output| output.title == "Other")
            .count(),
        2
    );
}
