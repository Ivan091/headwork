//! The backlog status guard and the task-end table (`docs/backlog.md`, section 10), row by row.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::TaskState;
use headwork_core::backlog::{
    BacklogActor as A, BacklogStatus, Block, BlockReason as R, DESK_PLAN_REASON, DateEffect,
    DeskPlanFacts, EndedBy, ItemKind, ItemMove, ItemStatus, LinkEffect, LinkedEnd, MoveFacts,
    MoveKind, MoveRefusal, MoveVia, ReturnTo, Target, TaskEndEffect, TaskOutcome, on_linked_end,
    on_task_end, transition,
};

fn blocked(reason: R, before: ReturnTo) -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason,
        note: Some("why".to_owned()),
        before,
    })
}

fn block_with(note: &str) -> Target {
    Target::Blocked {
        reason: R::Event,
        note: Some(note.to_owned()),
    }
}

fn block(reason: R) -> Target {
    Target::Blocked {
        reason,
        note: Some("why".to_owned()),
    }
}

const PLAIN: MoveFacts<'static> = MoveFacts {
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
    analyzed: true,
    analysis_block: false,
    made_analysis_block: false,
    in_grilled_epic: false,
    go_default: false,
    live_children: 0,
    before_pause: None,
    desk_plan: None,
};

const OWN: MoveFacts<'static> = MoveFacts {
    linked_to_actor: true,
    ..PLAIN
};

const OWN_LIVE: MoveFacts<'static> = MoveFacts {
    linked_to_actor: true,
    live_task: Some("headwork-x"),
    ..PLAIN
};

const EPIC: MoveFacts<'static> = MoveFacts {
    in_actor_epic: true,
    ..PLAIN
};

const LIVE: MoveFacts<'static> = MoveFacts {
    live_task: Some("headwork-x"),
    ..PLAIN
};

const REASON: MoveFacts<'static> = MoveFacts {
    reason: Some("the user said so"),
    ..PLAIN
};

type Row = (
    Option<BacklogStatus>,
    Target,
    A,
    MoveFacts<'static>,
    BacklogStatus,
    MoveKind,
);

#[expect(
    clippy::too_many_lines,
    reason = "one row per line of the transition table"
)]
fn allowed_rows() -> Vec<Row> {
    use BacklogStatus as S;
    let lost = || blocked(R::TaskLost, ReturnTo::InProgress);
    let partial = || blocked(R::Partial, ReturnTo::InProgress);
    let decided_backlog = || blocked(R::Decision, ReturnTo::Backlog);
    let event_progress = || blocked(R::Event, ReturnTo::InProgress);
    vec![
        (
            None,
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Add,
        ),
        (
            None,
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Add,
        ),
        (
            None,
            Target::Backlog,
            A::Explorer,
            PLAIN,
            S::Backlog,
            MoveKind::Add,
        ),
        (
            None,
            Target::Backlog,
            A::Headwork,
            PLAIN,
            S::Backlog,
            MoveKind::Add,
        ),
        (
            None,
            block(R::Depends),
            A::Explorer,
            EPIC,
            blocked(R::Depends, ReturnTo::Backlog),
            MoveKind::Add,
        ),
        (
            Some(S::Backlog),
            Target::InProgress,
            A::User,
            PLAIN,
            S::InProgress,
            MoveKind::Start,
        ),
        (
            Some(S::Backlog),
            Target::InProgress,
            A::User,
            PLAIN,
            S::InProgress,
            MoveKind::Start,
        ),
        (
            Some(S::Backlog),
            Target::InProgress,
            A::Headwork,
            PLAIN,
            S::InProgress,
            MoveKind::Start,
        ),
        (
            Some(S::InProgress),
            Target::InProgress,
            A::User,
            PLAIN,
            S::InProgress,
            MoveKind::Relink,
        ),
        (
            Some(S::InProgress),
            Target::InProgress,
            A::User,
            PLAIN,
            S::InProgress,
            MoveKind::Relink,
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::Headwork,
            LIVE,
            S::Done,
            MoveKind::MergeFinish,
        ),
        (
            Some(S::Done),
            Target::Unlink,
            A::Headwork,
            PLAIN,
            S::Done,
            MoveKind::Unlink,
        ),
        (
            Some(lost()),
            Target::Unlink,
            A::Headwork,
            PLAIN,
            lost(),
            MoveKind::Unlink,
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::Headwork,
            PLAIN,
            S::Done,
            MoveKind::Finish,
        ),
        (
            Some(S::Backlog),
            Target::Done,
            A::User,
            PLAIN,
            S::Done,
            MoveKind::Finish,
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::User,
            PLAIN,
            S::Done,
            MoveKind::Finish,
        ),
        (
            Some(lost()),
            Target::Done,
            A::User,
            PLAIN,
            S::Done,
            MoveKind::Finish,
        ),
        (
            Some(S::InProgress),
            block(R::Decision),
            A::Worker,
            OWN,
            blocked(R::Decision, ReturnTo::InProgress),
            MoveKind::Block,
        ),
        (
            Some(S::InProgress),
            block(R::Event),
            A::Worker,
            OWN,
            event_progress(),
            MoveKind::Block,
        ),
        (
            Some(S::InProgress),
            block(R::TaskLost),
            A::Headwork,
            PLAIN,
            lost(),
            MoveKind::Block,
        ),
        (
            Some(S::InProgress),
            block(R::Partial),
            A::Headwork,
            PLAIN,
            partial(),
            MoveKind::Block,
        ),
        (
            Some(S::InProgress),
            block(R::Event),
            A::User,
            LIVE,
            event_progress(),
            MoveKind::Block,
        ),
        (
            Some(S::InProgress),
            block(R::Event),
            A::User,
            PLAIN,
            event_progress(),
            MoveKind::Block,
        ),
        (
            Some(S::Backlog),
            block(R::Depends),
            A::Explorer,
            EPIC,
            blocked(R::Depends, ReturnTo::Backlog),
            MoveKind::Block,
        ),
        (
            Some(S::Backlog),
            block(R::DepCancelled),
            A::Headwork,
            PLAIN,
            blocked(R::DepCancelled, ReturnTo::Backlog),
            MoveKind::Block,
        ),
        (
            Some(S::Backlog),
            block(R::Event),
            A::User,
            PLAIN,
            blocked(R::Event, ReturnTo::Backlog),
            MoveKind::Block,
        ),
        (
            Some(S::Backlog),
            block(R::Decision),
            A::User,
            PLAIN,
            decided_backlog(),
            MoveKind::Block,
        ),
        (
            Some(S::Backlog),
            block(R::Decision),
            A::User,
            PLAIN,
            decided_backlog(),
            MoveKind::Block,
        ),
        (
            Some(blocked(R::Depends, ReturnTo::Backlog)),
            Target::Unblock,
            A::Headwork,
            PLAIN,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            Some(lost()),
            Target::Unblock,
            A::Headwork,
            PLAIN,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            Some(blocked(R::Partial, ReturnTo::InProgress)),
            Target::Unblock,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            Some(lost()),
            Target::Unblock,
            A::User,
            LIVE,
            S::InProgress,
            MoveKind::Unblock,
        ),
        (
            Some(event_progress()),
            Target::Unblock,
            A::Worker,
            OWN_LIVE,
            S::InProgress,
            MoveKind::Unblock,
        ),
        (
            Some(event_progress()),
            Target::Unblock,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            Some(blocked(R::Decision, ReturnTo::InProgress)),
            Target::Unblock,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            Some(blocked(R::Decision, ReturnTo::InProgress)),
            Target::Unblock,
            A::User,
            LIVE,
            S::InProgress,
            MoveKind::Unblock,
        ),
        (
            Some(blocked(R::Decision, ReturnTo::InProgress)),
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Later,
        ),
        (
            Some(event_progress()),
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Later,
        ),
        (
            Some(blocked(R::Event, ReturnTo::Backlog)),
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Later,
        ),
        (
            Some(decided_backlog()),
            Target::Unblock,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            Some(decided_backlog()),
            Target::Unblock,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Unblock,
        ),
        (
            Some(lost()),
            Target::InProgress,
            A::Headwork,
            PLAIN,
            S::InProgress,
            MoveKind::Respawn,
        ),
        (
            Some(partial()),
            Target::InProgress,
            A::User,
            PLAIN,
            S::InProgress,
            MoveKind::Respawn,
        ),
        (
            Some(lost()),
            Target::InProgress,
            A::User,
            PLAIN,
            S::InProgress,
            MoveKind::Respawn,
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::User,
            PLAIN,
            S::Cancelled,
            MoveKind::Cancel,
        ),
        (
            Some(S::InProgress),
            Target::Cancelled,
            A::User,
            PLAIN,
            S::Cancelled,
            MoveKind::Cancel,
        ),
        (
            Some(lost()),
            Target::Cancelled,
            A::User,
            PLAIN,
            S::Cancelled,
            MoveKind::Cancel,
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::User,
            REASON,
            S::Cancelled,
            MoveKind::Cancel,
        ),
        (
            Some(S::InProgress),
            Target::Cancelled,
            A::User,
            REASON,
            S::Cancelled,
            MoveKind::Cancel,
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::Explorer,
            EPIC,
            S::Cancelled,
            MoveKind::Cancel,
        ),
        (
            Some(blocked(R::Depends, ReturnTo::Backlog)),
            Target::Cancelled,
            A::Explorer,
            EPIC,
            S::Cancelled,
            MoveKind::Cancel,
        ),
        (
            Some(S::Done),
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Reopen,
        ),
        (
            Some(S::Cancelled),
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Reopen,
        ),
        (
            Some(S::Done),
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Reopen,
        ),
        (
            Some(S::Cancelled),
            Target::Backlog,
            A::User,
            PLAIN,
            S::Backlog,
            MoveKind::Reopen,
        ),
        (
            Some(S::Done),
            Target::InProgress,
            A::Headwork,
            LIVE,
            S::InProgress,
            MoveKind::Unfinish,
        ),
    ]
}

