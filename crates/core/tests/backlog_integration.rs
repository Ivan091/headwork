//! The epic integration branch's pure parts (`docs/decisions/2026-11-29-epic-integration-branch.md`): the branch name,
//! early starts and the finish in the runner's step, the merge hold, the integration child's brief, a part's `## Branch`
//! section and the guard row of an early start.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on a bad date or a refused move"
)]

use headwork_core::backlog::{
    BacklogActor as A, BacklogDate, BacklogStatus, Block, BlockReason as R, BranchProgress,
    ChildDep, EpicChild, EpicFacts, EpicLimits, EpicStep, GateRun, IntegrationFacts,
    IntegrationStartFacts, LinkEffect, MergeChecks, MergeFacts, MoveFacts, MoveKind, MoveRefusal,
    MoveVia, PrLookup, ReplanTrigger, ReturnTo, Start, Target, becomes_integration, branch_section,
    early_ready, epic_branch_name, epic_step, gate_passed, holds_writes_line, integration_brief,
    integration_start_hold, integration_text, is_github_origin, merge_hold, transition,
    waits_reason,
};
use headwork_core::wait::{CheckBucket, CheckFact};
use proptest::prelude::*;

fn date(text: &str) -> BacklogDate {
    BacklogDate::parse(text).unwrap()
}

fn depends() -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason: R::Depends,
        note: Some("#2".to_owned()),
        before: ReturnTo::Backlog,
    })
}

const fn done(item: i64) -> ChildDep {
    ChildDep {
        item,
        done: true,
        in_epic: true,
        on_default: true,
        code_done: None,
    }
}

const fn open(item: i64) -> ChildDep {
    ChildDep {
        item,
        done: false,
        in_epic: true,
        on_default: true,
        code_done: None,
    }
}

fn code_done(item: i64) -> ChildDep {
    ChildDep {
        item,
        done: false,
        in_epic: true,
        on_default: true,
        code_done: Some(format!("e1-{item}-branch")),
    }
}

fn child(id: i64, status: BacklogStatus, deps: Vec<ChildDep>) -> EpicChild {
    EpicChild {
        id,
        text: format!("child {id}"),
        status,
        explore: false,
        agent: true,
        not_before: None,
        skip: None,
        foreign: false,
        block_event: None,
        block_replanned: false,
        replan_counted: false,
        deps,
    }
}

fn facts(children: Vec<EpicChild>) -> EpicFacts {
    EpicFacts {
        epic: 1,
        explorer_live: false,
        children,
        replans: 0,
        replan_refusal: None,
        today: date("2026-11-29"),
        integration: true,
        branch: Some("epic-1-sand".to_owned()),
        integration_item: None,
        plan_confirmed: false,
    }
}

const LIMITS: EpicLimits = EpicLimits {
    max_parallel: 3,
    max_replans: 5,
    room: None,
};

fn early(child: i64, dep: i64) -> Start {
    Start {
        child,
        early_on: Some((dep, format!("e1-{dep}-branch"))),
    }
}

#[test]
fn the_epic_branch_is_named_after_the_epic_and_its_first_words() {
    assert_eq!(
        epic_branch_name(276, "Epic integration branch, start before review"),
        "epic-276-epic-integration-branch"
    );
    assert_eq!(epic_branch_name(9, "!!"), "epic-9", "no word");
    assert_eq!(
        integration_text(276, "master"),
        "Integrate epic #276 into master"
    );
}

#[test]
fn a_child_is_ready_early_only_on_exactly_one_code_done_dependency() {
    let base = || child(5, depends(), vec![done(2), code_done(3)]);
    let ready = facts(vec![base()]);
    assert_eq!(
        early_ready(&base(), &ready),
        Some((3, "e1-3-branch".to_owned())),
        "one code-done dependency, the rest done"
    );
    let cases: Vec<(&str, EpicChild, Option<i64>, bool)> = vec![
        (
            "two not done",
            child(5, depends(), vec![code_done(2), code_done(3)]),
            None,
            true,
        ),
        (
            "the one left is not code-done",
            child(5, depends(), vec![done(2), open(3)]),
            None,
            true,
        ),
        (
            "all done",
            child(5, depends(), vec![done(2), done(3)]),
            None,
            true,
        ),
        (
            "explore",
            EpicChild {
                explore: true,
                ..base()
            },
            None,
            true,
        ),
        ("the integration child", base(), Some(5), true),
        (
            "the user's",
            EpicChild {
                agent: false,
                ..base()
            },
            None,
            true,
        ),
        (
            "not yet due",
            EpicChild {
                not_before: Some(date("2026-11-30")),
                ..base()
            },
            None,
            true,
        ),
        (
            "refused",
            EpicChild {
                skip: Some("no".to_owned()),
                ..base()
            },
            None,
            true,
        ),
        (
            "blocked dep_cancelled",
            EpicChild {
                status: BacklogStatus::Blocked(Block {
                    reason: R::DepCancelled,
                    note: None,
                    before: ReturnTo::Backlog,
                }),
                ..base()
            },
            None,
            true,
        ),
        (
            "in the backlog",
            EpicChild {
                status: BacklogStatus::Backlog,
                ..base()
            },
            None,
            true,
        ),
        ("no integration", base(), None, false),
    ];
    for (name, candidate, integration_item, integration) in cases {
        let epic = EpicFacts {
            integration_item,
            integration,
            ..facts(vec![candidate.clone()])
        };
        assert_eq!(early_ready(&candidate, &epic), None, "{name}");
    }
}

