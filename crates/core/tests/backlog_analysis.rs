//! The idea flow's guard rows, the analyzer's end and the item-to-epic guard (`docs/backlog.md`, section 15), row by row.

use headwork_core::TaskState;
use headwork_core::backlog::{
    BacklogActor as A, BacklogStatus, Block, BlockReason as R, DateEffect, ItemKind, ItemStatus,
    KindRefusal, LinkEffect, MakeEpicFacts, MoveFacts, MoveKind, MoveRefusal, MoveVia, ReturnTo,
    Target, TaskEndEffect, check_make_epic, on_analyzer_end, transition,
};
use proptest::prelude::*;

const FRESH: MoveFacts<'static> = MoveFacts {
    live_task: None,
    linked_to_actor: false,
    in_actor_epic: false,
    is_actor_epic: false,
    open_children: 0,
    is_epic: false,
    has_project: true,
    links_another_task: false,
    open_dependencies: 0,
    cancelled_dependencies: 0,
    reason: None,
    via: MoveVia::Plain,
    analyzed: false,
    analysis_block: false,
    made_analysis_block: false,
    in_grilled_epic: false,
    go_default: false,
    live_children: 0,
    before_pause: None,
    desk_plan: None,
};

const ANALYZE: MoveFacts<'static> = MoveFacts {
    via: MoveVia::Analyze,
    ..FRESH
};

const SPAWN: MoveFacts<'static> = MoveFacts {
    via: MoveVia::Spawn,
    ..FRESH
};

const ANALYZED: MoveFacts<'static> = MoveFacts {
    analyzed: true,
    ..FRESH
};

const IN_REVIEW: MoveFacts<'static> = MoveFacts {
    analysis_block: true,
    ..FRESH
};

const ENDING: MoveFacts<'static> = MoveFacts {
    via: MoveVia::Analysis,
    linked_to_actor: true,
    ..FRESH
};

fn blocked(reason: R, before: ReturnTo) -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason,
        note: Some("why".to_owned()),
        before,
    })
}

fn review() -> Target {
    Target::Blocked {
        reason: R::Decision,
        note: Some("analysis ready: task t ended".to_owned()),
    }
}

type Row = (
    BacklogStatus,
    Target,
    A,
    MoveFacts<'static>,
    BacklogStatus,
    MoveKind,
);

#[expect(
    clippy::too_many_lines,
    reason = "one row per allowed line of the idea flow table"
)]
fn allowed_rows() -> Vec<Row> {
    use BacklogStatus as S;
    let in_review = blocked(R::Decision, ReturnTo::InProgress);
    let mut rows = Vec::new();
    for actor in [A::User, A::User] {
        for from in [
            S::Backlog,
            blocked(R::Decision, ReturnTo::InProgress),
            blocked(R::Decision, ReturnTo::Backlog),
            blocked(R::TaskLost, ReturnTo::InProgress),
            blocked(R::Partial, ReturnTo::InProgress),
        ] {
            rows.push((
                from,
                Target::InProgress,
                actor,
                ANALYZE,
                S::InProgress,
                MoveKind::Analyze,
            ));
        }
        rows.push((
            S::Backlog,
            Target::InProgress,
            actor,
            SPAWN,
            S::InProgress,
            MoveKind::Start,
        ));
        rows.push((
            S::Backlog,
            Target::InProgress,
            actor,
            ANALYZED,
            S::InProgress,
            MoveKind::Start,
        ));
        rows.push((
            in_review.clone(),
            Target::Backlog,
            actor,
            IN_REVIEW,
            S::Backlog,
            MoveKind::Later,
        ));
        rows.push((
            blocked(R::Decision, ReturnTo::Backlog),
            Target::Backlog,
            actor,
            IN_REVIEW,
            S::Backlog,
            MoveKind::Later,
        ));
        rows.push((
            in_review.clone(),
            Target::Unblock,
            actor,
            IN_REVIEW,
            S::InProgress,
            MoveKind::Unblock,
        ));
    }
    for (from, facts, want, kind) in [
        (
            blocked(R::Decision, ReturnTo::InProgress),
            FRESH,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            blocked(R::Event, ReturnTo::InProgress),
            FRESH,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            blocked(R::Decision, ReturnTo::InProgress),
            MoveFacts {
                live_task: Some("headwork-x"),
                ..FRESH
            },
            S::InProgress,
            MoveKind::Unblock,
        ),
    ] {
        rows.push((from, Target::Unblock, A::User, facts, want, kind));
    }
    for from in [
        blocked(R::Decision, ReturnTo::InProgress),
        blocked(R::Event, ReturnTo::InProgress),
        blocked(R::Event, ReturnTo::Backlog),
    ] {
        rows.push((
            from,
            Target::Backlog,
            A::User,
            FRESH,
            S::Backlog,
            MoveKind::Later,
        ));
    }
    rows.push((
        S::Backlog,
        Target::InProgress,
        A::Headwork,
        FRESH,
        S::InProgress,
        MoveKind::Start,
    ));
    rows.push((
        S::Backlog,
        Target::InProgress,
        A::Headwork,
        ANALYZE,
        S::InProgress,
        MoveKind::Analyze,
    ));
    rows.push((
        blocked(R::TaskLost, ReturnTo::InProgress),
        Target::InProgress,
        A::User,
        FRESH,
        S::InProgress,
        MoveKind::Respawn,
    ));
    for actor in [A::Headwork, A::Worker] {
        rows.push((
            S::InProgress,
            review(),
            actor,
            ENDING,
            blocked_review(),
            MoveKind::Analysis,
        ));
    }
    rows.push((
        S::InProgress,
        review(),
        A::Headwork,
        MoveFacts {
            is_epic: true,
            ..ENDING
        },
        blocked_review(),
        MoveKind::Analysis,
    ));
    rows
}