#[test]
fn every_row_of_the_table_is_allowed_for_its_actor() {
    for (from, to, actor, facts, want, kind) in allowed_rows() {
        let found = transition(from.as_ref(), &to, actor, &facts);
        assert_eq!(
            found.as_ref().map(|step| (&step.to, step.kind)),
            Ok((&want, kind)),
            "{from:?} -> {to:?} by {actor}"
        );
        assert_eq!(
            found.map(|step| step.from).ok().flatten(),
            from.as_ref().map(BacklogStatus::kind),
            "the move names its start"
        );
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one row per line of the transition table"
)]
fn refused_rows() -> Vec<(
    Option<BacklogStatus>,
    Target,
    A,
    MoveFacts<'static>,
    MoveRefusal,
)> {
    use BacklogStatus as S;
    let not = |actor, from: &str, to| MoveRefusal::NotAllowed {
        actor,
        from: from.to_owned(),
        to,
    };
    let task = || "headwork-x".to_owned();
    let lost = || blocked(R::TaskLost, ReturnTo::InProgress);
    let partial = || blocked(R::Partial, ReturnTo::InProgress);
    let event_progress = || blocked(R::Event, ReturnTo::InProgress);
    vec![
        (
            None,
            Target::Backlog,
            A::Worker,
            OWN,
            not(A::Worker, "new", "backlog"),
        ),
        (
            None,
            Target::Backlog,
            A::Worker,
            PLAIN,
            MoveRefusal::NotLinked,
        ),
        (
            None,
            block(R::Depends),
            A::Explorer,
            PLAIN,
            MoveRefusal::OutsideEpic,
        ),
        (
            None,
            block(R::Depends),
            A::User,
            PLAIN,
            not(A::User, "new", "blocked"),
        ),
        (
            None,
            Target::Done,
            A::User,
            PLAIN,
            not(A::User, "new", "done"),
        ),
        (
            Some(S::InProgress),
            block(R::Event),
            A::Worker,
            PLAIN,
            MoveRefusal::NotLinked,
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::Worker,
            PLAIN,
            MoveRefusal::NotLinked,
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::Explorer,
            PLAIN,
            MoveRefusal::OutsideEpic,
        ),
        (
            Some(S::Backlog),
            Target::InProgress,
            A::Explorer,
            PLAIN,
            MoveRefusal::OutsideEpic,
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::User,
            LIVE,
            MoveRefusal::FinishedByTask(task()),
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::User,
            LIVE,
            MoveRefusal::FinishedByTask(task()),
        ),
        (
            Some(lost()),
            Target::Done,
            A::User,
            LIVE,
            MoveRefusal::FinishedByTask(task()),
        ),
        (
            Some(S::Backlog),
            Target::Done,
            A::Headwork,
            PLAIN,
            not(A::Headwork, "backlog", "done"),
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::Worker,
            OWN,
            not(A::Worker, "in_progress", "done"),
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::Explorer,
            EPIC,
            not(A::Explorer, "in_progress", "done"),
        ),
        (
            Some(S::Done),
            Target::Done,
            A::Headwork,
            PLAIN,
            MoveRefusal::Already(ItemStatus::Done),
        ),
        (
            Some(S::Cancelled),
            Target::Done,
            A::User,
            PLAIN,
            not(A::User, "cancelled", "done"),
        ),
        (
            Some(S::Backlog),
            Target::InProgress,
            A::User,
            MoveFacts {
                has_project: false,
                ..PLAIN
            },
            MoveRefusal::NoProject,
        ),
        (
            Some(S::InProgress),
            Target::InProgress,
            A::User,
            LIVE,
            MoveRefusal::TaskWorks(task()),
        ),
        (
            Some(lost()),
            Target::InProgress,
            A::User,
            LIVE,
            MoveRefusal::TaskWorks(task()),
        ),
        (
            Some(S::Backlog),
            Target::InProgress,
            A::Worker,
            OWN,
            not(A::Worker, "backlog", "in_progress"),
        ),
        (
            Some(blocked(R::Decision, ReturnTo::InProgress)),
            Target::InProgress,
            A::User,
            PLAIN,
            not(A::User, "blocked", "in_progress"),
        ),
        (
            Some(blocked(R::Event, ReturnTo::Backlog)),
            Target::InProgress,
            A::User,
            PLAIN,
            not(A::User, "blocked", "in_progress"),
        ),
        (
            Some(S::Done),
            Target::InProgress,
            A::User,
            PLAIN,
            not(A::User, "done", "in_progress"),
        ),
        (
            Some(S::Cancelled),
            Target::InProgress,
            A::User,
            PLAIN,
            not(A::User, "cancelled", "in_progress"),
        ),
        (
            Some(S::InProgress),
            block(R::TaskLost),
            A::Worker,
            OWN,
            MoveRefusal::Reason {
                actor: A::Worker,
                reason: R::TaskLost,
            },
        ),
        (
            Some(S::InProgress),
            block(R::Depends),
            A::User,
            PLAIN,
            MoveRefusal::Reason {
                actor: A::User,
                reason: R::Depends,
            },
        ),
        (
            Some(S::InProgress),
            block(R::Partial),
            A::User,
            PLAIN,
            MoveRefusal::Reason {
                actor: A::User,
                reason: R::Partial,
            },
        ),
        (
            Some(S::InProgress),
            block(R::Decision),
            A::Headwork,
            PLAIN,
            MoveRefusal::Reason {
                actor: A::Headwork,
                reason: R::Decision,
            },
        ),
        (
            Some(S::Backlog),
            block(R::TaskLost),
            A::Headwork,
            PLAIN,
            MoveRefusal::Reason {
                actor: A::Headwork,
                reason: R::TaskLost,
            },
        ),
        (
            Some(S::Backlog),
            block(R::Event),
            A::Explorer,
            EPIC,
            MoveRefusal::Reason {
                actor: A::Explorer,
                reason: R::Event,
            },
        ),
        (
            Some(S::InProgress),
            block(R::Depends),
            A::Explorer,
            EPIC,
            not(A::Explorer, "in_progress", "blocked"),
        ),
        (
            Some(S::Backlog),
            block(R::Event),
            A::Worker,
            OWN,
            not(A::Worker, "backlog", "blocked"),
        ),
        (
            Some(lost()),
            block(R::Event),
            A::User,
            PLAIN,
            MoveRefusal::Already(ItemStatus::Blocked),
        ),
        (
            Some(blocked(R::Decision, ReturnTo::Backlog)),
            block(R::Event),
            A::Headwork,
            PLAIN,
            MoveRefusal::Already(ItemStatus::Blocked),
        ),
        (
            Some(blocked(R::Decision, ReturnTo::Backlog)),
            block(R::Event),
            A::User,
            MoveFacts {
                analysis_block: true,
                ..PLAIN
            },
            MoveRefusal::Already(ItemStatus::Blocked),
        ),
        (
            Some(blocked(R::Decision, ReturnTo::Backlog)),
            block(R::TaskLost),
            A::User,
            PLAIN,
            MoveRefusal::Already(ItemStatus::Blocked),
        ),
        (
            Some(S::Done),
            block(R::Event),
            A::User,
            PLAIN,
            not(A::User, "done", "blocked"),
        ),
        (
            Some(S::Cancelled),
            block(R::Event),
            A::User,
            PLAIN,
            not(A::User, "cancelled", "blocked"),
        ),
        (
            Some(S::Backlog),
            Target::Unblock,
            A::User,
            PLAIN,
            not(A::User, "backlog", "unblocked"),
        ),
        (
            Some(S::InProgress),
            Target::Unblock,
            A::Headwork,
            PLAIN,
            not(A::Headwork, "in_progress", "unblocked"),
        ),
        (
            Some(blocked(R::Depends, ReturnTo::Backlog)),
            Target::Unblock,
            A::Explorer,
            EPIC,
            not(A::Explorer, "blocked", "unblocked"),
        ),
        (
            Some(lost()),
            Target::Unblock,
            A::Worker,
            PLAIN,
            MoveRefusal::NotLinked,
        ),
        (
            Some(S::InProgress),
            Target::Cancelled,
            A::User,
            LIVE,
            MoveRefusal::DropTaskFirst(task()),
        ),
        (
            Some(S::InProgress),
            Target::Cancelled,
            A::User,
            MoveFacts {
                reason: Some("the user said so"),
                ..LIVE
            },
            MoveRefusal::DropTaskFirst(task()),
        ),
        (
            Some(S::Done),
            Target::Cancelled,
            A::User,
            PLAIN,
            MoveRefusal::CancelDone,
        ),
        (
            Some(S::Done),
            Target::Cancelled,
            A::User,
            REASON,
            MoveRefusal::CancelDone,
        ),
        (
            Some(S::Cancelled),
            Target::Cancelled,
            A::User,
            PLAIN,
            MoveRefusal::Already(ItemStatus::Cancelled),
        ),
        (
            Some(S::InProgress),
            Target::Cancelled,
            A::Explorer,
            EPIC,
            not(A::Explorer, "in_progress", "cancelled"),
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::Headwork,
            PLAIN,
            not(A::Headwork, "backlog", "cancelled"),
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::Worker,
            OWN,
            not(A::Worker, "backlog", "cancelled"),
        ),
        (
            Some(S::Backlog),
            Target::Backlog,
            A::User,
            PLAIN,
            MoveRefusal::Already(ItemStatus::Backlog),
        ),
        (
            Some(S::InProgress),
            Target::Backlog,
            A::User,
            PLAIN,
            not(A::User, "in_progress", "backlog"),
        ),
        (
            Some(lost()),
            Target::Backlog,
            A::User,
            PLAIN,
            not(A::User, "blocked", "backlog"),
        ),
        (
            Some(partial()),
            Target::Backlog,
            A::User,
            PLAIN,
            not(A::User, "blocked", "backlog"),
        ),
        (
            Some(event_progress()),
            Target::Backlog,
            A::User,
            LIVE,
            MoveRefusal::TaskWorks(task()),
        ),
        (
            Some(event_progress()),
            Target::Backlog,
            A::Worker,
            OWN,
            not(A::Worker, "blocked", "backlog"),
        ),
        (
            Some(S::Done),
            Target::Backlog,
            A::Headwork,
            PLAIN,
            not(A::Headwork, "done", "backlog"),
        ),
        (
            Some(S::Cancelled),
            Target::Backlog,
            A::Explorer,
            EPIC,
            not(A::Explorer, "cancelled", "backlog"),
        ),
        (
            Some(S::Done),
            Target::Backlog,
            A::Worker,
            OWN,
            not(A::Worker, "done", "backlog"),
        ),
        (
            Some(S::Done),
            Target::InProgress,
            A::Headwork,
            PLAIN,
            not(A::Headwork, "done", "in_progress"),
        ),
        (
            Some(S::Done),
            Target::InProgress,
            A::User,
            LIVE,
            not(A::User, "done", "in_progress"),
        ),
        (
            Some(S::Backlog),
            block_with(
                "a
b",
            ),
            A::User,
            PLAIN,
            MoveRefusal::MultiLine("note"),
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::User,
            MoveFacts {
                reason: Some(
                    "a
b",
                ),
                ..PLAIN
            },
            MoveRefusal::MultiLine("reason"),
        ),
        (
            Some(S::Backlog),
            Target::Done,
            A::User,
            MoveFacts {
                reason: Some(
                    "one
two",
                ),
                ..PLAIN
            },
            MoveRefusal::MultiLine("reason"),
        ),
        (
            Some(S::Backlog),
            block_with("see [docs]"),
            A::User,
            PLAIN,
            MoveRefusal::Bracket("note"),
        ),
        (
            Some(S::Backlog),
            Target::Done,
            A::User,
            MoveFacts {
                reason: Some("fixed :)"),
                ..PLAIN
            },
            MoveRefusal::Parentheses("note"),
        ),
        (
            Some(S::Backlog),
            Target::Done,
            A::User,
            MoveFacts {
                reason: Some("see (later"),
                ..PLAIN
            },
            MoveRefusal::Parentheses("note"),
        ),
        (
            Some(S::Done),
            Target::InProgress,
            A::Headwork,
            MoveFacts {
                links_another_task: true,
                ..LIVE
            },
            MoveRefusal::TaskWorks("headwork-x".to_owned()),
        ),
        (
            Some(S::Done),
            Target::InProgress,
            A::Headwork,
            MoveFacts {
                has_project: false,
                ..LIVE
            },
            MoveRefusal::NoProject,
        ),
        (
            Some(S::Done),
            Target::Unlink,
            A::Headwork,
            LIVE,
            not(A::Headwork, "done", "unlinked"),
        ),
        (
            Some(S::InProgress),
            Target::Unlink,
            A::Headwork,
            PLAIN,
            not(A::Headwork, "in_progress", "unlinked"),
        ),
        (
            Some(S::Done),
            Target::Unlink,
            A::User,
            PLAIN,
            not(A::User, "done", "unlinked"),
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::Worker,
            MoveFacts {
                reason: Some("   "),
                in_grilled_epic: true,
                via: MoveVia::Grill,
                ..PLAIN
            },
            MoveRefusal::ReasonRequired,
        ),
    ]
}