#[test]
fn a_child_with_a_dependency_outside_its_epic_is_never_ready_early() {
    let outside = ChildDep {
        in_epic: false,
        ..done(1)
    };
    let candidate = child(5, depends(), vec![outside, code_done(3)]);
    let epic = facts(vec![candidate.clone()]);
    assert_eq!(early_ready(&candidate, &epic), None);
    let inside = child(5, depends(), vec![done(1), code_done(3)]);
    assert!(early_ready(&inside, &epic).is_some());
}

#[test]
fn an_outside_dependency_has_reached_the_default_branch_only_when_done_and_on_it() {
    let table = [
        ("in the epic", true, true, true, false, false),
        (
            "outside, done, on the default branch",
            false,
            true,
            true,
            true,
            false,
        ),
        (
            "outside, done, in an unmerged epic",
            false,
            true,
            false,
            false,
            true,
        ),
        ("outside, not done", false, false, true, false, false),
        (
            "outside, not done, in an unmerged epic",
            false,
            false,
            false,
            false,
            false,
        ),
    ];
    for (name, in_epic, is_done, on_default, reached, waits) in table {
        let dep = ChildDep {
            in_epic,
            done: is_done,
            on_default,
            ..done(1)
        };
        assert_eq!(dep.reached_default(), reached, "{name}");
        assert_eq!(dep.waits_for_default(), waits, "{name}");
    }
}

#[test]
fn a_ready_part_whose_outside_dependency_has_not_reached_the_default_branch_is_skipped() {
    let waiting = ChildDep {
        in_epic: false,
        on_default: false,
        ..done(9)
    };
    let landed = ChildDep {
        in_epic: false,
        ..done(8)
    };
    let epic = facts(vec![
        child(2, BacklogStatus::Backlog, vec![waiting, done(1)]),
        child(3, BacklogStatus::Backlog, vec![landed]),
        child(4, BacklogStatus::Backlog, Vec::new()),
    ]);
    let EpicStep::Run {
        starts, skipped, ..
    } = epic_step(&epic, &LIMITS)
    else {
        unreachable!("expected a run");
    };
    assert_eq!(
        skipped,
        [(2, "waits for #9 to reach the default branch".to_owned())]
    );
    assert!(starts.iter().all(|start| start.child != 2), "{starts:?}");
    assert!(starts.iter().any(|start| start.child == 3), "{starts:?}");
    let plain = EpicFacts {
        integration: false,
        ..epic
    };
    let EpicStep::Run { skipped, .. } = epic_step(&plain, &LIMITS) else {
        unreachable!("expected a run");
    };
    assert!(
        skipped.is_empty(),
        "an epic without integration starts from the default branch"
    );
}

#[test]
fn early_starts_follow_the_ready_ones_under_max_parallel_and_room() {
    let children = vec![
        child(2, BacklogStatus::InProgress, Vec::new()),
        child(3, BacklogStatus::Backlog, Vec::new()),
        child(4, depends(), vec![code_done(2)]),
        child(5, depends(), vec![open(2)]),
        child(6, depends(), vec![code_done(2)]),
    ];
    let cases = [
        (
            0,
            None,
            vec![Start::ready(3), early(4, 2), early(6, 2)],
            false,
        ),
        (3, None, vec![Start::ready(3), early(4, 2)], false),
        (2, None, vec![Start::ready(3)], false),
        (0, Some(2), vec![Start::ready(3), early(4, 2)], true),
        (0, Some(0), vec![], true),
    ];
    for (max_parallel, room, starts, held) in cases {
        let limits = EpicLimits {
            max_parallel,
            room,
            ..LIMITS
        };
        assert_eq!(
            epic_step(&facts(children.clone()), &limits),
            EpicStep::Run {
                starts,
                skipped: Vec::new(),
                held
            },
            "max_parallel {max_parallel}, room {room:?}"
        );
    }
}

#[test]
fn a_ready_explore_child_starts_alone_with_no_early_start() {
    let explore = EpicChild {
        explore: true,
        ..child(3, BacklogStatus::Backlog, Vec::new())
    };
    let children = vec![
        child(2, BacklogStatus::InProgress, Vec::new()),
        explore,
        child(4, depends(), vec![code_done(2)]),
    ];
    assert_eq!(
        epic_step(&facts(children), &LIMITS),
        EpicStep::Run {
            starts: vec![Start::ready(3)],
            skipped: Vec::new(),
            held: false
        }
    );
}