fn blocked_review() -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason: R::Decision,
        note: Some("analysis ready: task t ended".to_owned()),
        before: ReturnTo::InProgress,
    })
}

#[test]
fn every_idea_flow_row_is_allowed_for_its_actor() {
    for (from, to, actor, facts, want, kind) in allowed_rows() {
        let found = transition(Some(&from), &to, actor, &facts);
        assert_eq!(
            found.as_ref().map(|step| (&step.to, step.kind)),
            Ok((&want, kind)),
            "{from:?} -> {to:?} by {actor} via {:?}",
            facts.via
        );
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one row per refused line of the idea flow table"
)]
fn refused_rows() -> Vec<(BacklogStatus, Target, A, MoveFacts<'static>, MoveRefusal)> {
    use BacklogStatus as S;
    let not = |actor, from: &str, to| MoveRefusal::NotAllowed {
        actor,
        from: from.to_owned(),
        to,
    };
    let in_review = blocked(R::Decision, ReturnTo::InProgress);
    vec![
        (
            S::Backlog,
            Target::InProgress,
            A::User,
            FRESH,
            MoveRefusal::NotAnalyzed,
        ),
        (
            S::Backlog,
            Target::InProgress,
            A::User,
            FRESH,
            MoveRefusal::NotAnalyzed,
        ),
        (
            blocked(R::Decision, ReturnTo::Backlog),
            Target::InProgress,
            A::Headwork,
            ANALYZE,
            not(A::Headwork, "blocked", "in_progress"),
        ),
        (
            blocked(R::TaskLost, ReturnTo::InProgress),
            Target::InProgress,
            A::Headwork,
            ANALYZE,
            not(A::Headwork, "blocked", "in_progress"),
        ),
        (
            S::Backlog,
            Target::InProgress,
            A::Headwork,
            MoveFacts {
                analyzed: true,
                ..ANALYZE
            },
            not(A::Headwork, "backlog", "in_progress"),
        ),
        (
            S::Backlog,
            Target::InProgress,
            A::Worker,
            MoveFacts {
                linked_to_actor: true,
                ..ANALYZE
            },
            not(A::Worker, "backlog", "in_progress"),
        ),
        (
            S::InProgress,
            Target::InProgress,
            A::User,
            ANALYZE,
            not(A::User, "in_progress", "in_progress"),
        ),
        (
            S::Done,
            Target::InProgress,
            A::User,
            ANALYZE,
            not(A::User, "done", "in_progress"),
        ),
        (
            S::Cancelled,
            Target::InProgress,
            A::User,
            ANALYZE,
            not(A::User, "cancelled", "in_progress"),
        ),
        (
            blocked(R::Event, ReturnTo::InProgress),
            Target::InProgress,
            A::User,
            ANALYZE,
            not(A::User, "blocked", "in_progress"),
        ),
        (
            blocked(R::Depends, ReturnTo::Backlog),
            Target::InProgress,
            A::User,
            ANALYZE,
            not(A::User, "blocked", "in_progress"),
        ),
        (
            S::Backlog,
            Target::InProgress,
            A::User,
            MoveFacts {
                live_task: Some("headwork-x"),
                ..ANALYZE
            },
            MoveRefusal::TaskWorks("headwork-x".to_owned()),
        ),
        (
            S::Backlog,
            Target::InProgress,
            A::User,
            MoveFacts {
                has_project: false,
                ..ANALYZE
            },
            MoveRefusal::NoProject,
        ),
        (
            S::Backlog,
            Target::InProgress,
            A::User,
            MoveFacts {
                open_dependencies: 1,
                ..ANALYZE
            },
            MoveRefusal::Dependencies {
                open: 1,
                cancelled: 0,
            },
        ),
        (
            S::InProgress,
            review(),
            A::Headwork,
            MoveFacts {
                linked_to_actor: false,
                ..ENDING
            },
            not(A::Headwork, "in_progress", "blocked"),
        ),
        (
            S::InProgress,
            review(),
            A::User,
            ENDING,
            not(A::User, "in_progress", "blocked"),
        ),
        (
            S::Backlog,
            review(),
            A::Headwork,
            ENDING,
            not(A::Headwork, "backlog", "blocked"),
        ),
        (
            S::InProgress,
            Target::Blocked {
                reason: R::Event,
                note: None,
            },
            A::Headwork,
            ENDING,
            not(A::Headwork, "in_progress", "blocked"),
        ),
        (
            S::InProgress,
            review(),
            A::Headwork,
            MoveFacts {
                linked_to_actor: true,
                ..FRESH
            },
            MoveRefusal::Reason {
                actor: A::Headwork,
                reason: R::Decision,
            },
        ),
        (
            in_review.clone(),
            Target::Backlog,
            A::User,
            MoveFacts {
                live_task: Some("headwork-x"),
                ..IN_REVIEW
            },
            MoveRefusal::TaskWorks("headwork-x".to_owned()),
        ),
        (
            in_review,
            Target::Backlog,
            A::Headwork,
            IN_REVIEW,
            not(A::Headwork, "blocked", "backlog"),
        ),
        (
            blocked(R::Partial, ReturnTo::InProgress),
            Target::Backlog,
            A::User,
            FRESH,
            not(A::User, "blocked", "backlog"),
        ),
        (
            blocked(R::Event, ReturnTo::InProgress),
            Target::Backlog,
            A::User,
            MoveFacts {
                live_task: Some("headwork-x"),
                ..FRESH
            },
            MoveRefusal::TaskWorks("headwork-x".to_owned()),
        ),
        (
            blocked(R::TaskLost, ReturnTo::InProgress),
            Target::Backlog,
            A::User,
            FRESH,
            not(A::User, "blocked", "backlog"),
        ),
    ]
}

