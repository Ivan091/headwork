//! The analyzer's grill (`docs/backlog.md`, section 15, "The grill"): the pick's words and the guard rows of the analyzer's Go, Park
//! and Drop.

use headwork_core::backlog::{
    BacklogActor as A, BacklogStatus, Block, BlockReason as R, DateEffect, GrillPick, LinkEffect,
    MoveFacts, MoveKind, MoveRefusal, MoveVia, ReturnTo, Target, drop_cancels_child, transition,
};
use proptest::prelude::*;

const GRILL: MoveFacts<'static> = MoveFacts {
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
    via: MoveVia::Grill,
    analyzed: true,
    analysis_block: true,
    made_analysis_block: true,
    in_grilled_epic: false,
    go_default: false,
    live_children: 0,
    before_pause: None,
    desk_plan: None,
};

const DROPPED: MoveFacts<'static> = MoveFacts {
    reason: Some("dropped at the grill"),
    ..GRILL
};

fn review() -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason: R::Decision,
        note: Some("analysis ready: single, park".to_owned()),
        before: ReturnTo::InProgress,
    })
}

#[test]
fn a_pick_has_its_word_both_ways() {
    for &pick in GrillPick::ALL {
        assert_eq!(pick.as_str().parse::<GrillPick>(), Ok(pick));
        assert_eq!(pick.to_string(), pick.as_str());
        assert_eq!(
            serde_json::to_value(pick).ok(),
            Some(serde_json::json!(pick.as_str()))
        );
    }
    assert!("Go".parse::<GrillPick>().is_err());
    assert_eq!(
        serde_json::to_value(MoveVia::Grill).ok(),
        Some(serde_json::json!("grill"))
    );
}

#[test]
fn the_analyzer_parks_or_drops_its_own_analysis_block() {
    let park = transition(Some(&review()), &Target::Backlog, A::Worker, &GRILL);
    assert_eq!(
        park.as_ref()
            .map(|step| (step.to.clone(), step.kind, step.link, step.dates)),
        Ok((
            BacklogStatus::Backlog,
            MoveKind::Later,
            LinkEffect::Clear,
            DateEffect::Keep
        ))
    );
    let drop = transition(Some(&review()), &Target::Cancelled, A::Worker, &DROPPED);
    assert_eq!(
        drop.as_ref()
            .map(|step| (step.to.clone(), step.kind, step.link, step.dates)),
        Ok((
            BacklogStatus::Cancelled,
            MoveKind::Cancel,
            LinkEffect::Clear,
            DateEffect::Stamp
        ))
    );
}

const GO: MoveFacts<'static> = MoveFacts {
    go_default: true,
    ..GRILL
};

#[test]
fn the_analyzer_starts_its_own_analysis_block_only_after_the_user_s_go() {
    let go = transition(Some(&review()), &Target::Unblock, A::Worker, &GO);
    assert_eq!(
        go.as_ref().map(|step| (step.to.clone(), step.kind)),
        Ok((BacklogStatus::InProgress, MoveKind::Unblock)),
        "back to the status it had before the block"
    );
    let from_backlog = BacklogStatus::Blocked(Block {
        reason: R::Decision,
        note: None,
        before: ReturnTo::Backlog,
    });
    assert_eq!(
        transition(Some(&from_backlog), &Target::Unblock, A::Worker, &GO).map(|step| step.to),
        Ok(BacklogStatus::Backlog)
    );
    assert_eq!(
        transition(Some(&review()), &Target::Unblock, A::Worker, &GRILL),
        Err(MoveRefusal::ParkRequested)
    );
    assert_eq!(
        transition(Some(&review()), &Target::Unblock, A::Worker, &DROPPED),
        Err(MoveRefusal::ParkRequested),
        "a Park or Drop fact is no Go"
    );
    let not_mine = MoveFacts {
        made_analysis_block: false,
        ..GO
    };
    assert_eq!(
        transition(Some(&review()), &Target::Unblock, A::Worker, &not_mine),
        Err(MoveRefusal::NotLinked)
    );
    let live = MoveFacts {
        live_task: Some("t"),
        ..GO
    };
    assert_eq!(
        transition(Some(&review()), &Target::Unblock, A::Worker, &live),
        Err(MoveRefusal::TaskWorks("t".to_owned()))
    );
    let no_analysis = MoveFacts {
        analysis_block: false,
        ..GO
    };
    let event = BacklogStatus::Blocked(Block {
        reason: R::Event,
        note: None,
        before: ReturnTo::InProgress,
    });
    let refused: Vec<(BacklogStatus, Target, A, MoveFacts<'static>)> = vec![
        (review(), Target::Unblock, A::Worker, no_analysis),
        (event, Target::Unblock, A::Worker, GO),
        (BacklogStatus::InProgress, Target::Unblock, A::Worker, GO),
        (BacklogStatus::Backlog, Target::Unblock, A::Worker, GO),
        (review(), Target::InProgress, A::Worker, GO),
        (review(), Target::Unblock, A::User, GO),
        (review(), Target::Unblock, A::User, GO),
        (review(), Target::Unblock, A::Headwork, GO),
        (review(), Target::Unblock, A::Explorer, GO),
    ];
    for (from, to, actor, facts) in refused {
        let found = transition(Some(&from), &to, actor, &facts);
        assert!(
            found.is_err(),
            "{from:?} -> {to:?} by {actor} with {facts:?}: {found:?}"
        );
    }
}