#[test]
fn a_done_integration_child_finishes_the_epic_instead_of_a_plan_complete_re_plan() {
    let finished = EpicFacts {
        integration_item: Some(4),
        ..facts(vec![
            child(2, BacklogStatus::Done, Vec::new()),
            child(3, BacklogStatus::Cancelled, Vec::new()),
            child(4, BacklogStatus::Done, vec![done(2)]),
        ])
    };
    assert_eq!(epic_step(&finished, &LIMITS), EpicStep::Finish);
    let running = EpicFacts {
        integration_item: Some(4),
        ..facts(vec![
            child(2, BacklogStatus::Done, Vec::new()),
            child(4, BacklogStatus::InProgress, vec![done(2)]),
        ])
    };
    assert_eq!(
        epic_step(&running, &LIMITS),
        EpicStep::Run {
            starts: Vec::new(),
            skipped: Vec::new(),
            held: false
        },
        "an open integration child: no plan complete"
    );
    let other_open = EpicFacts {
        integration_item: Some(4),
        ..facts(vec![
            child(2, BacklogStatus::Backlog, Vec::new()),
            child(4, BacklogStatus::Done, Vec::new()),
        ])
    };
    assert_eq!(
        epic_step(&other_open, &LIMITS),
        EpicStep::Run {
            starts: vec![Start::ready(2)],
            skipped: Vec::new(),
            held: false
        },
        "another child open: no finish"
    );
    let cancelled = EpicFacts {
        integration_item: Some(4),
        ..facts(vec![
            child(2, BacklogStatus::Done, Vec::new()),
            child(4, BacklogStatus::Cancelled, Vec::new()),
        ])
    };
    assert_eq!(
        epic_step(&cancelled, &LIMITS),
        EpicStep::Replan(ReplanTrigger::PlanComplete),
        "a cancelled integration child re-plans"
    );
    let live = EpicFacts {
        explorer_live: true,
        ..finished
    };
    assert_eq!(
        epic_step(&live, &LIMITS),
        EpicStep::Hold,
        "a live explorer holds"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one table of every case of the merge hold"
)]
fn the_merge_hold_names_its_reason_in_order() {
    let free = MergeFacts {
        item: 5,
        deps_not_done: Vec::new(),
        adds_migration: false,
        migration_holder: None,
        integration: false,
        open_children: 2,
        open_important_findings: 3,
        checks: MergeChecks::NotRead,
    };
    let check = |name: &str, bucket: CheckBucket| CheckFact {
        name: name.to_owned(),
        bucket,
    };
    let cases: Vec<(&str, MergeFacts, Option<&str>)> = vec![
        ("nothing holds a part", free.clone(), None),
        (
            "a dependency not done",
            MergeFacts {
                deps_not_done: vec![3],
                ..free.clone()
            },
            Some("dependency #3"),
        ),
        (
            "dependencies not done beat a second migration",
            MergeFacts {
                deps_not_done: vec![3, 4],
                adds_migration: true,
                migration_holder: Some(2),
                ..free.clone()
            },
            Some("dependencies #3, #4"),
        ),
        (
            "a second migration",
            MergeFacts {
                adds_migration: true,
                migration_holder: Some(2),
                ..free.clone()
            },
            Some("belongs to #2"),
        ),
        (
            "its own migration",
            MergeFacts {
                adds_migration: true,
                migration_holder: Some(5),
                ..free.clone()
            },
            None,
        ),
        (
            "the first migration",
            MergeFacts {
                adds_migration: true,
                ..free.clone()
            },
            None,
        ),
        (
            "the integration child with open findings",
            MergeFacts {
                integration: true,
                ..free.clone()
            },
            Some("3 unresolved important review finding"),
        ),
        (
            "the integration child with open children",
            MergeFacts {
                integration: true,
                open_important_findings: 0,
                ..free.clone()
            },
            Some("2 other open child"),
        ),
        (
            "the integration child renumbers the epic's migration and is never held for it",
            MergeFacts {
                integration: true,
                adds_migration: true,
                migration_holder: Some(2),
                open_important_findings: 0,
                open_children: 0,
                ..free.clone()
            },
            None,
        ),
        (
            "a failing check",
            MergeFacts {
                checks: MergeChecks::Read {
                    checks: vec![
                        check("gate (windows)", CheckBucket::Fail),
                        check("gate (macos)", CheckBucket::Pass),
                    ],
                    expects_ci: true,
                },
                ..free.clone()
            },
            Some("failing checks (gate (windows)): fix them and push"),
        ),
        (
            "a failing check beats a pending one",
            MergeFacts {
                checks: MergeChecks::Read {
                    checks: vec![
                        check("a", CheckBucket::Pending),
                        check("b", CheckBucket::Fail),
                    ],
                    expects_ci: true,
                },
                ..free.clone()
            },
            Some("failing checks (b)"),
        ),
        (
            "a pending check",
            MergeFacts {
                checks: MergeChecks::Read {
                    checks: vec![check("gate", CheckBucket::Pending)],
                    expects_ci: true,
                },
                ..free.clone()
            },
            Some("still running (gate): wait for them (`gh pr checks --watch`)"),
        ),
        (
            "an unreadable check list",
            MergeFacts {
                checks: MergeChecks::Unknown("gh is down".to_owned()),
                ..free.clone()
            },
            Some("could not read the pull request's checks: gh is down"),
        ),
        (
            "passed and skipped checks",
            MergeFacts {
                checks: MergeChecks::Read {
                    checks: vec![
                        check("a", CheckBucket::Pass),
                        check("b", CheckBucket::Skipped),
                    ],
                    expects_ci: true,
                },
                ..free.clone()
            },
            None,
        ),
        (
            "no checks at all",
            MergeFacts {
                checks: MergeChecks::Read {
                    checks: Vec::new(),
                    expects_ci: false,
                },
                ..free.clone()
            },
            None,
        ),
        (
            "no checks yet where the checkout has CI workflows",
            MergeFacts {
                checks: MergeChecks::Read {
                    checks: Vec::new(),
                    expects_ci: true,
                },
                ..free.clone()
            },
            Some(
                "no check has reported on #5's pull request yet: wait for CI (`gh pr checks --watch`)",
            ),
        ),
        (
            "the integration child with no checks yet where the checkout has CI workflows",
            MergeFacts {
                integration: true,
                open_important_findings: 0,
                open_children: 0,
                checks: MergeChecks::Read {
                    checks: Vec::new(),
                    expects_ci: true,
                },
                ..free.clone()
            },
            Some("no check has reported on #5"),
        ),
        (
            "the integration child with a failing check",
            MergeFacts {
                integration: true,
                open_important_findings: 0,
                open_children: 0,
                checks: MergeChecks::Read {
                    checks: vec![check("gate", CheckBucket::Fail)],
                    expects_ci: true,
                },
                ..free.clone()
            },
            Some("failing checks (gate)"),
        ),
        (
            "the integration child, free",
            MergeFacts {
                integration: true,
                open_important_findings: 0,
                open_children: 0,
                ..free
            },
            None,
        ),
    ];
    for (name, case, want) in cases {
        let found = merge_hold(&case);
        match want {
            Some(text) => assert!(
                found.as_deref().is_some_and(|reason| reason.contains(text)),
                "{name}: {found:?}"
            ),
            None => assert_eq!(found, None, "{name}"),
        }
    }
}

