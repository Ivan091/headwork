//! The epic runner's pure parts (`docs/backlog.md`, section 13): what one epic does in one pass, the slugs and briefs of
//! the tasks it spawns, and the guard row that lets headwork block an epic for a decision.

#![expect(clippy::unwrap_used, reason = "tests fail loudly on a bad date")]

use headwork_core::backlog::{
    BacklogActor as A, BacklogDate, BacklogStatus, Block, BlockReason as R, ChildBrief, EpicChild,
    EpicFacts, EpicLimits, EpicStep, MoveFacts, MoveRefusal, MoveVia, ReplanBrief, ReplanCause,
    ReplanTrigger, ReturnTo, Target, child_brief, child_slug, epic_step, goal_line, replan_brief,
    transition,
};

fn date(text: &str) -> BacklogDate {
    BacklogDate::parse(text).unwrap()
}

fn child(id: i64, status: BacklogStatus) -> EpicChild {
    EpicChild {
        id,
        text: format!("child {id}"),
        status,
        explore: false,
        agent: true,
        not_before: None,
        skip: None,
        block_event: None,
        block_replanned: false,
        replan_counted: false,
    }
}

fn explore(id: i64, status: BacklogStatus) -> EpicChild {
    EpicChild {
        explore: true,
        ..child(id, status)
    }
}

fn blocked(reason: R) -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason,
        note: Some(format!("{reason} note")),
        before: ReturnTo::InProgress,
    })
}

fn facts(children: Vec<EpicChild>) -> EpicFacts {
    EpicFacts {
        epic: 1,
        explorer_live: false,
        children,
        replans: 0,
        replan_refusal: None,
        today: date("2026-11-28"),
    }
}

const LIMITS: EpicLimits = EpicLimits {
    max_parallel: 3,
    max_replans: 5,
    room: None,
};

fn run(starts: &[i64]) -> EpicStep {
    EpicStep::Run {
        starts: starts.to_vec(),
        skipped: Vec::new(),
        held: false,
    }
}

#[test]
fn a_live_explorer_holds_starts_and_re_plans() {
    let mut held = facts(vec![child(2, BacklogStatus::Backlog)]);
    held.explorer_live = true;
    assert_eq!(epic_step(&held, &LIMITS), EpicStep::Hold);
    let mut lost = facts(vec![child(2, blocked(R::TaskLost))]);
    lost.explorer_live = true;
    assert_eq!(
        epic_step(&lost, &LIMITS),
        EpicStep::Hold,
        "no re-plan either"
    );
    let mut empty = facts(Vec::new());
    empty.explorer_live = true;
    assert_eq!(epic_step(&empty, &LIMITS), EpicStep::Hold);
}

#[test]
fn ready_children_start_in_order_up_to_max_parallel_and_explore_children_do_not_count() {
    let children = vec![
        child(2, BacklogStatus::InProgress),
        explore(3, BacklogStatus::Done),
        child(4, BacklogStatus::Backlog),
        child(5, blocked(R::Depends)),
        child(6, BacklogStatus::Backlog),
        child(7, BacklogStatus::Backlog),
        child(8, BacklogStatus::Done),
    ];
    let cases = [
        (0, vec![4, 6, 7]),
        (1, vec![]),
        (2, vec![4]),
        (3, vec![4, 6]),
        (9, vec![4, 6, 7]),
    ];
    for (max_parallel, starts) in cases {
        let limits = EpicLimits {
            max_parallel,
            ..LIMITS
        };
        assert_eq!(
            epic_step(&facts(children.clone()), &limits),
            run(&starts),
            "max_parallel {max_parallel}"
        );
    }
}

#[test]
fn a_ready_explore_child_starts_alone_and_an_explore_child_in_progress_holds_the_epic() {
    let children = vec![
        child(2, BacklogStatus::Backlog),
        explore(3, BacklogStatus::Backlog),
        child(4, BacklogStatus::Backlog),
    ];
    assert_eq!(epic_step(&facts(children.clone()), &LIMITS), run(&[3]));
    let mut both = children;
    both.push(explore(5, BacklogStatus::InProgress));
    assert_eq!(
        epic_step(&facts(both), &LIMITS),
        EpicStep::Hold,
        "an explore child in progress, claimed or running, holds the epic like a live explorer"
    );
    let claimed = facts(vec![
        explore(3, BacklogStatus::InProgress),
        child(4, blocked(R::TaskLost)),
    ]);
    assert_eq!(
        epic_step(&claimed, &LIMITS),
        EpicStep::Hold,
        "no re-plan either"
    );
}