#[test]
fn every_refused_idea_flow_move_says_why() {
    for (from, to, actor, facts, want) in refused_rows() {
        assert_eq!(
            transition(Some(&from), &to, actor, &facts),
            Err(want.clone()),
            "{from:?} -> {to:?} by {actor} via {:?}",
            facts.via
        );
        assert!(!want.to_string().is_empty(), "{want:?} has a message");
    }
}

#[test]
fn the_not_analyzed_refusal_names_both_ways_out() {
    let text = MoveRefusal::NotAnalyzed.to_string();
    assert!(
        text.contains("backlog analyze") && text.contains("spawn --backlog"),
        "{text}"
    );
}

#[test]
fn analyze_links_the_analyzer_while_analysis_and_later_end_the_link() {
    let analyze = transition(
        Some(&BacklogStatus::Backlog),
        &Target::InProgress,
        A::User,
        &ANALYZE,
    );
    assert_eq!(
        analyze.map(|step| (step.link, step.dates)),
        Ok((LinkEffect::Set, DateEffect::Keep))
    );
    let analysis = transition(
        Some(&BacklogStatus::InProgress),
        &review(),
        A::Headwork,
        &ENDING,
    );
    assert_eq!(
        analysis.map(|step| (step.link, step.dates)),
        Ok((LinkEffect::Clear, DateEffect::Keep))
    );
    let later = transition(
        Some(&blocked(R::Decision, ReturnTo::InProgress)),
        &Target::Backlog,
        A::User,
        &IN_REVIEW,
    );
    assert_eq!(
        later.map(|step| (step.link, step.dates)),
        Ok((LinkEffect::Clear, DateEffect::Keep))
    );
}

#[test]
fn the_move_kinds_and_vias_have_their_snake_case_words() {
    for (kind, word) in [
        (MoveKind::Analyze, "analyze"),
        (MoveKind::Analysis, "analysis"),
        (MoveKind::Later, "later"),
    ] {
        assert_eq!(
            serde_json::to_value(kind).ok(),
            Some(serde_json::json!(word))
        );
    }
    assert_eq!(MoveVia::default(), MoveVia::Plain);
    assert_eq!(
        serde_json::to_value(MoveVia::Analysis).ok(),
        Some(serde_json::json!("analysis"))
    );
}