#[test]
fn the_integration_brief_merges_the_epic_branch_into_the_default_branch() {
    let brief = integration_brief(7, "Sand physics", "epic-7-sand-physics", "master");
    assert!(
        brief.starts_with("Goal: Integrate epic #7 into master\n"),
        "{brief}"
    );
    for part in [
        "origin/epic-7-sand-physics",
        "renumber it after the newest migration on `master`",
        "full gate",
        "gh pr create --base master",
        "full CI",
        "merge it",
    ] {
        assert!(brief.contains(part), "{part}: {brief}");
    }
    assert!(!holds_writes_line(&brief), "no Writes: line");
}

#[test]
fn a_part_brief_branch_section_names_its_base_target_and_early_start() {
    let plain = branch_section("epic-7-sand", "epic-7-sand", None);
    assert!(plain.starts_with("## Branch\n"), "{plain}");
    assert!(
        plain.contains("starts from `origin/epic-7-sand`"),
        "{plain}"
    );
    assert!(plain.contains("gh pr create --base epic-7-sand"), "{plain}");
    assert!(plain.contains("one store migration"), "{plain}");
    assert!(plain.contains("gh pr checks --watch"), "{plain}");
    assert!(!plain.contains("before #"), "{plain}");
    assert!(
        !plain.contains("git merge"),
        "no outside dependency: {plain}"
    );
    let early = branch_section("e7-3-grains", "epic-7-sand", Some((3, "e7-3-grains")));
    for part in [
        "starts from `origin/e7-3-grains`",
        "gh pr create --base epic-7-sand",
        "before #3's review ended",
        "Do not merge until #3 is done",
        "gh pr merge",
        "rebase onto `origin/epic-7-sand`",
    ] {
        assert!(early.contains(part), "{part}: {early}");
    }
}

const EARLY: MoveFacts<'static> = MoveFacts {
    live_task: None,
    linked_to_actor: false,
    in_actor_epic: false,
    is_actor_epic: false,
    open_children: 0,
    is_epic: false,
    has_project: true,
    links_another_task: false,
    open_dependencies: 1,
    cancelled_dependencies: 0,
    reason: None,
    via: MoveVia::EarlyStart,
    analyzed: true,
    analysis_block: false,
    made_analysis_block: false,
    in_grilled_epic: false,
    grill_go: false,
    live_children: 0,
    before_pause: None,
};

#[test]
fn headwork_starts_a_depends_blocked_child_early_and_links_its_task() {
    let step = transition(Some(&depends()), &Target::InProgress, A::Headwork, &EARLY).unwrap();
    assert_eq!(step.to, BacklogStatus::InProgress);
    assert_eq!(step.kind, MoveKind::EarlyStart);
    assert_eq!(step.link, LinkEffect::Set);
    assert_eq!(
        serde_json::to_value(MoveVia::EarlyStart).ok(),
        Some(serde_json::json!("early_start"))
    );
}