#[test]
fn not_before_owner_and_project_decide_which_backlog_children_are_ready() {
    let later = EpicChild {
        not_before: Some(date("2026-11-29")),
        ..child(2, BacklogStatus::Backlog)
    };
    let today = EpicChild {
        not_before: Some(date("2026-11-28")),
        ..child(3, BacklogStatus::Backlog)
    };
    let users = EpicChild {
        agent: false,
        ..child(4, BacklogStatus::Backlog)
    };
    let elsewhere = EpicChild {
        skip: Some("project elsewhere".to_owned()),
        ..child(5, BacklogStatus::Backlog)
    };
    assert_eq!(
        epic_step(&facts(vec![later, today, users, elsewhere]), &LIMITS),
        EpicStep::Run {
            starts: vec![3],
            skipped: vec![(5, "project elsewhere".to_owned())],
            held: false,
        }
    );
}

#[test]
fn the_session_room_caps_the_starts_and_says_when_it_held_one() {
    let children = vec![
        child(2, BacklogStatus::Backlog),
        child(3, BacklogStatus::Backlog),
    ];
    let cases = [
        (Some(0), vec![], true),
        (Some(1), vec![2], true),
        (Some(2), vec![2, 3], false),
        (None, vec![2, 3], false),
    ];
    for (room, starts, held) in cases {
        let limits = EpicLimits { room, ..LIMITS };
        assert_eq!(
            epic_step(&facts(children.clone()), &limits),
            EpicStep::Run {
                starts: starts.into_iter().collect(),
                skipped: Vec::new(),
                held
            },
            "room {room:?}"
        );
    }
    let limits = EpicLimits {
        room: Some(0),
        ..LIMITS
    };
    assert_eq!(
        epic_step(&facts(vec![explore(2, BacklogStatus::Backlog)]), &limits),
        EpicStep::Run {
            starts: Vec::new(),
            skipped: Vec::new(),
            held: true
        },
        "an explore child waits for room too"
    );
    let full = EpicLimits {
        max_parallel: 1,
        room: Some(0),
        ..LIMITS
    };
    let running = vec![
        child(2, BacklogStatus::InProgress),
        child(3, BacklogStatus::Backlog),
    ];
    assert_eq!(
        epic_step(&facts(running), &full),
        run(&[]),
        "nothing held when max_parallel already stops the start"
    );
}

#[test]
fn a_blocked_child_triggers_a_re_plan_before_any_start_and_only_once_per_block() {
    let lost = EpicChild {
        block_event: Some(40),
        ..child(2, blocked(R::TaskLost))
    };
    let partial = EpicChild {
        block_event: Some(41),
        ..child(3, blocked(R::Partial))
    };
    let cancelled = child(4, blocked(R::DepCancelled));
    let waiting = child(5, blocked(R::Depends));
    let decision = child(6, blocked(R::Decision));
    let ready = child(7, BacklogStatus::Backlog);
    let step = epic_step(
        &facts(vec![
            lost.clone(),
            partial,
            cancelled,
            waiting.clone(),
            decision.clone(),
            ready.clone(),
        ]),
        &LIMITS,
    );
    let EpicStep::Replan(ReplanTrigger::Blocked(causes)) = step else {
        unreachable!("{step:?}")
    };
    let seen: Vec<(i64, R, Option<i64>)> = causes
        .iter()
        .map(|cause| (cause.child, cause.reason, cause.event))
        .collect();
    assert_eq!(
        seen,
        vec![
            (2, R::TaskLost, Some(40)),
            (3, R::Partial, Some(41)),
            (4, R::DepCancelled, None)
        ]
    );
    assert_eq!(causes[0].note.as_deref(), Some("task_lost note"));
    let replanned = EpicChild {
        block_replanned: true,
        ..lost
    };
    assert_eq!(
        epic_step(&facts(vec![replanned, waiting, decision, ready]), &LIMITS),
        run(&[7]),
        "a block that already caused a re-plan triggers none"
    );
}

