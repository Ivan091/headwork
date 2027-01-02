//! The analyzer's grill in the store (`docs/backlog.md`, section 15, "The grill"): the answers and pick read back since the
//! newest analyze move, the analyzer's Go, Park and Drop of its own analysis block in one transaction, and the answers output
//! that replaces its older copy.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, BlockReason, DepNeeds, GrillPick, ItemKind, MoveVia,
    OutputKind, Target,
};
use headwork_core::{Actor, Config, PermissionMode, ProjectName, Slug, TaskRequest};
use headwork_store::{
    AnalysisFinish, AnalysisGo, BacklogMove, GoAnswer, GrillReply, ItemShape, NewOutput, NewTask,
    Replaces, Store, Task, TaskId,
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

fn item(store: &mut Store, text: &str) -> i64 {
    store
        .add_backlog_item_shaped(
            &draft(text),
            Actor::User,
            BacklogActor::User,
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

fn analyze(store: &mut Store, config: &Config, id: i64, slug: &str) -> Task {
    let analyzer = task(store, config, slug);
    store.set_task_epic(analyzer.id, id, Actor::User).unwrap();
    let request = BacklogMove {
        link: Some(analyzer.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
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

fn finish(task: TaskId, then: Option<BacklogMove<'static>>) -> AnalysisFinish<'static> {
    AnalysisFinish {
        block: analysis_block(task),
        then,
        cancel_children: None,
        closing: None,
        waits_for: &[],
        go: None,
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
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[reply("Which?", "A")],
            GoAnswer::NotAsked,
        )
        .unwrap();
    store
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            other,
            &[reply("Elsewhere?", "B")],
            GoAnswer::NotAsked,
        )
        .unwrap();
    store
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[reply("Who?", "me"), reply("When?", "now")],
            GoAnswer::Answered(Some(GrillPick::Park)),
        )
        .unwrap();
    store
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[],
            GoAnswer::Answered(Some(GrillPick::Go)),
        )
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
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[reply("Go?", "later")],
            GoAnswer::Answered(None),
        )
        .unwrap();
    assert_eq!(
        store.grill_pick(analyzer.id, id).unwrap(),
        None,
        "a newer answer without a pick clears it"
    );
    store
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[reply("More?", "no")],
            GoAnswer::NotAsked,
        )
        .unwrap();
    assert_eq!(
        store.grill_pick(analyzer.id, id).unwrap(),
        None,
        "an ask without Go keeps it"
    );
}

#[test]
fn a_re_analysis_grills_again() {
    let (mut store, config) = store();
    let id = item(&mut store, "Twice");
    let analyzer = analyze(&mut store, &config, id, "idea-1-twice");
    store
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[reply("Which?", "A")],
            GoAnswer::NotAsked,
        )
        .unwrap();
    store
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[],
            GoAnswer::Answered(Some(GrillPick::Park)),
        )
        .unwrap();
    store
        .finish_analysis(
            id,
            &finish(
                analyzer.id,
                Some(grill_move(analyzer.id, Target::Backlog, None)),
            ),
        )
        .unwrap();
    let again = BacklogMove {
        link: Some(analyzer.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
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
    let done = store
        .finish_analysis(
            parked,
            &finish(
                analyzer.id,
                Some(grill_move(analyzer.id, Target::Backlog, None)),
            ),
        )
        .unwrap();
    assert_eq!(done.item.draft.status, BacklogStatus::Backlog);
    assert!(done.cancelled.is_empty(), "no children to cancel");
    assert!(
        store.item_analyzed(parked).unwrap(),
        "parked stays analyzed"
    );

    let dropped = item(&mut store, "Dropped");
    let analyzer = analyze(&mut store, &config, dropped, "idea-2-dropped");
    store
        .finish_analysis(
            dropped,
            &finish(
                analyzer.id,
                Some(grill_move(
                    analyzer.id,
                    Target::Cancelled,
                    Some("dropped at the grill"),
                )),
            ),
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
    let refused = store.finish_analysis(
        id,
        &finish(
            analyzer.id,
            Some(grill_move(stranger.id, Target::Backlog, None)),
        ),
    );
    assert!(refused.is_err(), "another task's grill move is refused");
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress,
        "nothing moved"
    );
    let no_reason = store.finish_analysis(
        id,
        &finish(
            analyzer.id,
            Some(grill_move(analyzer.id, Target::Cancelled, None)),
        ),
    );
    assert!(no_reason.is_err(), "a drop needs its reason");
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress
    );
}

#[test]
fn with_no_pick_and_no_request_the_go_is_the_default() {
    let (mut store, config) = store();
    let other = item(&mut store, "Defaults");
    let defaulted = analyze(&mut store, &config, other, "idea-2-defaults");
    assert!(!store.park_requested(defaulted.id, other).unwrap());
    let go = finish(
        defaulted.id,
        Some(grill_move(defaulted.id, Target::Unblock, None)),
    );
    assert_eq!(
        store.finish_analysis(other, &go).unwrap().item.draft.status,
        BacklogStatus::InProgress,
        "no pick and no request: the go is the default"
    );
}

#[test]
fn the_analyzer_starts_its_item_after_a_recorded_go_and_not_after_a_park_pick_or_request() {
    let (mut store, config) = store();
    let id = item(&mut store, "Started");
    let analyzer = analyze(&mut store, &config, id, "idea-1-started");
    let start = || {
        finish(
            analyzer.id,
            Some(grill_move(analyzer.id, Target::Unblock, None)),
        )
    };
    store.request_park(Actor::User, analyzer.id, id).unwrap();
    assert!(store.park_requested(analyzer.id, id).unwrap());
    assert!(
        store
            .finish_analysis(id, &start())
            .unwrap_err()
            .to_string()
            .contains("asked to park"),
        "a park request is no start"
    );
    assert_eq!(
        store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress,
        "nothing moved"
    );
    for pick in [GrillPick::Park, GrillPick::Drop] {
        store
            .record_grill_ask(
                analyzer.id,
                Some("s"),
                id,
                &[reply("Go on?", pick.as_str())],
                GoAnswer::Answered(Some(pick)),
            )
            .unwrap();
        assert!(
            store.finish_analysis(id, &start()).is_err(),
            "{pick} is no Go"
        );
    }
    assert!(
        store.finish_analysis(id, &start()).is_err(),
        "a park request still holds after a later Go"
    );
    let again = item(&mut store, "Started again");
    let analyzer = analyze(&mut store, &config, again, "idea-3-again");
    let id = again;
    let start = || {
        finish(
            analyzer.id,
            Some(grill_move(analyzer.id, Target::Unblock, None)),
        )
    };
    store
        .record_grill_ask(
            analyzer.id,
            Some("s"),
            id,
            &[reply("Go on?", "Go")],
            GoAnswer::Answered(Some(GrillPick::Go)),
        )
        .unwrap();
    let started = store.finish_analysis(id, &start()).unwrap();
    assert_eq!(started.item.draft.status, BacklogStatus::InProgress);
    assert!(
        started.item.task.is_none(),
        "the block ended the analyzer's link"
    );
    assert!(
        store.item_analyzed(id).unwrap(),
        "the analysis block stays logged"
    );
    assert!(!store.analysis_blocked(id).unwrap());
    assert!(
        !store.analysis_unfinished(analyzer.id).unwrap(),
        "the analyzer may close"
    );
}

#[test]
fn a_newer_park_takes_back_the_go() {
    let (mut store, config) = store();
    let id = item(&mut store, "Changed mind");
    let analyzer = analyze(&mut store, &config, id, "idea-1-changed");
    for pick in [GrillPick::Go, GrillPick::Park] {
        store
            .record_grill_ask(
                analyzer.id,
                Some("s"),
                id,
                &[reply("Go on?", pick.as_str())],
                GoAnswer::Answered(Some(pick)),
            )
            .unwrap();
    }
    let start = finish(
        analyzer.id,
        Some(grill_move(analyzer.id, Target::Unblock, None)),
    );
    assert!(
        store.finish_analysis(id, &start).is_err(),
        "the newest pick decides"
    );
}

#[test]
fn a_same_title_output_replaces_its_older_copy_and_other_decisions_never_do() {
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
    for body in ["1. a", "1. a\n2. b"] {
        store
            .add_output_replacing(&output("Answers", body), Replaces::SameTitle, Actor::Hook)
            .unwrap();
    }
    for body in ["x", "y"] {
        store
            .add_output(&output("Answers", body), Actor::Hook)
            .unwrap();
    }
    let outputs = store.item_outputs(id).unwrap();
    let bodies: Vec<&str> = outputs
        .current
        .iter()
        .map(|output| output.body.as_str())
        .collect();
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    assert!(bodies.contains(&"1. a\n2. b"), "{bodies:?}");
    assert!(!bodies.contains(&"1. a"), "{bodies:?}");
}

fn epic_with_children(store: &mut Store, count: usize) -> (i64, Vec<i64>) {
    let shaped = |store: &mut Store, text: &str, shape: &ItemShape| {
        store
            .add_backlog_item_shaped(&draft(text), Actor::User, BacklogActor::User, None, shape)
            .unwrap()
            .id
    };
    let epic = shaped(
        store,
        "Dropped epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let children = (0..count)
        .map(|index| {
            shaped(
                store,
                &format!("Child {index}"),
                &ItemShape {
                    parent: Some(epic),
                    ..ItemShape::default()
                },
            )
        })
        .collect();
    (epic, children)
}

fn drop_epic(task: TaskId, then_by: TaskId) -> AnalysisFinish<'static> {
    AnalysisFinish {
        block: analysis_block(task),
        then: Some(grill_move(
            then_by,
            Target::Cancelled,
            Some("dropped at the grill"),
        )),
        cancel_children: Some(grill_move(
            task,
            Target::Cancelled,
            Some("dropped at the grill"),
        )),
        closing: None,
        waits_for: &[],
        go: None,
    }
}

#[test]
fn a_refused_drop_of_an_epic_cancels_none_of_its_children() {
    let (mut store, config) = store();
    let (epic, children) = epic_with_children(&mut store, 2);
    let analyzer = analyze(&mut store, &config, epic, "idea-1-epic");
    let stranger = task(&mut store, &config, "stranger");
    let refused = store.finish_analysis(epic, &drop_epic(analyzer.id, stranger.id));
    assert!(refused.is_err(), "the epic's own cancel is refused");
    assert_eq!(
        store.backlog_item(epic).unwrap().draft.status,
        BacklogStatus::InProgress,
        "the epic stays under analysis"
    );
    for child in &children {
        assert_eq!(
            store.backlog_item(*child).unwrap().draft.status,
            BacklogStatus::Backlog,
            "#{child} is not cancelled"
        );
    }
    let foreign = AnalysisFinish {
        cancel_children: Some(grill_move(
            stranger.id,
            Target::Cancelled,
            Some("dropped at the grill"),
        )),
        ..drop_epic(analyzer.id, analyzer.id)
    };
    assert!(
        store.finish_analysis(epic, &foreign).is_err(),
        "another task's grill move never cancels a child"
    );
    let done = store
        .finish_analysis(epic, &drop_epic(analyzer.id, analyzer.id))
        .unwrap();
    assert_eq!(done.item.draft.status, BacklogStatus::Cancelled);
    assert_eq!(
        done.cancelled
            .iter()
            .map(|child| child.id)
            .collect::<Vec<_>>(),
        children,
        "both children, read inside the transaction"
    );
    assert!(
        done.cancelled
            .iter()
            .all(|child| child.draft.status == BacklogStatus::Cancelled
                && child.draft.done_note.as_deref() == Some("dropped at the grill")),
        "cancelled with the reason"
    );
    assert!(done.kept_open.is_empty(), "no live task keeps one");
}

mod proposals_events {
    use headwork_core::proposals::{
        Alternative, Decision, Draft, Proposal, Reply, Round, read_reply,
    };
    use headwork_store::{ProposalsOwner, Store};

    fn round(number: u32) -> Round {
        let proposals = (1..=3u8)
            .map(|n| Proposal {
                number: n,
                problem: None,
                statement: format!("Statement {n}"),
                background: format!("Because {n}."),
                alternatives: vec![Alternative {
                    letter: 'A',
                    text: format!("Else {n}"),
                }],
            })
            .collect();
        Round::new(number, proposals).unwrap()
    }

    #[test]
    fn both_problem_texts_survive_the_events() {
        let mut store = Store::open_in_memory().unwrap();
        let owner = ProposalsOwner::Session("desk-1");
        let made = Draft {
            problem: "The part.".to_owned(),
            statement: "Statement".to_owned(),
            background: "Because.".to_owned(),
            alternatives: ["a", "b", "c"].map(str::to_owned).to_vec(),
        };
        let asked = Round::next(1, "The whole.", vec![], 0, vec![made]).unwrap();
        store
            .record_proposals_round(owner, "desk-1", (&asked, "Q?"))
            .unwrap();
        let rounds = store.proposals_rounds(owner).unwrap();
        assert_eq!(rounds[0].round, asked);
        assert_eq!(rounds[0].round.problem(), Some("The whole."));
        assert_eq!(
            rounds[0].round.proposals()[0].problem.as_deref(),
            Some("The part.")
        );
    }

    #[test]
    fn a_session_owns_its_rounds_and_a_reply_pairs_with_its_round() {
        let mut store = Store::open_in_memory().unwrap();
        let owner = ProposalsOwner::Session("desk-1");
        assert_eq!(store.proposals_rounds(owner).unwrap(), vec![]);
        store
            .record_proposals_round(owner, "desk-1", (&round(1), "Q?"))
            .unwrap();
        let rounds = store.proposals_rounds(owner).unwrap();
        assert_eq!(rounds.len(), 1);
        assert_eq!(rounds[0].reading(), None, "unanswered");
        assert_eq!(rounds[0].round, round(1), "the round survives the events");
        let reply = Reply::Text("2a".to_owned());
        let reading = read_reply(&round(1), &reply);
        store
            .record_proposals_decided(owner, "desk-1", 1, (&reply, &reading))
            .unwrap();
        let rounds = store.proposals_rounds(owner).unwrap();
        assert_eq!(rounds[0].replies[0].reply, reply);
        let decisions = rounds[0].reading().unwrap();
        assert_eq!(decisions.decisions()[0], (1, Decision::Accepted));
        assert!(
            store
                .proposals_rounds(ProposalsOwner::Session("other"))
                .unwrap()
                .is_empty(),
            "another session sees none"
        );
    }
}

#[test]
fn a_park_request_refuses_a_held_go_and_rolls_its_dependencies_back() {
    let (mut store, config) = store();
    let first = item(&mut store, "First");
    let id = item(&mut store, "Second");
    let analyzer = analyze(&mut store, &config, id, "idea-held");
    store.request_park(Actor::User, analyzer.id, id).unwrap();
    let waits_for = [(first, DepNeeds::Merged)];
    let held = AnalysisFinish {
        waits_for: &waits_for,
        go: Some(AnalysisGo {
            held: grill_move(analyzer.id, Target::Backlog, None),
            paused: false,
        }),
        ..finish(
            analyzer.id,
            Some(grill_move(analyzer.id, Target::Unblock, None)),
        )
    };
    assert!(store.finish_analysis(id, &held).is_err());
    let item = store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert_eq!(item.deps, Vec::<i64>::new());
    assert_eq!(item.go_at, None);
}