#[test]
fn an_accepted_reject_finishes_the_analysis_block_unless_a_park_was_requested() {
    let done = transition(Some(&review()), &Target::Done, A::Worker, &GO);
    assert_eq!(done.map(|step| step.to), Ok(BacklogStatus::Done));
    assert!(transition(Some(&review()), &Target::Done, A::Worker, &DROPPED).is_err());
}

#[test]
fn without_the_grill_the_analyzer_never_starts_its_analysis_block() {
    for via in [MoveVia::Plain, MoveVia::Analysis, MoveVia::Spawn] {
        let facts = MoveFacts { via, ..GO };
        for to in [Target::Unblock, Target::InProgress] {
            assert_eq!(
                transition(Some(&review()), &to, A::Worker, &facts),
                Err(MoveRefusal::NotLinked),
                "{via:?} {to:?}"
            );
        }
    }
}

#[test]
fn every_other_grill_move_is_refused() {
    let not_mine = MoveFacts {
        made_analysis_block: false,
        in_grilled_epic: false,
        go_default: false,
        ..DROPPED
    };
    let no_analysis = MoveFacts {
        analysis_block: false,
        ..DROPPED
    };
    let live = MoveFacts {
        live_task: Some("t"),
        ..DROPPED
    };
    let blank = MoveFacts {
        reason: Some("  "),
        ..GRILL
    };
    let event = BacklogStatus::Blocked(Block {
        reason: R::Event,
        note: None,
        before: ReturnTo::InProgress,
    });
    let cases: Vec<(BacklogStatus, Target, A, MoveFacts<'static>)> = vec![
        (review(), Target::Backlog, A::Worker, not_mine),
        (review(), Target::Cancelled, A::Worker, not_mine),
        (review(), Target::Backlog, A::Worker, no_analysis),
        (review(), Target::Cancelled, A::Worker, no_analysis),
        (review(), Target::Backlog, A::Worker, live),
        (review(), Target::Cancelled, A::Worker, live),
        (review(), Target::Cancelled, A::Worker, GRILL),
        (review(), Target::Cancelled, A::Worker, blank),
        (review(), Target::Done, A::Worker, DROPPED),
        (review(), Target::Unblock, A::Worker, DROPPED),
        (review(), Target::InProgress, A::Worker, DROPPED),
        (event, Target::Backlog, A::Worker, DROPPED),
        (
            BacklogStatus::InProgress,
            Target::Backlog,
            A::Worker,
            DROPPED,
        ),
        (
            BacklogStatus::InProgress,
            Target::Cancelled,
            A::Worker,
            DROPPED,
        ),
        (
            BacklogStatus::Backlog,
            Target::Cancelled,
            A::Worker,
            DROPPED,
        ),
        (BacklogStatus::Done, Target::Cancelled, A::Worker, DROPPED),
        (review(), Target::Backlog, A::User, DROPPED),
        (review(), Target::Cancelled, A::User, DROPPED),
        (review(), Target::Backlog, A::User, DROPPED),
        (review(), Target::Cancelled, A::User, DROPPED),
        (review(), Target::Backlog, A::Headwork, DROPPED),
        (review(), Target::Cancelled, A::Explorer, DROPPED),
    ];
    for (from, to, actor, facts) in cases {
        let found = transition(Some(&from), &to, actor, &facts);
        assert!(
            found.is_err(),
            "{from:?} -> {to:?} by {actor} with {facts:?}: {found:?}"
        );
    }
    assert_eq!(
        transition(Some(&review()), &Target::Backlog, A::Worker, &not_mine),
        Err(MoveRefusal::NotLinked)
    );
    assert_eq!(
        transition(Some(&review()), &Target::Backlog, A::Worker, &live),
        Err(MoveRefusal::TaskWorks("t".to_owned()))
    );
    assert_eq!(
        transition(Some(&review()), &Target::Cancelled, A::Worker, &GRILL),
        Err(MoveRefusal::ReasonRequired)
    );
}