#[test]
fn every_refused_move_says_why() {
    for (from, to, actor, facts, want) in refused_rows() {
        assert_eq!(
            transition(from.as_ref(), &to, actor, &facts),
            Err(want.clone()),
            "{from:?} -> {to:?} by {actor}"
        );
        assert!(!want.to_string().is_empty(), "{want:?} has a message");
    }
}

#[test]
fn the_refusals_read_as_sentences() {
    assert_eq!(
        MoveRefusal::DropTaskFirst("headwork-x".to_owned()).to_string(),
        "task headwork-x works on it: drop the task first, then cancel the item"
    );
    assert_eq!(
        MoveRefusal::FinishedByTask("headwork-x".to_owned()).to_string(),
        "task headwork-x works on it: only headwork finishes it, when the task finishes"
    );
    assert_eq!(
        MoveRefusal::NotAllowed {
            actor: A::Worker,
            from: "done".to_owned(),
            to: "backlog",
        }
        .to_string(),
        "the worker may not move an item from done to backlog"
    );
}

#[test]
fn a_block_keeps_its_note_and_where_it_came_from() {
    let step = transition(
        Some(&BacklogStatus::Backlog),
        &Target::Blocked {
            reason: R::Event,
            note: Some("the release".to_owned()),
        },
        A::User,
        &PLAIN,
    )
    .ok()
    .and_then(|step| step.to.block().cloned());
    assert_eq!(
        step,
        Some(Block {
            reason: R::Event,
            note: Some("the release".to_owned()),
            before: ReturnTo::Backlog,
        })
    );
}