#[test]
fn no_open_child_asks_whether_the_plan_is_complete() {
    let finished = vec![
        child(2, BacklogStatus::Done),
        child(3, BacklogStatus::Cancelled),
        explore(4, BacklogStatus::Done),
    ];
    assert_eq!(
        epic_step(&facts(finished), &LIMITS),
        EpicStep::Replan(ReplanTrigger::PlanComplete)
    );
    assert_eq!(
        epic_step(&facts(Vec::new()), &LIMITS),
        EpicStep::Replan(ReplanTrigger::PlanComplete)
    );
}

#[test]
fn only_an_explore_child_in_the_backlog_or_in_progress_holds_the_triggers() {
    for status in [BacklogStatus::Backlog, BacklogStatus::InProgress] {
        let children = vec![child(2, blocked(R::TaskLost)), explore(3, status.clone())];
        let step = epic_step(&facts(children), &LIMITS);
        assert!(
            !matches!(step, EpicStep::Replan(_) | EpicStep::Churn { .. }),
            "{status}: {step:?}"
        );
    }
}

#[test]
fn a_lost_re_plan_child_blocks_the_epic_instead_of_a_new_re_plan() {
    for reason in [R::TaskLost, R::Partial] {
        let lost_replan = EpicChild {
            block_event: Some(50),
            ..explore(3, blocked(reason))
        };
        let step = epic_step(
            &facts(vec![child(2, BacklogStatus::Done), lost_replan]),
            &LIMITS,
        );
        assert_eq!(
            step,
            EpicStep::ReplanLost {
                child: 3,
                note: format!(
                    "re-plan #3 could not run: {reason} note; fix its brief (backlog_edit) and unblock #3, or cancel it, then unblock #1"
                )
            },
            "{reason}"
        );
    }
}

#[test]
fn a_cancelled_dependency_of_an_explore_child_is_still_a_cause() {
    let cancelled = EpicChild {
        block_event: Some(52),
        ..explore(3, blocked(R::DepCancelled))
    };
    let step = epic_step(&facts(vec![cancelled]), &LIMITS);
    let EpicStep::Replan(ReplanTrigger::Blocked(causes)) = step else {
        unreachable!("{step:?}")
    };
    assert_eq!(
        causes.iter().map(|cause| cause.child).collect::<Vec<_>>(),
        vec![3]
    );
}

#[test]
fn the_743_sequence_ends_with_one_re_plan_and_a_block() {
    let lost = EpicChild {
        block_event: Some(60),
        ..child(2, blocked(R::TaskLost))
    };
    let first = epic_step(&facts(vec![lost.clone()]), &LIMITS);
    assert!(matches!(first, EpicStep::Replan(_)), "{first:?}");
    let replanned = EpicChild {
        block_replanned: true,
        ..lost
    };
    let lost_replan = EpicChild {
        block_event: Some(61),
        replan_counted: true,
        ..explore(3, blocked(R::TaskLost))
    };
    let mut after = facts(vec![replanned, lost_replan]);
    after.replans = 1;
    let step = epic_step(&after, &LIMITS);
    assert!(
        matches!(step, EpicStep::ReplanLost { child: 3, .. }),
        "{step:?}"
    );
}

#[test]
fn the_lost_note_keeps_the_fix_within_the_cap() {
    use headwork_core::backlog::{BLOCK_NOTE_CHARS, replan_lost_note};
    let long = "x ".repeat(400);
    let note = replan_lost_note(12, 34, Some(&long));
    assert!(note.chars().count() <= BLOCK_NOTE_CHARS, "{note}");
    assert!(
        note.starts_with("re-plan #34 could not run: ")
            && note.ends_with("or cancel it, then unblock #12"),
        "{note}"
    );
    assert!(!note.contains('\n'));
}

#[test]
fn an_explicit_re_plan_waiting_on_a_lost_child_does_not_hide_the_loss() {
    let lost = EpicChild {
        block_event: Some(51),
        ..child(2, blocked(R::TaskLost))
    };
    let waiting = explore(3, blocked(R::Depends));
    let step = epic_step(&facts(vec![lost, waiting]), &LIMITS);
    let EpicStep::Replan(ReplanTrigger::Blocked(causes)) = step else {
        unreachable!("{step:?}")
    };
    assert_eq!(
        causes.iter().map(|cause| cause.child).collect::<Vec<_>>(),
        vec![2],
        "the explore child blocked depends holds nothing and is no cause"
    );
}