#[test]
fn the_analyzer_end_table() {
    let analyzed = || {
        Some(TaskEndEffect::Analyzed {
            note: "analysis ready: task t ended".to_owned(),
        })
    };
    let lost = |note: &str| {
        Some(TaskEndEffect::Lost {
            note: note.to_owned(),
        })
    };
    let cases = [
        (TaskState::Merged, analyzed()),
        (TaskState::Closed, analyzed()),
        (TaskState::Dropped, lost("task t dropped")),
        (TaskState::Failed, lost("task t failed")),
        (TaskState::Queued, None),
        (TaskState::Spawning, None),
        (TaskState::Working, None),
        (TaskState::NeedsUser, None),
        (TaskState::InReview, None),
        (TaskState::Closing, None),
        (TaskState::Interrupted, None),
        (TaskState::Parking, None),
        (TaskState::Parked, None),
    ];
    for (state, want) in cases {
        assert_eq!(on_analyzer_end(state, "t"), want, "{state}");
    }
}

#[test]
fn the_analyzer_end_is_a_move_headwork_may_make_for_a_plain_item_and_an_epic() {
    let effect = TaskEndEffect::Analyzed {
        note: "n".to_owned(),
    };
    assert_eq!(effect.via(), MoveVia::Analysis);
    assert_eq!(
        TaskEndEffect::Lost {
            note: "n".to_owned()
        }
        .via(),
        MoveVia::Plain
    );
    for is_epic in [false, true] {
        let facts = MoveFacts {
            via: effect.via(),
            linked_to_actor: true,
            is_epic,
            ..FRESH
        };
        let step = transition(
            Some(&BacklogStatus::InProgress),
            &effect.target(),
            A::Headwork,
            &facts,
        );
        assert_eq!(
            step.map(|step| step.kind),
            Ok(MoveKind::Analysis),
            "epic {is_epic}"
        );
    }
}

#[test]
fn an_item_becomes_an_epic_only_once_for_its_analyzer_while_under_analysis() {
    let ok = MakeEpicFacts {
        kind: ItemKind::Item,
        has_parent: false,
        status: ItemStatus::InProgress,
        actor_is_analyzer: true,
    };
    let cases = [
        (ok, Ok(())),
        (
            MakeEpicFacts {
                kind: ItemKind::Epic,
                ..ok
            },
            Err(KindRefusal::AlreadyEpic),
        ),
        (
            MakeEpicFacts {
                has_parent: true,
                ..ok
            },
            Err(KindRefusal::Child),
        ),
        (
            MakeEpicFacts {
                status: ItemStatus::Backlog,
                ..ok
            },
            Err(KindRefusal::NotUnderAnalysis(ItemStatus::Backlog)),
        ),
        (
            MakeEpicFacts {
                status: ItemStatus::Blocked,
                ..ok
            },
            Err(KindRefusal::NotUnderAnalysis(ItemStatus::Blocked)),
        ),
        (
            MakeEpicFacts {
                actor_is_analyzer: false,
                ..ok
            },
            Err(KindRefusal::NotItsAnalyzer),
        ),
    ];
    for (facts, want) in cases {
        assert_eq!(check_make_epic(&facts), want, "{facts:?}");
        if let Err(refusal) = want {
            assert!(!refusal.to_string().is_empty(), "{refusal:?}");
        }
    }
}

fn any_actor() -> impl Strategy<Value = A> {
    prop_oneof![
        Just(A::User),
        Just(A::User),
        Just(A::Explorer),
        Just(A::Worker),
        Just(A::Headwork),
    ]
}

fn any_via() -> impl Strategy<Value = MoveVia> {
    prop_oneof![
        Just(MoveVia::Plain),
        Just(MoveVia::Spawn),
        Just(MoveVia::Analyze),
        Just(MoveVia::Analysis),
        Just(MoveVia::Grill),
    ]
}

proptest! {
    #[test]
    fn only_the_user_or_headwork_on_a_fresh_idea_analyzes_and_no_bare_start_skips_the_analysis(
        actor in any_actor(),
        via in any_via(),
        analyzed in any::<bool>(),
        linked in any::<bool>(),
        live in any::<bool>(),
        project in any::<bool>(),
        open in 0_usize..2,
    ) {
        let facts = MoveFacts {
            via,
            analyzed,
            linked_to_actor: linked,
            live_task: live.then_some("t"),
            has_project: project,
            open_dependencies: open,
            in_actor_epic: true,
            ..FRESH
        };
        let found = transition(Some(&BacklogStatus::Backlog), &Target::InProgress, actor, &facts);
        if let Ok(step) = &found {
            prop_assert!(
                step.kind != MoveKind::Analyze
                    || matches!(actor, A::User)
                    || (actor == A::Headwork && !analyzed),
                "{actor} analyzed"
            );
            prop_assert!(
                analyzed || via != MoveVia::Plain || !matches!(actor, A::User),
                "a bare start of an unanalyzed item by {actor} passed"
            );
            prop_assert!(!live && project && open == 0, "a start passed a live task, no project or a dependency");
        }
        if matches!(actor, A::User) && via == MoveVia::Plain && !analyzed {
            prop_assert_eq!(found, Err(MoveRefusal::NotAnalyzed));
        }
    }
}