#[test]
fn the_status_reads_back_from_its_columns() {
    let row = |status, reason, note: Option<&str>, before| {
        BacklogStatus::from_columns(status, reason, note.map(str::to_owned), before)
    };
    assert_eq!(row("backlog", None, None, None), Ok(BacklogStatus::Backlog));
    assert_eq!(
        row("in_progress", None, None, None),
        Ok(BacklogStatus::InProgress)
    );
    assert_eq!(
        row("dropped", None, None, None),
        Ok(BacklogStatus::Cancelled)
    );
    assert_eq!(
        row(
            "blocked",
            Some("task_lost"),
            Some("task t dropped"),
            Some("in_progress")
        ),
        Ok(BacklogStatus::Blocked(Block {
            reason: R::TaskLost,
            note: Some("task t dropped".to_owned()),
            before: ReturnTo::InProgress,
        }))
    );
    assert!(
        row("blocked", None, None, Some("backlog")).is_err(),
        "a block needs its reason"
    );
    assert!(
        row("blocked", Some("event"), None, None).is_err(),
        "a block needs its return"
    );
    assert!(
        row("open", None, None, None).is_err(),
        "the old word open is no status"
    );
}

#[test]
fn the_task_end_table() {
    let urls = ["u/1".to_owned(), "u/2".to_owned()];
    let finish = |note: &str| {
        Some(TaskEndEffect::Finish {
            note: note.to_owned(),
        })
    };
    let lost = |note: &str| {
        Some(TaskEndEffect::Lost {
            note: note.to_owned(),
        })
    };
    let cases = [
        (
            TaskState::Merged,
            &urls[..],
            finish("task t merged u/1, u/2"),
        ),
        (TaskState::Merged, &[][..], finish("task t merged")),
        (
            TaskState::Closed,
            &urls[..],
            finish("task t merged u/1, u/2"),
        ),
        (
            TaskState::Closed,
            &[][..],
            finish("task t, no pull request"),
        ),
        (TaskState::Dropped, &[][..], lost("task t dropped")),
        (TaskState::Failed, &[][..], lost("task t failed")),
        (
            TaskState::Failed,
            &urls[..],
            finish("task t merged u/1, u/2"),
        ),
        (
            TaskState::Dropped,
            &urls[..],
            finish("task t merged u/1, u/2"),
        ),
        (TaskState::Queued, &[][..], None),
        (TaskState::Spawning, &[][..], None),
        (TaskState::Working, &[][..], None),
        (TaskState::NeedsUser, &[][..], None),
        (TaskState::InReview, &urls[..], None),
        (TaskState::Closing, &[][..], None),
        (TaskState::Interrupted, &[][..], None),
        (TaskState::Parking, &[][..], None),
        (TaskState::Parked, &[][..], None),
    ];
    for (state, merged, want) in cases {
        assert_eq!(
            on_task_end(
                state,
                TaskOutcome::Done,
                ItemKind::Item,
                merged,
                "t",
                EndedBy::Checked
            ),
            want,
            "{state}"
        );
    }
}

#[test]
fn each_task_end_effect_is_a_move_headwork_may_make() {
    for effect in [
        TaskEndEffect::Finish {
            note: "n".to_owned(),
        },
        TaskEndEffect::Lost {
            note: "n".to_owned(),
        },
        TaskEndEffect::Partial {
            note: "n".to_owned(),
        },
    ] {
        let live = MoveFacts {
            live_task: Some("t"),
            ..PLAIN
        };
        assert!(
            transition(
                Some(&BacklogStatus::InProgress),
                &effect.target(),
                A::Headwork,
                &live
            )
            .is_ok(),
            "{effect:?}"
        );
    }
}

type EffectRow = (
    Option<BacklogStatus>,
    Target,
    A,
    MoveFacts<'static>,
    LinkEffect,
    DateEffect,
);

#[test]
#[expect(clippy::too_many_lines, reason = "one row per kind of move")]
fn each_move_says_what_it_does_to_the_link_and_the_done_date() {
    use BacklogStatus as S;
    let lost = blocked(R::TaskLost, ReturnTo::InProgress);
    let cases: &[EffectRow] = &[
        (
            None,
            Target::Backlog,
            A::User,
            PLAIN,
            LinkEffect::Keep,
            DateEffect::Keep,
        ),
        (
            Some(S::Backlog),
            Target::InProgress,
            A::User,
            PLAIN,
            LinkEffect::Set,
            DateEffect::Keep,
        ),
        (
            Some(S::InProgress),
            Target::InProgress,
            A::User,
            PLAIN,
            LinkEffect::Set,
            DateEffect::Keep,
        ),
        (
            Some(lost.clone()),
            Target::InProgress,
            A::User,
            PLAIN,
            LinkEffect::Set,
            DateEffect::Keep,
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::Headwork,
            LIVE,
            LinkEffect::Keep,
            DateEffect::Stamp,
        ),
        (
            Some(S::Done),
            Target::Unlink,
            A::Headwork,
            PLAIN,
            LinkEffect::Clear,
            DateEffect::Renote,
        ),
        (
            Some(blocked(R::Event, ReturnTo::Backlog)),
            Target::Unlink,
            A::Headwork,
            PLAIN,
            LinkEffect::Clear,
            DateEffect::Keep,
        ),
        (
            Some(S::InProgress),
            Target::Done,
            A::Headwork,
            PLAIN,
            LinkEffect::Clear,
            DateEffect::Stamp,
        ),
        (
            Some(S::Backlog),
            Target::Done,
            A::User,
            PLAIN,
            LinkEffect::Clear,
            DateEffect::Stamp,
        ),
        (
            Some(S::Backlog),
            Target::Cancelled,
            A::User,
            PLAIN,
            LinkEffect::Clear,
            DateEffect::Stamp,
        ),
        (
            Some(S::Done),
            Target::Backlog,
            A::User,
            LIVE,
            LinkEffect::Clear,
            DateEffect::Clear,
        ),
        (
            Some(S::Cancelled),
            Target::Backlog,
            A::User,
            PLAIN,
            LinkEffect::Clear,
            DateEffect::Clear,
        ),
        (
            Some(S::InProgress),
            block(R::Partial),
            A::Headwork,
            LIVE,
            LinkEffect::Keep,
            DateEffect::Keep,
        ),
        (
            Some(S::Done),
            Target::InProgress,
            A::Headwork,
            LIVE,
            LinkEffect::Keep,
            DateEffect::Clear,
        ),
        (
            Some(S::InProgress),
            block(R::TaskLost),
            A::Headwork,
            PLAIN,
            LinkEffect::Clear,
            DateEffect::Keep,
        ),
        (
            Some(S::InProgress),
            block(R::Event),
            A::User,
            LIVE,
            LinkEffect::Keep,
            DateEffect::Keep,
        ),
        (
            Some(lost),
            Target::Unblock,
            A::User,
            PLAIN,
            LinkEffect::Keep,
            DateEffect::Keep,
        ),
    ];
    for (from, to, actor, facts, link, dates) in cases {
        let step = transition(from.as_ref(), to, *actor, facts)
            .unwrap_or_else(|refusal| unreachable!("{from:?} -> {to:?} by {actor}: {refusal}"));
        assert_eq!(
            (step.link, step.dates),
            (*link, *dates),
            "{from:?} -> {to:?} by {actor}"
        );
    }
}