#[test]
fn headwork_blocks_a_backlog_child_for_a_decision_only_through_the_epic_sync_move() {
    let block = Target::Blocked {
        reason: R::Decision,
        note: Some("epic branch could not take master: merge conflict".to_owned()),
    };
    let sync = MoveFacts {
        via: MoveVia::EpicSync,
        ..EARLY
    };
    let plain = MoveFacts {
        via: MoveVia::Plain,
        ..EARLY
    };
    let step = transition(Some(&BacklogStatus::Backlog), &block, A::Headwork, &sync).unwrap();
    assert_eq!(step.kind, MoveKind::Block);
    assert_eq!(
        step.to,
        BacklogStatus::Blocked(Block {
            reason: R::Decision,
            note: Some("epic branch could not take master: merge conflict".to_owned()),
            before: ReturnTo::Backlog,
        })
    );
    assert_eq!(
        serde_json::to_value(MoveVia::EpicSync).ok(),
        Some(serde_json::json!("epic_sync"))
    );
    for (from, actor, facts, why) in [
        (BacklogStatus::Backlog, A::Headwork, &plain, "a plain move"),
        (BacklogStatus::Backlog, A::User, &sync, "the user"),
        (BacklogStatus::Backlog, A::Worker, &sync, "a worker"),
        (
            BacklogStatus::InProgress,
            A::Headwork,
            &sync,
            "from in progress",
        ),
        (depends(), A::Headwork, &sync, "from blocked"),
    ] {
        assert!(
            transition(Some(&from), &block, actor, facts).is_err(),
            "{why}"
        );
    }
    let other = Target::Blocked {
        reason: R::TaskLost,
        note: None,
    };
    assert!(
        transition(Some(&BacklogStatus::Backlog), &other, A::Headwork, &sync).is_err(),
        "only a decision"
    );
}

#[test]
fn the_link_after_an_early_claim_relinks_whatever_the_dependencies_and_only_for_headwork() {
    let waiting = MoveFacts {
        open_dependencies: 2,
        cancelled_dependencies: 1,
        ..EARLY
    };
    let step = transition(
        Some(&BacklogStatus::InProgress),
        &Target::InProgress,
        A::Headwork,
        &waiting,
    )
    .unwrap();
    assert_eq!((step.kind, step.link), (MoveKind::Relink, LinkEffect::Set));
    let live = MoveFacts {
        live_task: Some("headwork-x"),
        ..EARLY
    };
    assert_eq!(
        transition(
            Some(&BacklogStatus::InProgress),
            &Target::InProgress,
            A::Headwork,
            &live
        ),
        Err(MoveRefusal::TaskWorks("headwork-x".to_owned()))
    );
    for actor in [A::User, A::User] {
        assert!(
            transition(
                Some(&BacklogStatus::InProgress),
                &Target::InProgress,
                actor,
                &EARLY
            )
            .is_err(),
            "{actor}"
        );
    }
}

#[test]
fn an_early_start_is_refused_to_anyone_but_headwork_and_from_any_other_status() {
    for actor in [A::User, A::User, A::Explorer, A::Worker] {
        let facts = MoveFacts {
            linked_to_actor: true,
            in_actor_epic: true,
            ..EARLY
        };
        assert!(
            transition(Some(&depends()), &Target::InProgress, actor, &facts).is_err(),
            "{actor}"
        );
    }
    let others = [
        BacklogStatus::Backlog,
        BacklogStatus::Done,
        BacklogStatus::Cancelled,
        BacklogStatus::Blocked(Block {
            reason: R::DepCancelled,
            note: None,
            before: ReturnTo::Backlog,
        }),
        BacklogStatus::Blocked(Block {
            reason: R::Depends,
            note: None,
            before: ReturnTo::InProgress,
        }),
        BacklogStatus::Blocked(Block {
            reason: R::Decision,
            note: None,
            before: ReturnTo::Backlog,
        }),
    ];
    for from in &others {
        assert!(
            matches!(
                transition(Some(from), &Target::InProgress, A::Headwork, &EARLY),
                Err(MoveRefusal::NotAllowed { .. })
            ),
            "from {from}"
        );
    }
}

#[test]
fn an_early_start_is_refused_with_a_live_task_no_project_or_too_many_waiting_dependencies() {
    let cases: Vec<(MoveFacts<'static>, MoveRefusal)> = vec![
        (
            MoveFacts {
                live_task: Some("headwork-x"),
                ..EARLY
            },
            MoveRefusal::TaskWorks("headwork-x".to_owned()),
        ),
        (
            MoveFacts {
                has_project: false,
                ..EARLY
            },
            MoveRefusal::NoProject,
        ),
        (
            MoveFacts {
                open_dependencies: 2,
                ..EARLY
            },
            MoveRefusal::Dependencies {
                open: 2,
                cancelled: 0,
            },
        ),
        (
            MoveFacts {
                cancelled_dependencies: 1,
                ..EARLY
            },
            MoveRefusal::Dependencies {
                open: 1,
                cancelled: 1,
            },
        ),
    ];
    for (facts, want) in cases {
        assert_eq!(
            transition(Some(&depends()), &Target::InProgress, A::Headwork, &facts),
            Err(want.clone()),
            "{want}"
        );
    }
}