#[test]
fn a_trigger_at_max_replans_blocks_for_churn_and_zero_means_no_limit() {
    let mut at_cap = facts(vec![child(2, blocked(R::TaskLost))]);
    at_cap.replans = 5;
    assert_eq!(epic_step(&at_cap, &LIMITS), EpicStep::Churn { replans: 5 });
    let mut below = at_cap.clone();
    below.replans = 4;
    assert!(matches!(epic_step(&below, &LIMITS), EpicStep::Replan(_)));
    let unlimited = EpicLimits {
        max_replans: 0,
        ..LIMITS
    };
    at_cap.replans = 500;
    assert!(matches!(
        epic_step(&at_cap, &unlimited),
        EpicStep::Replan(_)
    ));
    let mut quiet = facts(vec![child(2, BacklogStatus::InProgress)]);
    quiet.replans = 9;
    assert_eq!(
        epic_step(&quiet, &LIMITS),
        run(&[]),
        "the count alone blocks nothing"
    );
}

#[test]
fn child_slugs_name_the_epic_and_the_child_and_are_valid_slugs() {
    assert_eq!(
        child_slug(7, 12, "Store piece: add rows", "", "me-sim"),
        "e7-12-store-piece-add-rows"
    );
    assert_eq!(child_slug(7, 12, "!!", "", "me-sim"), "e7-12");
    assert!(
        headwork_core::Slug::new(child_slug(7, 12, "Épic, façade (big)!", "", "me-sim")).is_ok()
    );
}

#[test]
fn a_child_brief_is_made_from_its_text_notes_and_epic() {
    let notes = vec!["keep it small".to_owned()];
    let brief = child_brief(&ChildBrief {
        id: 12,
        text: "Store piece",
        notes: &notes,
        epic: 7,
        epic_text: "Backlog v2",
        project: "headwork",
    });
    assert_eq!(goal_line(&brief).as_deref(), Some("Store piece"));
    for part in [
        "#12",
        "epic #7: Backlog v2",
        "- keep it small\n",
        "Project: headwork\n",
    ] {
        assert!(brief.contains(part), "{part:?} in {brief}");
    }
}

#[test]
fn the_runner_brief_drops_planned_writes_lines_and_adds_only_the_plan_file() {
    use headwork_core::backlog::{holds_writes_line, runner_brief};
    let planned = "Goal: x\n\nWrites: S:/notes/night.md\n- writes: S:/other.md\nKeep this.\n";
    assert!(holds_writes_line(planned));
    assert!(!holds_writes_line("Goal: x\n\nNo grant here.\n"));
    assert_eq!(runner_brief(planned, None), "Goal: x\n\nKeep this.\n");
    assert_eq!(
        runner_brief(planned, Some("S:/notes/epics/7.md")),
        "Goal: x\n\nKeep this.\n\nWrites: S:/notes/epics/7.md\n"
    );
}

#[test]
fn a_re_plan_brief_names_the_reason_each_cause_and_the_plan_file() {
    let trigger = ReplanTrigger::Blocked(vec![
        ReplanCause {
            child: 12,
            text: "Store piece".to_owned(),
            reason: R::TaskLost,
            note: Some("task demo-x failed".to_owned()),
            event: Some(40),
        },
        ReplanCause {
            child: 13,
            text: "Core piece".to_owned(),
            reason: R::DepCancelled,
            note: None,
            event: None,
        },
    ]);
    assert_eq!(
        trigger.child_text(),
        "Re-plan: #12 task_lost, #13 dep_cancelled"
    );
    let brief = replan_brief(&ReplanBrief {
        epic: 7,
        epic_text: "Backlog v2",
        project: "headwork",
        trigger: &trigger,
        plan_path: "/n/epics/7-backlog-v2.md",
    });
    assert_eq!(
        goal_line(&brief).as_deref(),
        Some("Re-plan epic #7: #12 task_lost, #13 dep_cancelled")
    );
    for part in [
        "- #12 Store piece: task_lost (task demo-x failed)\n",
        "- #13 Core piece: dep_cancelled\n",
        "plan_finish",
        "Project: headwork\n",
        "\nWrites: /n/epics/7-backlog-v2.md\n",
    ] {
        assert!(brief.contains(part), "{part:?} in {brief}");
    }
    assert_eq!(
        ReplanTrigger::PlanComplete.child_text(),
        "Re-plan: plan complete?"
    );
    let complete = replan_brief(&ReplanBrief {
        trigger: &ReplanTrigger::PlanComplete,
        epic: 7,
        epic_text: "Backlog v2",
        project: "headwork",
        plan_path: "/n/p.md",
    });
    assert!(!complete.contains("## Blocked children"), "{complete}");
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

const EPIC: MoveFacts<'static> = MoveFacts {
    is_epic: true,
    open_children: 2,
    ..PLAIN
};