#[test]
fn the_linked_item_table() {
    let urls = ["u/1".to_owned(), "u/2".to_owned()];
    let unlink = |note: Option<&str>| {
        Some(LinkedEnd::Unlink {
            note: note.map(str::to_owned),
        })
    };
    let cases = [
        (
            TaskState::InReview,
            ItemStatus::Done,
            &urls[..],
            Some(LinkedEnd::Unfinish),
        ),
        (
            TaskState::Closed,
            ItemStatus::Done,
            &urls[..],
            unlink(Some("task t merged u/1, u/2")),
        ),
        (
            TaskState::Dropped,
            ItemStatus::Done,
            &urls[..],
            unlink(Some("task t merged u/1, u/2")),
        ),
        (
            TaskState::Failed,
            ItemStatus::Done,
            &[][..],
            unlink(Some("task t, no pull request")),
        ),
        (
            TaskState::Closed,
            ItemStatus::Blocked,
            &[][..],
            unlink(None),
        ),
        (
            TaskState::Dropped,
            ItemStatus::Blocked,
            &[][..],
            unlink(None),
        ),
        (
            TaskState::Failed,
            ItemStatus::Blocked,
            &[][..],
            unlink(None),
        ),
        (TaskState::InReview, ItemStatus::Blocked, &[][..], None),
        (TaskState::Merged, ItemStatus::Done, &urls[..], None),
        (TaskState::Working, ItemStatus::Done, &[][..], None),
        (TaskState::Closed, ItemStatus::InProgress, &[][..], None),
        (TaskState::Closed, ItemStatus::Cancelled, &[][..], None),
        (TaskState::Closed, ItemStatus::Backlog, &[][..], None),
    ];
    for (state, status, merged, want) in cases {
        assert_eq!(
            on_linked_end(state, status, merged, "t"),
            want,
            "{state} {status}"
        );
    }
}

#[test]
fn brackets_are_refused_only_in_block_notes_and_reasons_need_one_line() {
    use BacklogStatus as S;
    let allowed = |to: Target, reason: Option<&'static str>| {
        transition(
            Some(&S::Backlog),
            &to,
            A::User,
            &MoveFacts { reason, ..PLAIN },
        )
    };
    assert!(
        allowed(Target::Done, Some("fixed in [#123]")).is_ok(),
        "a done note may hold brackets"
    );
    assert!(
        allowed(Target::Done, Some("fixed (see #12)")).is_ok(),
        "paired parentheses"
    );
    assert!(
        allowed(Target::Cancelled, Some("not ]wanted :)")).is_ok(),
        "a cancel reason is never exported"
    );
    assert_eq!(
        allowed(Target::Cancelled, Some("a\nb")).map(|_| ()),
        Err(MoveRefusal::MultiLine("reason"))
    );
}

#[test]
fn a_generated_unlink_note_is_paren_checked_like_a_done_note() {
    let unlink = |note: &'static str| {
        transition(
            Some(&BacklogStatus::Done),
            &Target::Unlink,
            A::Headwork,
            &MoveFacts {
                reason: Some(note),
                ..PLAIN
            },
        )
        .map(|step| step.kind)
    };
    assert_eq!(
        unlink("task t merged https://x/pull/1, https://x/pull/2"),
        Ok(MoveKind::Unlink)
    );
    assert_eq!(
        unlink("task t merged https://x/wiki/a_(b"),
        Err(MoveRefusal::Parentheses("note"))
    );
}

#[test]
fn a_partial_outcome_blocks_the_item_whether_the_task_merged_or_closed() {
    for state in [TaskState::Merged, TaskState::Closed] {
        assert_eq!(
            on_task_end(
                state,
                TaskOutcome::Partial,
                ItemKind::Item,
                &[],
                "t",
                EndedBy::Checked
            ),
            Some(TaskEndEffect::Partial {
                note: "task t partial".to_owned()
            }),
            "{state}"
        );
    }
    for state in [TaskState::Working, TaskState::InReview] {
        assert_eq!(
            on_task_end(
                state,
                TaskOutcome::Partial,
                ItemKind::Item,
                &[],
                "t",
                EndedBy::Checked
            ),
            None,
            "{state}"
        );
    }
    let effect = TaskEndEffect::Partial {
        note: "n".to_owned(),
    };
    let moved = transition(
        Some(&BacklogStatus::InProgress),
        &effect.target(),
        A::Headwork,
        &PLAIN,
    );
    assert_eq!(moved.map(|step| step.to.kind()), Ok(ItemStatus::Blocked));
}

#[test]
fn a_task_outcome_is_read_from_the_word_a_done_call_gives() {
    assert_eq!("done".parse::<TaskOutcome>().ok(), Some(TaskOutcome::Done));
    assert_eq!(
        "partial".parse::<TaskOutcome>().ok(),
        Some(TaskOutcome::Partial)
    );
    assert!("finished".parse::<TaskOutcome>().is_err());
    assert_eq!(TaskOutcome::default(), TaskOutcome::Done);
}

#[test]
fn the_goal_line_is_the_first_line_with_words_without_marks() {
    use headwork_core::backlog::goal_line;
    assert_eq!(
        goal_line(
            "# Goal: Build [the] thing

more"
        )
        .as_deref(),
        Some("Build the thing")
    );
    assert_eq!(
        goal_line(
            "

  - Fix   it  
"
        )
        .as_deref(),
        Some("Fix it")
    );
    assert_eq!(
        goal_line(
            "   

"
        ),
        None
    );
    assert_eq!(goal_line("Goal:"), None);
    assert_eq!(
        goal_line(&"x".repeat(500)).map(|goal| goal.chars().count()),
        Some(160)
    );
}

#[test]
fn headwork_blocks_a_backlog_item_for_depends() {
    let step = transition(
        Some(&BacklogStatus::Backlog),
        &block(R::Depends),
        A::Headwork,
        &PLAIN,
    )
    .unwrap_or_else(|refusal| unreachable!("{refusal}"));
    assert_eq!(step.to, blocked(R::Depends, ReturnTo::Backlog));
    assert_eq!(step.kind, MoveKind::Block);
}