#[test]
fn without_the_grill_the_analyzer_never_parks_or_drops() {
    for via in [MoveVia::Plain, MoveVia::Analysis, MoveVia::Spawn] {
        let facts = MoveFacts { via, ..DROPPED };
        for to in [Target::Backlog, Target::Cancelled] {
            assert!(
                transition(Some(&review()), &to, A::Worker, &facts).is_err(),
                "{via:?} {to:?}"
            );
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

fn any_target() -> impl Strategy<Value = Target> {
    prop_oneof![
        Just(Target::Backlog),
        Just(Target::InProgress),
        Just(Target::Unblock),
        Just(Target::Done),
        Just(Target::Cancelled),
        Just(Target::Unlink),
        Just(Target::Blocked {
            reason: R::Decision,
            note: None
        }),
    ]
}

proptest! {
    #[test]
    fn a_grill_move_is_only_the_analyzer_s_start_later_or_cancel_of_its_own_analysis_block(
        actor in any_actor(),
        to in any_target(),
        linked in any::<bool>(),
        block in any::<bool>(),
        live in any::<bool>(),
        reason in any::<bool>(),
        from_review in any::<bool>(),
        go in any::<bool>(),
    ) {
        let facts = MoveFacts {
            made_analysis_block: linked,
            in_grilled_epic: false,
            go_default: go,
            analysis_block: block,
            live_task: live.then_some("t"),
            reason: reason.then_some("dropped at the grill"),
            ..GRILL
        };
        let from = if from_review { review() } else { BacklogStatus::InProgress };
        if let Ok(step) = transition(Some(&from), &to, actor, &facts) {
            prop_assert_eq!(actor, A::Worker);
            prop_assert!(linked && block && !live && from_review);
            prop_assert!(matches!(step.kind, MoveKind::Later | MoveKind::Cancel | MoveKind::Unblock | MoveKind::Finish), "{:?}", step.kind);
            prop_assert!(step.kind != MoveKind::Cancel || reason);
            prop_assert!(step.kind != MoveKind::Unblock || go);
            prop_assert!(step.kind != MoveKind::Finish || go);
        }
    }
}

const CHILD: MoveFacts<'static> = MoveFacts {
    made_analysis_block: false,
    analysis_block: false,
    in_grilled_epic: true,
    go_default: false,
    ..DROPPED
};

const fn blocked(reason: R) -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason,
        note: None,
        before: ReturnTo::Backlog,
    })
}

#[test]
fn a_drop_takes_exactly_the_open_children_no_live_task_works_on() {
    let table: &[(BacklogStatus, bool, bool)] = &[
        (BacklogStatus::Backlog, false, true),
        (BacklogStatus::InProgress, false, true),
        (blocked(R::Decision), false, true),
        (blocked(R::Event), false, true),
        (BacklogStatus::Backlog, true, false),
        (BacklogStatus::InProgress, true, false),
        (blocked(R::Event), true, false),
        (BacklogStatus::Done, false, false),
        (BacklogStatus::Cancelled, false, false),
    ];
    for (status, live, cancels) in table {
        assert_eq!(
            drop_cancels_child(status, *live),
            *cancels,
            "{status:?} {live}"
        );
        let facts = MoveFacts {
            live_task: live.then_some("t"),
            ..CHILD
        };
        let found = transition(Some(status), &Target::Cancelled, A::Worker, &facts);
        assert_eq!(
            found.map(|step| (step.to, step.kind)).ok(),
            cancels.then_some((BacklogStatus::Cancelled, MoveKind::Cancel)),
            "{status:?} {live}"
        );
    }
    let live = MoveFacts {
        live_task: Some("t"),
        ..CHILD
    };
    assert_eq!(
        transition(
            Some(&BacklogStatus::InProgress),
            &Target::Cancelled,
            A::Worker,
            &live
        ),
        Err(MoveRefusal::TaskWorks("t".to_owned()))
    );
}

#[test]
fn a_dropped_epic_s_child_is_cancelled_only_by_the_analyzer_with_a_reason() {
    let no_reason = MoveFacts {
        reason: None,
        ..CHILD
    };
    assert_eq!(
        transition(
            Some(&BacklogStatus::Backlog),
            &Target::Cancelled,
            A::Worker,
            &no_reason
        ),
        Err(MoveRefusal::ReasonRequired)
    );
    let elsewhere = MoveFacts {
        in_grilled_epic: false,
        go_default: false,
        ..CHILD
    };
    assert_eq!(
        transition(
            Some(&BacklogStatus::Backlog),
            &Target::Cancelled,
            A::Worker,
            &elsewhere
        ),
        Err(MoveRefusal::NotLinked)
    );
    for actor in [A::User, A::User, A::Explorer, A::Headwork] {
        assert!(
            transition(
                Some(&BacklogStatus::Backlog),
                &Target::Cancelled,
                actor,
                &CHILD
            )
            .is_err(),
            "{actor}"
        );
    }
    for to in [
        Target::Backlog,
        Target::Done,
        Target::Unblock,
        Target::InProgress,
    ] {
        assert!(
            transition(Some(&BacklogStatus::Backlog), &to, A::Worker, &CHILD).is_err(),
            "{to:?}"
        );
    }
    let plain = MoveFacts {
        via: MoveVia::Plain,
        ..CHILD
    };
    assert!(
        transition(
            Some(&BacklogStatus::Backlog),
            &Target::Cancelled,
            A::Worker,
            &plain
        )
        .is_err(),
        "only via the grill"
    );
}