fn any_dep() -> impl Strategy<Value = ChildDep> {
    (1_i64..5, 0_u8..3).prop_map(|(item, state)| match state {
        0 => done(item),
        1 => open(item),
        _ => code_done(item),
    })
}

fn any_child(id: i64) -> impl Strategy<Value = EpicChild> {
    (
        0_u8..4,
        any::<bool>(),
        proptest::collection::vec(any_dep(), 0..3),
    )
        .prop_map(move |(status, explore, deps)| {
            let status = match status {
                0 => BacklogStatus::Backlog,
                1 => BacklogStatus::InProgress,
                2 => depends(),
                _ => BacklogStatus::Done,
            };
            EpicChild {
                explore,
                ..child(id, status, deps)
            }
        })
}

proptest! {
    #[test]
    fn early_starts_never_take_explore_or_the_integration_child_nor_break_the_limits(
        children in (any_child(10), any_child(11), any_child(12), any_child(13), any_child(14)),
        integration_item in proptest::option::of(10_i64..15),
        max_parallel in 0_u32..4,
        room in proptest::option::of(0_usize..4),
    ) {
        let (a, b, c, d, e) = children;
        let epic = EpicFacts { integration_item, ..facts(vec![a, b, c, d, e]) };
        let limits = EpicLimits { max_parallel, max_replans: 0, room };
        if let EpicStep::Run { starts, .. } = epic_step(&epic, &limits) {
            prop_assert!(starts.len() <= room.unwrap_or(usize::MAX), "room");
            let explore_start = starts.iter().any(|start| {
                epic.children.iter().any(|child| child.id == start.child && child.explore)
            });
            if !explore_start && max_parallel != 0 {
                let running = epic
                    .children
                    .iter()
                    .filter(|child| !child.explore && child.status == BacklogStatus::InProgress)
                    .count();
                prop_assert!(
                    starts.is_empty() || running + starts.len() <= usize::try_from(max_parallel).unwrap(),
                    "max_parallel"
                );
            }
            for start in starts.iter().filter(|start| start.early_on.is_some()) {
                let child = epic.children.iter().find(|child| child.id == start.child).unwrap();
                prop_assert!(!child.explore, "an explore child started early");
                prop_assert!(Some(child.id) != integration_item, "the integration child started early");
                prop_assert_eq!(child.status.clone(), depends());
            }
        }
    }
}

fn run(command: &str, exit: Option<i64>) -> GateRun {
    GateRun {
        command: command.to_owned(),
        exit,
    }
}

#[test]
fn only_the_newest_check_script_run_decides_whether_the_gate_passed() {
    let cases: Vec<(&str, Vec<GateRun>, bool)> = vec![
        ("no run counts as passed", vec![], true),
        (
            "the newest check passed",
            vec![
                run("bash scripts/check.sh", Some(1)),
                run("bash scripts/check.sh", Some(0)),
            ],
            true,
        ),
        (
            "the newest check failed",
            vec![
                run("bash scripts/check.sh", Some(0)),
                run("bash scripts/check.sh --quick", Some(1)),
            ],
            false,
        ),
        (
            "a passing test run does not clear a failed check",
            vec![
                run("bash scripts/check.sh", Some(1)),
                run("cargo test -p headwork-core", Some(0)),
            ],
            false,
        ),
        (
            "a failing test run does not fail a passed check",
            vec![
                run("bash scripts/check.sh", Some(0)),
                run("cargo test -p headwork-core", Some(101)),
            ],
            true,
        ),
        (
            "runs of other commands only count as none",
            vec![run("cargo clippy", Some(1))],
            true,
        ),
        (
            "a windows path and a missing exit",
            vec![run(r"bash S:\Code\x\scripts\check.sh", None)],
            false,
        ),
        (
            "a script merely named like it",
            vec![run("bash scripts/recheck.sh", Some(1))],
            true,
        ),
    ];
    for (name, runs, want) in cases {
        assert_eq!(gate_passed(&runs), want, "{name}");
    }
}