#[test]
fn headwork_turns_a_depends_block_into_dep_cancelled_and_keeps_where_it_returns_to() {
    for before in [ReturnTo::Backlog, ReturnTo::InProgress] {
        let from = blocked(R::Depends, before);
        let step = transition(Some(&from), &block(R::DepCancelled), A::Headwork, &PLAIN)
            .unwrap_or_else(|refusal| unreachable!("{refusal}"));
        assert_eq!(step.to, blocked(R::DepCancelled, before));
        assert_eq!(step.kind, MoveKind::Block);
    }
}

#[test]
fn only_headwork_swaps_a_depends_block_and_no_other_block_is_swapped() {
    let from = blocked(R::Depends, ReturnTo::Backlog);
    for actor in [A::User, A::User, A::Explorer, A::Worker] {
        assert!(
            transition(Some(&from), &block(R::DepCancelled), actor, &OWN).is_err(),
            "{actor}"
        );
    }
    for reason in [R::Event, R::Decision, R::TaskLost] {
        let from = blocked(reason, ReturnTo::Backlog);
        assert_eq!(
            transition(Some(&from), &block(R::DepCancelled), A::Headwork, &PLAIN),
            Err(MoveRefusal::Already(ItemStatus::Blocked)),
            "{reason}"
        );
    }
}

#[test]
fn headwork_swaps_dep_cancelled_back_to_depends_and_no_one_else_does() {
    let from = blocked(R::DepCancelled, ReturnTo::Backlog);
    let step = transition(Some(&from), &block(R::Depends), A::Headwork, &PLAIN)
        .unwrap_or_else(|refusal| unreachable!("{refusal}"));
    assert_eq!(step.to, blocked(R::Depends, ReturnTo::Backlog));
    for actor in [A::User, A::User, A::Explorer] {
        assert!(
            transition(Some(&from), &block(R::Depends), actor, &PLAIN).is_err(),
            "{actor}"
        );
    }
    assert!(
        transition(
            Some(&blocked(R::Depends, ReturnTo::Backlog)),
            &block(R::Depends),
            A::Headwork,
            &PLAIN
        )
        .is_ok()
    );
}

#[test]
fn a_start_or_respawn_is_refused_for_any_actor_while_a_dependency_is_open_or_cancelled() {
    let waiting = [
        MoveFacts {
            open_dependencies: 1,
            ..PLAIN
        },
        MoveFacts {
            cancelled_dependencies: 1,
            ..PLAIN
        },
    ];
    let lost = blocked(R::TaskLost, ReturnTo::InProgress);
    for facts in &waiting {
        for actor in [A::User, A::User, A::Headwork] {
            for from in [&BacklogStatus::Backlog, &lost] {
                assert!(
                    matches!(
                        transition(Some(from), &Target::InProgress, actor, facts),
                        Err(MoveRefusal::Dependencies { .. })
                    ),
                    "{actor} from {from}"
                );
            }
        }
    }
    for from in [&BacklogStatus::Backlog, &lost] {
        assert!(transition(Some(from), &Target::InProgress, A::User, &PLAIN).is_ok());
    }
}

#[test]
fn a_relink_is_refused_while_a_dependency_waits() {
    let facts = MoveFacts {
        open_dependencies: 1,
        ..PLAIN
    };
    for actor in [A::User, A::User, A::Headwork] {
        assert!(
            matches!(
                transition(
                    Some(&BacklogStatus::InProgress),
                    &Target::InProgress,
                    actor,
                    &facts
                ),
                Err(MoveRefusal::Dependencies { .. })
            ),
            "{actor}"
        );
        assert!(
            transition(
                Some(&BacklogStatus::InProgress),
                &Target::InProgress,
                actor,
                &PLAIN
            )
            .is_ok(),
            "{actor}"
        );
    }
}

#[test]
fn an_unblock_of_a_dependency_block_is_refused_while_a_dependency_waits_and_other_blocks_lift() {
    let waiting = [
        MoveFacts {
            open_dependencies: 2,
            ..PLAIN
        },
        MoveFacts {
            cancelled_dependencies: 1,
            ..PLAIN
        },
    ];
    for facts in &waiting {
        for reason in [R::Depends, R::DepCancelled] {
            let from = blocked(reason, ReturnTo::Backlog);
            for actor in [A::User, A::User, A::Headwork] {
                assert!(
                    matches!(
                        transition(Some(&from), &Target::Unblock, actor, facts),
                        Err(MoveRefusal::Dependencies { .. })
                    ),
                    "{actor} {reason}"
                );
            }
            assert!(transition(Some(&from), &Target::Unblock, A::User, &PLAIN).is_ok());
        }
        for reason in [R::Decision, R::Event] {
            let from = blocked(reason, ReturnTo::Backlog);
            assert!(
                transition(Some(&from), &Target::Unblock, A::User, facts).is_ok(),
                "{reason}"
            );
        }
    }
}

#[test]
fn the_dependencies_refusal_reads_well_for_each_mix() {
    let text = |open, cancelled| MoveRefusal::Dependencies { open, cancelled }.to_string();
    assert!(
        text(0, 2).contains("2 cancelled dependencies"),
        "{}",
        text(0, 2)
    );
    assert!(!text(0, 2).contains("0 open"));
    assert!(text(1, 0).contains("1 open dependency"));
    assert!(text(1, 1).contains("1 open and 1 cancelled dependencies"));
}

const NAMED: MoveFacts<'static> = MoveFacts {
    via: MoveVia::NamedByPr,
    ..PLAIN
};

#[test]
fn a_name_in_a_merged_pull_request_finishes_an_open_item_with_no_live_task() {
    for from in [
        BacklogStatus::Backlog,
        BacklogStatus::InProgress,
        blocked(R::Decision, ReturnTo::Backlog),
        blocked(R::Event, ReturnTo::Backlog),
    ] {
        let moved = transition(Some(&from), &Target::Done, A::Headwork, &NAMED);
        assert!(
            matches!(&moved, Ok(m) if m.to == BacklogStatus::Done && m.kind == MoveKind::Finish),
            "{from:?}: {moved:?}"
        );
    }
}

#[test]
fn a_name_in_a_merged_pull_request_never_finishes_what_a_task_epic_or_someone_else_holds() {
    let live = MoveFacts {
        live_task: Some("headwork-x"),
        ..NAMED
    };
    assert_eq!(
        transition(
            Some(&BacklogStatus::InProgress),
            &Target::Done,
            A::Headwork,
            &live
        ),
        Err(MoveRefusal::TaskWorks("headwork-x".to_owned()))
    );
    let epic = MoveFacts {
        is_epic: true,
        ..NAMED
    };
    assert!(
        transition(
            Some(&BacklogStatus::Backlog),
            &Target::Done,
            A::Headwork,
            &epic
        )
        .is_err()
    );
    for from in [BacklogStatus::Done, BacklogStatus::Cancelled] {
        assert!(
            transition(Some(&from), &Target::Done, A::Headwork, &NAMED).is_err(),
            "{from:?}"
        );
    }
    for actor in [A::Worker, A::Explorer] {
        assert!(
            transition(Some(&BacklogStatus::Backlog), &Target::Done, actor, &NAMED).is_err(),
            "{actor:?}"
        );
    }
}

const REFINE: MoveFacts<'static> = MoveFacts {
    via: MoveVia::Refine,
    ..PLAIN
};

#[test]
fn headwork_blocks_a_backlog_item_for_a_decision_or_an_event_only_through_refine() {
    for reason in [R::Decision, R::Event] {
        let target = Target::Blocked { reason, note: None };
        let moved = transition(Some(&BacklogStatus::Backlog), &target, A::Headwork, &REFINE);
        assert!(
            matches!(&moved, Ok(m) if m.kind == MoveKind::Block),
            "{reason:?}: {moved:?}"
        );
        assert!(
            transition(Some(&BacklogStatus::Backlog), &target, A::Headwork, &PLAIN).is_err(),
            "{reason:?} without the refine move"
        );
    }
}