fn decision() -> Target {
    Target::Blocked {
        reason: R::Decision,
        note: Some("epic-churn: 5 re-plans".to_owned()),
    }
}

#[test]
fn headwork_blocks_an_in_progress_epic_and_only_an_epic_for_a_decision() {
    let step = transition(
        Some(&BacklogStatus::InProgress),
        &decision(),
        A::Headwork,
        &EPIC,
    )
    .unwrap_or_else(|refusal| unreachable!("{refusal}"));
    assert_eq!(
        step.to,
        BacklogStatus::Blocked(Block {
            reason: R::Decision,
            note: Some("epic-churn: 5 re-plans".to_owned()),
            before: ReturnTo::InProgress,
        })
    );
    let unblocked = transition(Some(&step.to), &Target::Unblock, A::User, &EPIC)
        .unwrap_or_else(|refusal| unreachable!("{refusal}"));
    assert_eq!(
        unblocked.to,
        BacklogStatus::InProgress,
        "back in progress on the user's unblock"
    );
    assert_eq!(
        transition(
            Some(&BacklogStatus::InProgress),
            &decision(),
            A::Headwork,
            &PLAIN
        ),
        Err(MoveRefusal::Reason {
            actor: A::Headwork,
            reason: R::Decision
        }),
        "a plain item is never blocked for a decision by headwork"
    );
    assert_eq!(
        transition(
            Some(&BacklogStatus::Backlog),
            &decision(),
            A::Headwork,
            &EPIC
        ),
        Err(MoveRefusal::Reason {
            actor: A::Headwork,
            reason: R::Decision
        }),
        "an epic only from in progress"
    );
    assert_eq!(
        transition(
            Some(&BacklogStatus::Backlog),
            &decision(),
            A::Headwork,
            &PLAIN
        ),
        Err(MoveRefusal::Reason {
            actor: A::Headwork,
            reason: R::Decision
        }),
        "a backlog item is blocked for a decision by headwork only through the epic sync move"
    );
    for reason in [R::Event, R::Depends] {
        let target = Target::Blocked { reason, note: None };
        assert!(
            transition(
                Some(&BacklogStatus::InProgress),
                &target,
                A::Headwork,
                &EPIC
            )
            .is_err(),
            "{reason}"
        );
    }
}

#[test]
fn the_runner_starts_only_listed_kinds_that_widen_nothing() {
    use headwork_core::backlog::child_kind_refusal;
    let allowed = vec![
        "code".to_owned(),
        "explore".to_owned(),
        "review".to_owned(),
        "silent".to_owned(),
    ];
    assert_eq!(child_kind_refusal("code", &allowed, false, false), None);
    assert_eq!(child_kind_refusal("explore", &allowed, false, false), None);
    for (kind, main_only, extra, why) in [
        ("review", false, false, "never"),
        ("silent", false, false, "never"),
        ("code2", false, false, "not in `[epics] kinds`"),
        ("code", true, false, "main-only"),
        ("code", false, true, "extra_writable"),
    ] {
        let refusal = child_kind_refusal(kind, &allowed, main_only, extra).unwrap();
        assert!(refusal.contains(why), "{kind}: {refusal}");
    }
}

#[test]
fn a_block_note_from_an_error_is_one_short_line_the_status_tag_holds() {
    use headwork_core::backlog::{BLOCK_NOTE_CHARS, block_note_from_error};
    let cases = [
        ("plain error", "plain error"),
        ("first line\nsecond\r\nthird", "first line second third"),
        ("bad [tag] here", "bad tag here"),
        ("  runs   of\t\twhite  ", "runs of white"),
        ("", ""),
    ];
    for (text, note) in cases {
        assert_eq!(block_note_from_error(text), note, "{text:?}");
    }
    let long = "é".repeat(BLOCK_NOTE_CHARS + 50);
    let cut = block_note_from_error(&long);
    assert_eq!(
        cut.chars().count(),
        BLOCK_NOTE_CHARS,
        "cut by characters, not bytes"
    );
    assert_eq!(
        block_note_from_error(&"x".repeat(BLOCK_NOTE_CHARS)).len(),
        BLOCK_NOTE_CHARS
    );
}