#[test]
fn an_epic_becomes_integration_only_when_it_opted_in_or_has_its_branch() {
    let table = [
        (true, true, BranchProgress::NotStarted, true),
        (true, true, BranchProgress::StartedWithoutBranch, false),
        (true, true, BranchProgress::HasBranch, true),
        (false, true, BranchProgress::NotStarted, false),
        (false, true, BranchProgress::StartedWithoutBranch, false),
        (false, true, BranchProgress::HasBranch, true),
        (false, false, BranchProgress::HasBranch, true),
        (true, false, BranchProgress::NotStarted, false),
        (true, false, BranchProgress::HasBranch, true),
    ];
    for (opted_in, takes, progress, expected) in table {
        assert_eq!(
            becomes_integration(&IntegrationFacts {
                opted_in,
                takes,
                progress
            }),
            expected,
            "opted in {opted_in}, takes {takes}, {progress:?}"
        );
    }
    assert_eq!(BranchProgress::of(true, true), BranchProgress::HasBranch);
    assert_eq!(
        BranchProgress::of(false, true),
        BranchProgress::StartedWithoutBranch
    );
    assert_eq!(BranchProgress::of(false, false), BranchProgress::NotStarted);
}

#[test]
fn a_per_project_cap_of_one_runs_one_live_child_and_starts_nothing_early() {
    let cases = [
        (
            "none live: one ready child starts",
            vec![
                child(2, BacklogStatus::Backlog, Vec::new()),
                child(3, BacklogStatus::Backlog, Vec::new()),
            ],
            vec![Start::ready(2)],
            false,
        ),
        (
            "one live: nothing starts, no early start on its code-done branch",
            vec![
                child(2, BacklogStatus::InProgress, Vec::new()),
                child(3, BacklogStatus::Backlog, Vec::new()),
                child(4, depends(), vec![code_done(2)]),
            ],
            vec![],
            false,
        ),
    ];
    let limits = EpicLimits {
        max_parallel: 1,
        ..LIMITS
    };
    for (name, children, starts, held) in cases {
        let step = epic_step(&facts(children), &limits);
        let EpicStep::Run {
            starts: got,
            held: got_held,
            ..
        } = step
        else {
            unreachable!("{name}: expected a run");
        };
        assert_eq!(got, starts, "{name}");
        assert_eq!(got_held, held, "{name}");
    }
}

#[test]
fn a_cap_of_one_starts_no_early_child_even_with_no_one_running() {
    let children = vec![child(4, depends(), vec![code_done(2)])];
    let limits = EpicLimits {
        max_parallel: 1,
        ..LIMITS
    };
    assert_eq!(
        epic_step(&facts(children.clone()), &limits),
        EpicStep::Run {
            starts: vec![],
            skipped: Vec::new(),
            held: false
        }
    );
    assert_eq!(
        epic_step(&facts(children), &LIMITS),
        EpicStep::Run {
            starts: vec![early(4, 2)],
            skipped: Vec::new(),
            held: false
        }
    );
}

fn explore_child(id: i64, status: BacklogStatus) -> EpicChild {
    EpicChild {
        explore: true,
        ..child(id, status, Vec::new())
    }
}

#[test]
fn an_unstarted_integration_child_does_not_hide_the_end_of_the_plan() {
    let with = |children: Vec<EpicChild>| EpicFacts {
        integration_item: Some(3),
        ..facts(children)
    };
    let complete = EpicStep::Replan(ReplanTrigger::PlanComplete);
    let ready_integration = with(vec![
        child(3, BacklogStatus::Backlog, Vec::new()),
        child(4, BacklogStatus::Done, Vec::new()),
    ]);
    assert_eq!(epic_step(&ready_integration, &LIMITS), complete, "backlog");
    let waiting_integration = with(vec![
        child(3, depends(), vec![open(4)]),
        child(4, BacklogStatus::Done, Vec::new()),
    ]);
    assert_eq!(
        epic_step(&waiting_integration, &LIMITS),
        complete,
        "blocked on depends"
    );
    let checked = EpicFacts {
        plan_confirmed: true,
        ..with(vec![
            child(3, BacklogStatus::Backlog, Vec::new()),
            child(4, BacklogStatus::Done, Vec::new()),
            explore_child(5, BacklogStatus::Done),
        ])
    };
    let block_replanned = with(vec![
        child(3, BacklogStatus::Backlog, Vec::new()),
        child(4, BacklogStatus::Done, Vec::new()),
        explore_child(5, BacklogStatus::Done),
    ]);
    assert_eq!(
        epic_step(&block_replanned, &LIMITS),
        complete,
        "a done block re-plan did not check the plan"
    );
    assert_eq!(
        epic_step(&checked, &LIMITS),
        EpicStep::Run {
            starts: vec![Start::ready(3)],
            skipped: Vec::new(),
            held: false
        },
        "the re-plan found the plan complete: the integration child starts"
    );
    let grown = EpicFacts {
        plan_confirmed: false,
        ..with(vec![
            child(3, depends(), vec![open(6)]),
            child(4, BacklogStatus::Done, Vec::new()),
            explore_child(5, BacklogStatus::Done),
            child(6, BacklogStatus::Backlog, Vec::new()),
        ])
    };
    assert_eq!(
        epic_step(&grown, &LIMITS),
        EpicStep::Run {
            starts: vec![Start::ready(6)],
            skipped: Vec::new(),
            held: false
        },
        "a stage the re-plan added runs first"
    );
    let grown_done = with(vec![
        child(3, BacklogStatus::Backlog, Vec::new()),
        explore_child(5, BacklogStatus::Done),
        child(6, BacklogStatus::Done, Vec::new()),
    ]);
    assert_eq!(
        epic_step(&grown_done, &LIMITS),
        complete,
        "the added stage is done: check the plan again"
    );
    let replanning = with(vec![
        child(3, depends(), vec![open(5)]),
        child(4, BacklogStatus::Done, Vec::new()),
        explore_child(5, BacklogStatus::Backlog),
    ]);
    assert_eq!(
        epic_step(&replanning, &LIMITS),
        EpicStep::Run {
            starts: vec![Start::ready(5)],
            skipped: Vec::new(),
            held: false
        },
        "the re-plan child waits to start, it is not another trigger"
    );
}