#[test]
fn a_refine_block_refuses_other_reasons_actors_and_statuses() {
    let depends = Target::Blocked {
        reason: R::Depends,
        note: None,
    };
    assert!(
        transition(
            Some(&BacklogStatus::Backlog),
            &depends,
            A::Headwork,
            &REFINE
        )
        .is_err()
    );
    let decision = Target::Blocked {
        reason: R::Decision,
        note: None,
    };
    for actor in [A::Worker, A::Explorer] {
        assert!(
            transition(Some(&BacklogStatus::Backlog), &decision, actor, &REFINE).is_err(),
            "{actor:?}"
        );
    }
    for from in [BacklogStatus::InProgress, BacklogStatus::Done] {
        assert!(
            transition(Some(&from), &decision, A::Headwork, &REFINE).is_err(),
            "{from:?}"
        );
    }
}

fn moved_to(from: &BacklogStatus, to: &Target, actor: A, facts: &MoveFacts<'_>) -> BacklogStatus {
    transition(Some(from), to, actor, facts)
        .unwrap_or_else(|refusal| unreachable!("{from} -> {to:?} by {actor}: {refusal}"))
        .to
}

#[test]
fn the_user_and_the_orchestrator_pause_any_open_item_no_live_task_works_on() {
    let paused = |before| blocked(R::Paused, before);
    let table = [
        (BacklogStatus::Backlog, ReturnTo::Backlog),
        (BacklogStatus::InProgress, ReturnTo::InProgress),
        (
            blocked(R::TaskLost, ReturnTo::InProgress),
            ReturnTo::InProgress,
        ),
        (
            blocked(R::Decision, ReturnTo::InProgress),
            ReturnTo::InProgress,
        ),
        (blocked(R::Depends, ReturnTo::Backlog), ReturnTo::Backlog),
        (blocked(R::DepPaused, ReturnTo::Backlog), ReturnTo::Backlog),
        (blocked(R::Event, ReturnTo::Backlog), ReturnTo::Backlog),
    ];
    for actor in [A::User, A::User] {
        for (from, before) in &table {
            let step = transition(Some(from), &block(R::Paused), actor, &PLAIN)
                .unwrap_or_else(|refusal| unreachable!("{from}: {refusal}"));
            assert_eq!(step.to, paused(*before), "{from} by {actor}");
            assert_eq!(step.kind, MoveKind::Block, "{from}");
            assert_eq!(step.link, LinkEffect::Keep, "{from}");
        }
    }
}

#[test]
fn a_pause_is_refused_while_a_task_works_on_it_or_on_a_child_and_for_anyone_else() {
    assert_eq!(
        transition(
            Some(&BacklogStatus::InProgress),
            &block(R::Paused),
            A::User,
            &LIVE
        ),
        Err(MoveRefusal::TaskWorks("headwork-x".to_owned()))
    );
    let busy_epic = MoveFacts {
        is_epic: true,
        live_children: 2,
        ..PLAIN
    };
    assert_eq!(
        transition(
            Some(&BacklogStatus::InProgress),
            &block(R::Paused),
            A::User,
            &busy_epic
        ),
        Err(MoveRefusal::ChildrenWork(2))
    );
    for actor in [A::Worker, A::Explorer, A::Headwork] {
        assert!(
            transition(
                Some(&BacklogStatus::Backlog),
                &block(R::Paused),
                actor,
                &OWN
            )
            .is_err(),
            "{actor}"
        );
    }
    for from in [BacklogStatus::Done, BacklogStatus::Cancelled] {
        assert!(
            transition(Some(&from), &block(R::Paused), A::User, &PLAIN).is_err(),
            "{from}"
        );
    }
    assert_eq!(
        transition(
            Some(&blocked(R::Paused, ReturnTo::Backlog)),
            &block(R::Paused),
            A::User,
            &PLAIN
        ),
        Err(MoveRefusal::Already(ItemStatus::Blocked))
    );
}

#[test]
fn only_the_user_and_the_orchestrator_unpause_to_the_status_or_the_block_it_had() {
    let from = blocked(R::Paused, ReturnTo::InProgress);
    assert_eq!(
        moved_to(&from, &Target::Unblock, A::User, &PLAIN),
        BacklogStatus::InProgress
    );
    let was_lost = MoveFacts {
        before_pause: Some((R::TaskLost, Some("task headwork-x dropped"))),
        desk_plan: None,
        ..PLAIN
    };
    assert_eq!(
        moved_to(&from, &Target::Unblock, A::User, &was_lost),
        BacklogStatus::Blocked(Block {
            reason: R::TaskLost,
            note: Some("task headwork-x dropped".to_owned()),
            before: ReturnTo::InProgress,
        })
    );
    for actor in [A::Worker, A::Headwork] {
        assert_eq!(
            transition(Some(&from), &Target::Unblock, actor, &OWN),
            Err(MoveRefusal::PausedByUser),
            "{actor}"
        );
    }
}

#[test]
fn headwork_swaps_every_dependency_block_for_dep_paused_and_back() {
    for current in [R::Depends, R::DepCancelled] {
        let from = blocked(current, ReturnTo::Backlog);
        assert_eq!(
            moved_to(&from, &block(R::DepPaused), A::Headwork, &PLAIN),
            blocked(R::DepPaused, ReturnTo::Backlog)
        );
        assert_eq!(
            moved_to(
                &blocked(R::DepPaused, ReturnTo::Backlog),
                &block(current),
                A::Headwork,
                &PLAIN
            ),
            blocked(current, ReturnTo::Backlog)
        );
    }
    assert_eq!(
        moved_to(
            &BacklogStatus::Backlog,
            &block(R::DepPaused),
            A::Headwork,
            &PLAIN
        ),
        blocked(R::DepPaused, ReturnTo::Backlog)
    );
    assert!(
        transition(
            Some(&blocked(R::Depends, ReturnTo::Backlog)),
            &block(R::DepPaused),
            A::User,
            &PLAIN
        )
        .is_err()
    );
    let waiting = MoveFacts {
        open_dependencies: 1,
        ..PLAIN
    };
    assert!(matches!(
        transition(
            Some(&blocked(R::DepPaused, ReturnTo::Backlog)),
            &Target::Unblock,
            A::User,
            &waiting
        ),
        Err(MoveRefusal::Dependencies { .. })
    ));
}

#[test]
fn a_paused_item_is_never_started_analyzed_or_respawned() {
    let from = blocked(R::Paused, ReturnTo::Backlog);
    for via in [MoveVia::Plain, MoveVia::Spawn, MoveVia::Analyze] {
        let facts = MoveFacts { via, ..PLAIN };
        for actor in [A::User, A::User, A::Headwork] {
            assert!(
                transition(Some(&from), &Target::InProgress, actor, &facts).is_err(),
                "{via:?} by {actor}"
            );
        }
    }
}

#[test]
fn the_pause_words_read_back_as_pauses() {
    for word in ["paused", "dep_paused"] {
        let status = BacklogStatus::from_columns("blocked", Some(word), None, Some("backlog"))
            .unwrap_or_else(|error| unreachable!("{error}"));
        assert!(status.is_paused(), "{word}");
        assert!(
            !status
                .block()
                .is_some_and(|block| block.reason.waits_on_user()),
            "{word}"
        );
    }
    assert!(!blocked(R::Depends, ReturnTo::Backlog).is_paused());
    assert!(R::DepPaused.is_dependency());
    assert!(!R::Paused.is_dependency());
}