#[test]
fn an_explore_child_that_can_never_start_holds_no_trigger() {
    let lost = EpicChild {
        block_event: Some(60),
        ..child(2, blocked(R::TaskLost))
    };
    let users = EpicChild {
        agent: false,
        ..explore(3, BacklogStatus::Backlog)
    };
    let refused = EpicChild {
        skip: Some("kind refused".to_owned()),
        ..explore(4, BacklogStatus::Backlog)
    };
    let later = EpicChild {
        not_before: Some(date("2026-12-24")),
        ..explore(5, BacklogStatus::Backlog)
    };
    for holder in [users, refused, later] {
        let id = holder.id;
        let step = epic_step(&facts(vec![lost.clone(), holder]), &LIMITS);
        assert!(
            matches!(&step, EpicStep::Replan(ReplanTrigger::Blocked(causes)) if causes[0].child == 2),
            "#{id}: {step:?}"
        );
    }
}

#[test]
fn a_ready_explore_child_at_max_replans_churns_instead_of_starting() {
    let mut chain = facts(vec![
        explore(2, BacklogStatus::Done),
        explore(3, BacklogStatus::Backlog),
    ]);
    chain.replans = 5;
    assert_eq!(epic_step(&chain, &LIMITS), EpicStep::Churn { replans: 5 });
    chain.replans = 4;
    assert_eq!(epic_step(&chain, &LIMITS), run(&[3]));
    chain.replans = 5;
    chain.children[1].replan_counted = true;
    assert_eq!(
        epic_step(&chain, &LIMITS),
        run(&[3]),
        "a trigger's own re-plan is counted already and starts"
    );
    chain.children[1].replan_counted = false;
    chain.replans = 50;
    let unlimited = EpicLimits {
        max_replans: 0,
        ..LIMITS
    };
    assert_eq!(epic_step(&chain, &unlimited), run(&[3]), "0 is no limit");
}

#[test]
fn a_re_plan_that_could_never_start_blocks_the_epic_instead() {
    use headwork_core::backlog::replan_stuck_note;
    let refusal = Some("kind `explore` is main-only in the child's project".to_owned());
    let lost = EpicChild {
        block_event: Some(70),
        ..child(2, blocked(R::TaskLost))
    };
    for children in [vec![lost.clone()], vec![child(3, BacklogStatus::Done)]] {
        let mut stuck = facts(children);
        stuck.replan_refusal.clone_from(&refusal);
        assert_eq!(
            epic_step(&stuck, &LIMITS),
            EpicStep::ReplanRefused {
                reason: refusal.clone().unwrap()
            }
        );
    }
    let mut running = facts(vec![lost, child(4, BacklogStatus::Backlog)]);
    running.replan_refusal.clone_from(&refusal);
    running.children[0].block_replanned = true;
    assert_eq!(
        epic_step(&running, &LIMITS),
        run(&[4]),
        "no trigger, no block: the rest runs"
    );
    assert_eq!(
        replan_stuck_note("kind `explore` is main-only"),
        "re-plan cannot start: kind `explore` is main-only"
    );
}

#[test]
fn a_child_refused_for_a_user_only_command_is_no_re_plan_cause() {
    let refused = EpicChild {
        status: BacklogStatus::Blocked(Block {
            reason: R::TaskLost,
            note: Some(
                "spawn failed: the task names `scripts/release.sh`, a user-only command, but kind `code` is not main-only"
                    .to_owned(),
            ),
            before: ReturnTo::InProgress,
        }),
        ..child(2, BacklogStatus::Done)
    };
    assert!(
        !matches!(
            epic_step(&facts(vec![refused.clone()]), &LIMITS),
            EpicStep::Replan(_)
        ),
        "no re-plan of a spawn refusal"
    );
    let lost = child(3, blocked(R::TaskLost));
    let EpicStep::Replan(trigger) = epic_step(&facts(vec![refused, lost]), &LIMITS) else {
        unreachable!("the other lost child still triggers a re-plan");
    };
    let causes: Vec<i64> = trigger.causes().iter().map(|cause| cause.child).collect();
    assert_eq!(causes, vec![3], "only the other lost child");
}