#[test]
fn the_integration_child_waits_for_no_second_integrator() {
    let facts = |tasks: &[&str], pr: PrLookup| IntegrationStartFacts {
        branch: "epic-1-sand".to_owned(),
        live_tasks: tasks.iter().map(|task| (*task).to_owned()).collect(),
        pr,
    };
    for pr in [PrLookup::Skipped, PrLookup::NoPr] {
        assert_eq!(integration_start_hold(&facts(&[], pr)), None);
    }
    let open = PrLookup::Open("https://github.com/o/r/pull/168".to_owned());
    let why = integration_start_hold(&facts(&[], open.clone())).unwrap();
    assert!(
        why.contains("pull/168") && why.contains("epic-1-sand"),
        "{why}"
    );
    let failed = PrLookup::Failed("gh is not signed in".to_owned());
    let why = integration_start_hold(&facts(&[], failed.clone())).unwrap();
    assert!(
        why.contains("could not tell")
            && why.contains("gh is not signed in")
            && why.contains("epic-1-sand"),
        "the lookup fails closed: {why}"
    );
    for pr in [PrLookup::Skipped, PrLookup::NoPr, open, failed] {
        let why = integration_start_hold(&facts(&["headwork-integrate"], pr)).unwrap();
        assert!(
            why.contains("headwork-integrate") && why.contains("epic-1-sand"),
            "{why}"
        );
    }
}

#[test]
fn only_a_github_origin_has_pull_requests_to_look_for() {
    for github in [
        "git@github.com:Ivan091/headwork.git",
        "https://github.com/Ivan091/headwork.git",
        "ssh://git@github.com/Ivan091/headwork.git",
        "https://user@GitHub.com/o/r",
        "git@github.example.com:o/r.git",
        "  https://github.com/o/r
",
    ] {
        assert!(is_github_origin(github), "{github}");
    }
    for other in [
        "C:/Users/User/origin.git",
        "/tmp/origin.git",
        "file:///tmp/origin.git",
        "git@gitlab.com:o/github.com.git",
        "https://example.com/github.com/r",
        "https://notgithub.com/o/r",
        "",
    ] {
        assert!(!is_github_origin(other), "{other}");
    }
}

#[test]
fn a_child_of_another_project_waits_for_no_epic_branch_dependency() {
    let behind = ChildDep {
        in_epic: false,
        on_default: false,
        ..done(1)
    };
    let own = child(5, BacklogStatus::Backlog, vec![behind]);
    let early = child(7, depends(), vec![done(2), code_done(3)]);
    let epic_early = facts(vec![early.clone()]);
    assert!(early_ready(&early, &epic_early).is_some());
    let away = EpicChild {
        foreign: true,
        ..early
    };
    assert_eq!(early_ready(&away, &epic_early), None, "never early");
    let foreign = EpicChild {
        id: 6,
        foreign: true,
        ..own.clone()
    };
    let epic = EpicFacts {
        integration: true,
        ..facts(vec![own.clone(), foreign.clone()])
    };
    assert_eq!(
        waits_reason(&own, &epic),
        Some("waits for #1 to reach the default branch".to_owned())
    );
    assert_eq!(waits_reason(&foreign, &epic), None);
    assert_eq!(
        epic_step(&epic, &LIMITS),
        EpicStep::Run {
            starts: vec![Start::ready(foreign.id)],
            skipped: vec![(
                own.id,
                "waits for #1 to reach the default branch".to_owned()
            )],
            held: false,
        }
    );
}

#[test]
fn an_open_child_of_another_project_holds_the_epic_open_until_it_is_done() {
    let integration = child(2, BacklogStatus::Done, Vec::new());
    let foreign = |status| EpicChild {
        foreign: true,
        ..child(3, status, Vec::new())
    };
    let facts_with = |status| EpicFacts {
        integration: true,
        integration_item: Some(2),
        ..facts(vec![integration.clone(), foreign(status)])
    };
    assert_ne!(
        epic_step(&facts_with(BacklogStatus::InProgress), &LIMITS),
        EpicStep::Finish,
        "a running foreign child keeps the epic open"
    );
    assert_eq!(
        epic_step(&facts_with(BacklogStatus::Done), &LIMITS),
        EpicStep::Finish
    );
}