#[test]
fn a_forced_close_without_a_pull_request_or_a_done_report_loses_the_item() {
    let urls = vec!["u/1".to_owned()];
    let none: Vec<String> = Vec::new();
    let finish_no_pr = Some(TaskEndEffect::Finish {
        note: "task t, no pull request".to_owned(),
    });
    let finish_merged = Some(TaskEndEffect::Finish {
        note: "task t merged u/1".to_owned(),
    });
    let lost = Some(TaskEndEffect::Lost {
        note: "task t closed, no pull request".to_owned(),
    });
    let forced = |done_reported| EndedBy::Forced { done_reported };
    let cases = [
        (EndedBy::Checked, &none, finish_no_pr.clone()),
        (EndedBy::Checked, &urls, finish_merged.clone()),
        (forced(false), &none, lost),
        (forced(false), &urls, finish_merged.clone()),
        (forced(true), &none, finish_no_pr),
        (forced(true), &urls, finish_merged),
    ];
    for (ended_by, merged, want) in cases {
        assert_eq!(
            on_task_end(
                TaskState::Closed,
                TaskOutcome::Done,
                ItemKind::Item,
                merged,
                "t",
                ended_by
            ),
            want,
            "{ended_by:?} {merged:?}"
        );
    }
}

#[test]
fn a_forced_end_in_any_other_state_is_what_a_checked_end_is() {
    for state in [
        TaskState::Merged,
        TaskState::Dropped,
        TaskState::Failed,
        TaskState::Working,
        TaskState::Closing,
    ] {
        for done_reported in [false, true] {
            assert_eq!(
                on_task_end(
                    state,
                    TaskOutcome::Done,
                    ItemKind::Item,
                    &[],
                    "t",
                    EndedBy::Forced { done_reported }
                ),
                on_task_end(
                    state,
                    TaskOutcome::Done,
                    ItemKind::Item,
                    &[],
                    "t",
                    EndedBy::Checked
                ),
                "{state}"
            );
        }
    }
}

const DESK: DeskPlanFacts<'static> = DeskPlanFacts {
    console_tier: true,
    typed_turn: true,
    kind: "code",
    kind_listed: true,
    kind_main_only: false,
    is_child: false,
    agent_owned: true,
};

fn planned(
    facts: MoveFacts<'static>,
    from: &BacklogStatus,
    actor: A,
) -> Result<ItemMove, MoveRefusal> {
    transition(Some(from), &Target::Backlog, actor, &facts)
}

const fn desk_plan_facts(desk: DeskPlanFacts<'static>) -> MoveFacts<'static> {
    MoveFacts {
        via: MoveVia::DeskPlan,
        analyzed: false,
        reason: Some(DESK_PLAN_REASON),
        desk_plan: Some(desk),
        ..PLAIN
    }
}

#[test]
fn a_typed_plan_from_the_console_keeps_the_item_in_the_backlog_as_analyzed() {
    let step = planned(desk_plan_facts(DESK), &BacklogStatus::Backlog, A::User).unwrap();
    assert_eq!(step.kind, MoveKind::Analysis);
    assert_eq!(step.to, BacklogStatus::Backlog);
    assert_eq!(step.from, Some(ItemStatus::Backlog));
    assert_eq!(step.link, LinkEffect::Clear);
    assert!(!step.kind.ends_go(), "the go set with the plan stays");
}

#[test]
fn a_planned_go_is_refused_row_by_row() {
    type Case = (
        &'static str,
        fn(MoveFacts<'static>) -> MoveFacts<'static>,
        fn(&MoveRefusal) -> bool,
    );
    let table: &[Case] = &[
        (
            "not typed",
            |f| with_desk(f, |d| d.typed_turn = false),
            |r| matches!(r, MoveRefusal::NotTyped),
        ),
        (
            "not the console tier",
            |f| with_desk(f, |d| d.console_tier = false),
            |r| matches!(r, MoveRefusal::NotAllowed { .. }),
        ),
        (
            "no desk facts",
            |f| MoveFacts {
                desk_plan: None,
                ..f
            },
            |r| matches!(r, MoveRefusal::NotAllowed { .. }),
        ),
        (
            "an epic",
            |f| MoveFacts { is_epic: true, ..f },
            |r| matches!(r, MoveRefusal::PlannedEpic),
        ),
        (
            "an epic's child",
            |f| with_desk(f, |d| d.is_child = true),
            |r| matches!(r, MoveRefusal::PlannedChild),
        ),
        (
            "the user's own item",
            |f| with_desk(f, |d| d.agent_owned = false),
            |r| matches!(r, MoveRefusal::PlannedForUser),
        ),
        (
            "a main-only kind",
            |f| with_desk(f, |d| d.kind_main_only = true),
            |r| matches!(r, MoveRefusal::PlannedMainOnly(kind) if kind == "code"),
        ),
        (
            "a main-only kind the config lists",
            |f| {
                with_desk(f, |d| {
                    d.kind_main_only = true;
                    d.kind_listed = true;
                })
            },
            |r| matches!(r, MoveRefusal::PlannedMainOnly(_)),
        ),
        (
            "a kind not listed",
            |f| with_desk(f, |d| d.kind_listed = false),
            |r| matches!(r, MoveRefusal::PlannedKindNotListed(kind) if kind == "code"),
        ),
        (
            "analyzed",
            |f| MoveFacts {
                analyzed: true,
                ..f
            },
            |r| matches!(r, MoveRefusal::PlannedAnalyzed),
        ),
        (
            "a live task",
            |f| MoveFacts {
                live_task: Some("headwork-x"),
                ..f
            },
            |r| matches!(r, MoveRefusal::TaskWorks(_)),
        ),
        (
            "no project",
            |f| MoveFacts {
                has_project: false,
                ..f
            },
            |r| matches!(r, MoveRefusal::NoProject),
        ),
    ];
    for (name, change, expected) in table {
        let facts = change(desk_plan_facts(DESK));
        let refusal = planned(facts, &BacklogStatus::Backlog, A::User).unwrap_err();
        assert!(expected(&refusal), "{name}: got {refusal:?}");
    }
}

fn with_desk(
    facts: MoveFacts<'static>,
    change: fn(&mut DeskPlanFacts<'static>),
) -> MoveFacts<'static> {
    let mut desk = DESK;
    change(&mut desk);
    MoveFacts {
        desk_plan: Some(desk),
        ..facts
    }
}

#[test]
fn only_the_user_actor_plans_from_the_backlog() {
    for actor in [A::Worker, A::Explorer, A::Headwork] {
        let facts = MoveFacts {
            linked_to_actor: true,
            in_actor_epic: true,
            ..desk_plan_facts(DESK)
        };
        assert!(
            planned(facts, &BacklogStatus::Backlog, actor).is_err(),
            "{actor:?}"
        );
    }
    for from in [
        BacklogStatus::InProgress,
        BacklogStatus::Done,
        BacklogStatus::Cancelled,
        blocked(R::Decision, ReturnTo::Backlog),
    ] {
        assert!(
            planned(desk_plan_facts(DESK), &from, A::User).is_err(),
            "{from:?}"
        );
    }
    assert!(
        transition(None, &Target::Backlog, A::User, &desk_plan_facts(DESK)).is_err(),
        "a new item"
    );
    assert!(
        transition(
            Some(&BacklogStatus::Backlog),
            &Target::InProgress,
            A::User,
            &desk_plan_facts(DESK)
        )
        .is_err(),
        "no start"
    );
}

#[test]
fn the_desk_plan_via_is_serialized_by_its_word() {
    assert_eq!(
        serde_json::to_value(MoveVia::DeskPlan).ok(),
        Some(serde_json::json!("desk_plan"))
    );
    assert_eq!(DESK_PLAN_REASON, "planned with the user at the desk");
}
