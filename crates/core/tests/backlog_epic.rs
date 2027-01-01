//! The epic explorer's guard rows, the task-end rows of an epic (`docs/backlog.md`, section 12) and the analyzer's slug and
//! brief (section 15).

use headwork_core::TaskState;
use headwork_core::backlog::{
    AnalysisBrief, BacklogActor as A, BacklogStatus, Block, BlockReason as R, DateEffect, EndedBy,
    ItemBrief, ItemKind, ItemStatus, LinkEffect, MoveFacts, MoveKind, MoveRefusal, MoveVia,
    ReturnTo, Target, TaskEndEffect, TaskOutcome, analysis_brief, analysis_slug, goal_line,
    item_brief, item_slug, on_task_end, plan_file_name, short_slug, transition,
};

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

const OWN_EPIC: MoveFacts<'static> = MoveFacts {
    live_task: Some("headwork-epic-7"),
    is_actor_epic: true,
    ..PLAIN
};

const CHILD: MoveFacts<'static> = MoveFacts {
    in_actor_epic: true,
    ..PLAIN
};

const fn depends() -> Target {
    Target::Blocked {
        reason: R::Depends,
        note: None,
    }
}

fn blocked(reason: R, before: ReturnTo) -> BacklogStatus {
    BacklogStatus::Blocked(Block {
        reason,
        note: Some("why".to_owned()),
        before,
    })
}

#[test]
fn an_explorer_finishes_its_own_epic_once_no_child_is_open_and_the_link_ends() {
    for facts in [
        OWN_EPIC,
        MoveFacts {
            live_task: None,
            ..OWN_EPIC
        },
    ] {
        let step = transition(
            Some(&BacklogStatus::InProgress),
            &Target::Done,
            A::Explorer,
            &MoveFacts {
                reason: Some("nothing left"),
                ..facts
            },
        );
        assert_eq!(
            step.map(|step| (step.from, step.to, step.kind, step.link, step.dates)),
            Ok((
                Some(ItemStatus::InProgress),
                BacklogStatus::Done,
                MoveKind::Finish,
                LinkEffect::Clear,
                DateEffect::Stamp
            )),
            "{facts:?}"
        );
    }
}

#[test]
fn an_explorer_may_not_finish_its_epic_while_children_are_open() {
    let refused = transition(
        Some(&BacklogStatus::InProgress),
        &Target::Done,
        A::Explorer,
        &MoveFacts {
            open_children: 2,
            ..OWN_EPIC
        },
    );
    assert_eq!(refused, Err(MoveRefusal::ChildrenOpen(2)));
    assert_eq!(
        MoveRefusal::ChildrenOpen(2).to_string(),
        "the epic has 2 open children: finish or cancel them first"
    );
}

#[test]
fn every_other_explorer_move_of_its_epic_itself_is_refused() {
    use BacklogStatus as S;
    let not = |from: &str, to| MoveRefusal::NotAllowed {
        actor: A::Explorer,
        from: from.to_owned(),
        to,
    };
    let rows: Vec<(BacklogStatus, Target, MoveRefusal)> = vec![
        (S::Backlog, Target::Done, not("backlog", "done")),
        (
            S::Backlog,
            Target::InProgress,
            not("backlog", "in_progress"),
        ),
        (
            S::InProgress,
            Target::Cancelled,
            not("in_progress", "cancelled"),
        ),
        (S::Backlog, Target::Cancelled, not("backlog", "cancelled")),
        (S::Backlog, depends(), not("backlog", "blocked")),
        (
            S::InProgress,
            Target::Unlink,
            not("in_progress", "unlinked"),
        ),
        (
            blocked(R::Decision, ReturnTo::InProgress),
            Target::Unblock,
            not("blocked", "unblocked"),
        ),
        (
            blocked(R::Decision, ReturnTo::InProgress),
            Target::Done,
            not("blocked", "done"),
        ),
        (S::Done, Target::Backlog, not("done", "backlog")),
        (S::Done, Target::Done, not("done", "done")),
    ];
    for (from, to, want) in rows {
        assert_eq!(
            transition(Some(&from), &to, A::Explorer, &OWN_EPIC),
            Err(want),
            "{from:?} -> {to:?}"
        );
    }
}

#[test]
fn an_explorer_may_not_touch_an_epic_or_item_that_is_not_its_own() {
    for to in [Target::Done, Target::Cancelled, depends()] {
        assert_eq!(
            transition(Some(&BacklogStatus::InProgress), &to, A::Explorer, &PLAIN),
            Err(MoveRefusal::OutsideEpic),
            "{to:?}"
        );
    }
    assert_eq!(
        transition(
            Some(&BacklogStatus::Backlog),
            &Target::Cancelled,
            A::Explorer,
            &PLAIN
        ),
        Err(MoveRefusal::OutsideEpic)
    );
}

#[test]
fn the_explorer_rows_for_its_epic_s_children_stay() {
    use BacklogStatus as S;
    let cancel = transition(Some(&S::Backlog), &Target::Cancelled, A::Explorer, &CHILD);
    assert_eq!(cancel.map(|step| step.kind), Ok(MoveKind::Cancel));
    let cancel_blocked = transition(
        Some(&blocked(R::Depends, ReturnTo::Backlog)),
        &Target::Cancelled,
        A::Explorer,
        &CHILD,
    );
    assert_eq!(cancel_blocked.map(|step| step.kind), Ok(MoveKind::Cancel));
    let block = transition(Some(&S::Backlog), &depends(), A::Explorer, &CHILD);
    assert_eq!(block.map(|step| step.kind), Ok(MoveKind::Block));
    let live = MoveFacts {
        live_task: Some("headwork-x"),
        ..CHILD
    };
    assert_eq!(
        transition(Some(&S::Backlog), &Target::Cancelled, A::Explorer, &live),
        Err(MoveRefusal::DropTaskFirst("headwork-x".to_owned())),
        "a child with a live task is never cancelled by the explorer"
    );
    assert_eq!(
        transition(
            Some(&S::InProgress),
            &Target::Cancelled,
            A::Explorer,
            &CHILD
        ),
        Err(MoveRefusal::NotAllowed {
            actor: A::Explorer,
            from: "in_progress".to_owned(),
            to: "cancelled",
        })
    );
    assert_eq!(
        transition(Some(&S::InProgress), &Target::Done, A::Explorer, &CHILD),
        Err(MoveRefusal::NotAllowed {
            actor: A::Explorer,
            from: "in_progress".to_owned(),
            to: "done",
        }),
        "an explorer finishes only its epic, never a child"
    );
}

#[test]
fn the_task_end_table_of_an_epic() {
    let urls = vec!["u/1".to_owned()];
    let release = || {
        Some(TaskEndEffect::Release {
            note: "task t ended, the epic stays in progress".to_owned(),
        })
    };
    let lost = |how: &str| {
        Some(TaskEndEffect::Lost {
            note: format!("task t {how}"),
        })
    };
    let cases: Vec<(TaskState, TaskOutcome, &[String], Option<TaskEndEffect>)> = vec![
        (TaskState::Merged, TaskOutcome::Done, &[], release()),
        (TaskState::Merged, TaskOutcome::Partial, &urls, release()),
        (TaskState::Closed, TaskOutcome::Done, &[], release()),
        (TaskState::Closed, TaskOutcome::Done, &urls, release()),
        (TaskState::Closed, TaskOutcome::Partial, &[], release()),
        (TaskState::Dropped, TaskOutcome::Done, &[], lost("dropped")),
        (
            TaskState::Dropped,
            TaskOutcome::Done,
            &urls,
            lost("dropped"),
        ),
        (TaskState::Failed, TaskOutcome::Done, &urls, lost("failed")),
        (TaskState::Queued, TaskOutcome::Done, &[], None),
        (TaskState::Spawning, TaskOutcome::Done, &[], None),
        (TaskState::Working, TaskOutcome::Partial, &[], None),
        (TaskState::NeedsUser, TaskOutcome::Done, &[], None),
        (TaskState::InReview, TaskOutcome::Done, &urls, None),
        (TaskState::Closing, TaskOutcome::Done, &[], None),
        (TaskState::Interrupted, TaskOutcome::Done, &[], None),
        (TaskState::Parking, TaskOutcome::Done, &[], None),
        (TaskState::Parked, TaskOutcome::Done, &[], None),
    ];
    for (state, outcome, merged, want) in cases {
        assert_eq!(
            on_task_end(
                state,
                outcome,
                ItemKind::Epic,
                merged,
                "t",
                EndedBy::Checked
            ),
            want,
            "{state} {outcome:?}"
        );
    }
    assert_eq!(
        on_task_end(
            TaskState::Closed,
            TaskOutcome::Done,
            ItemKind::Item,
            &[],
            "t",
            EndedBy::Checked
        ),
        Some(TaskEndEffect::Finish {
            note: "task t, no pull request".to_owned()
        }),
        "a plain item still finishes"
    );
}

#[test]
fn releasing_an_epic_unlinks_it_in_progress_only_for_its_own_ending_task() {
    let effect = TaskEndEffect::Release {
        note: "task t ended, the epic stays in progress".to_owned(),
    };
    assert_eq!(effect.target(), Target::Unlink);
    for live_task in [Some("headwork-epic-7"), None] {
        let step = transition(
            Some(&BacklogStatus::InProgress),
            &effect.target(),
            A::Headwork,
            &MoveFacts {
                live_task,
                linked_to_actor: true,
                is_epic: true,
                reason: Some("task t ended, the epic stays in progress"),
                ..PLAIN
            },
        );
        assert_eq!(
            step.map(|step| (step.to, step.kind, step.link, step.dates)),
            Ok((
                BacklogStatus::InProgress,
                MoveKind::Unlink,
                LinkEffect::Clear,
                DateEffect::Keep
            )),
            "{live_task:?}"
        );
    }
    let refused = transition(
        Some(&BacklogStatus::InProgress),
        &Target::Unlink,
        A::Headwork,
        &PLAIN,
    );
    assert!(refused.is_err(), "not the ending task's item: {refused:?}");
    let plain_item = transition(
        Some(&BacklogStatus::InProgress),
        &Target::Unlink,
        A::Headwork,
        &MoveFacts {
            live_task: None,
            linked_to_actor: true,
            ..PLAIN
        },
    );
    assert_eq!(
        plain_item,
        Err(MoveRefusal::NotAllowed {
            actor: A::Headwork,
            from: "in_progress".to_owned(),
            to: "unlinked",
        }),
        "a plain in-progress item is never unlinked, even for its own ending task"
    );
    let by_user = transition(
        Some(&BacklogStatus::InProgress),
        &Target::Unlink,
        A::User,
        &MoveFacts {
            linked_to_actor: true,
            is_epic: true,
            ..PLAIN
        },
    );
    assert!(by_user.is_err(), "only headwork unlinks: {by_user:?}");
}

#[test]
fn the_analyzer_slug_the_item_slug_and_plan_file_come_from_the_item_s_topic_words() {
    let cases = [
        ("Backlog workflow v2: epics!", "backlog-workflow-v2"),
        ("Épic façade (big) one two three", "pic-fa-ade-big"),
        (
            "A very-long-word-like-supercalifragilistic thing",
            "a-very-long-word",
        ),
        ("Abcdefghij klmnopqrst uvwxyz", "abcdefghij-klmnopqrst"),
        (
            "Supercalifragilisticexpialidocious",
            "supercalifragilisticexpi",
        ),
        ("!!!", ""),
        ("", ""),
    ];
    for (text, want) in cases {
        let short = short_slug(text);
        assert_eq!(short, want, "{text}");
        assert!(short.len() <= 24 && !short.ends_with('-'), "{short}");
    }
    assert_eq!(
        analysis_slug(7, "Backlog workflow v2", "", "headwork"),
        "a7-backlog-workflow-v2"
    );
    assert_eq!(analysis_slug(7, "", "!!!", "headwork"), "a7");
    assert_eq!(
        item_slug(7, "", "Backlog workflow v2", "headwork"),
        "i7-backlog-workflow-v2"
    );
    assert_eq!(item_slug(7, "", "", "headwork"), "i7");
    assert_eq!(
        plan_file_name(7, "Backlog workflow v2", "", "headwork"),
        "7-backlog-workflow-v2.md"
    );
    assert_eq!(plan_file_name(7, "", "", "headwork"), "7.md");
    assert!(
        headwork_core::Slug::new(analysis_slug(12, "Épic, façade (big)!", "", "headwork")).is_ok()
    );
    assert!(headwork_core::Slug::new(item_slug(12, "Épic, façade (big)!", "", "headwork")).is_ok());
}

#[test]
fn the_analyzer_brief_holds_the_goal_the_item_the_headings_the_finish_and_the_writes_line() {
    let notes = vec!["first note".to_owned(), "second note".to_owned()];
    let plain = analysis_brief(&AnalysisBrief {
        id: 7,
        text: "Backlog workflow v2",
        notes: &notes,
        project: "headwork",
        epic: false,
        note: None,
        plan_path: "S:/Code/notes/ideas/7-backlog-workflow-v2.md",
        previous: None,
    });
    assert!(
        plain.starts_with("Goal: Analyze backlog item #7 (headwork): Backlog workflow v2\n"),
        "{plain}"
    );
    assert_eq!(
        goal_line(&plain).as_deref(),
        Some("Analyze backlog item #7 (headwork): Backlog workflow v2")
    );
    for part in [
        "#7 Backlog workflow v2",
        "- first note\n- second note\n",
        "analysis only",
        "read only",
        "previous",
        "`## Summary`",
        "`## Verdict`",
        "`single`",
        "`epic: N children`",
        "`reject`",
        "`## Estimate`",
        "`## Questions` (at most 5",
        "`## Answers`",
        "there is no `Go` ask",
        "alternatives A, B, C",
        "headed `Proposals`",
        "`Accept all and implement` means call `analysis_finish` now",
        "Pass `park` only when the user explicitly said to park",
        "send a `PushNotification`",
        "with neither you advise against it and it waits for the user",
        "send the finished plan file again with `SendUserFile`",
        "`AskUserQuestion`",
        "`analysis_brief`",
        "`analysis_split`",
        "`analysis_finish`",
        "refused before `analysis_finish`",
        "SendUserFile",
        "`done`",
        "starts the item",
        "Project: headwork\n",
        "\nWrites: S:/Code/notes/ideas/7-backlog-workflow-v2.md\n",
    ] {
        assert!(plain.contains(part), "{part:?} in {plain}");
    }
    assert!(!plain.contains("The user's words"), "{plain}");
    assert!(!plain.contains("The previous analysis"), "{plain}");
    assert!(!plain.contains("A task proposed this item"), "{plain}");
    let proposed = vec!["Proposed by demo-lead (item #3)".to_owned()];
    let brief = analysis_brief(&AnalysisBrief {
        id: 9,
        text: "A follow-up",
        notes: &proposed,
        project: "headwork",
        epic: false,
        note: None,
        plan_path: "ideas/9.md",
        previous: None,
    });
    assert!(
        brief.contains("A task proposed this item") && brief.contains("`backlog_list`"),
        "{brief}"
    );
    let epic = analysis_brief(&AnalysisBrief {
        id: 8,
        text: "Bare",
        notes: &[],
        project: "demo",
        epic: true,
        note: Some("split it in two"),
        plan_path: "/n/ideas/8-bare.md",
        previous: None,
    });
    assert!(!epic.contains("\n- first"), "{epic}");
    for part in [
        "plan_add",
        "plan_depend",
        "plan_list",
        "Never call `plan_finish`",
        "> split it in two\n",
    ] {
        assert!(epic.contains(part), "{part:?} in {epic}");
    }
    assert!(!epic.contains("analysis_split"), "{epic}");
    assert!(
        epic.contains("## The user's words for this analysis"),
        "{epic}"
    );
}

#[test]
fn a_re_analysis_brief_carries_the_previous_analysis_and_the_user_s_answers() {
    let digest = "## Summary\n\nOld findings.\n\n## Questions\n\n1. Which project?\n";
    let brief = analysis_brief(&AnalysisBrief {
        id: 9,
        text: "Voice ideas",
        notes: &[],
        project: "headwork",
        epic: false,
        note: Some("headwork is the default"),
        plan_path: "/n/ideas/9-voice-ideas.md",
        previous: Some(digest),
    });
    for part in [
        "## The previous analysis",
        "/n/ideas/9-voice-ideas.md holds an earlier analysis",
        "Old findings.",
        "1. Which project?",
        "never add them again",
        "## The user's answers and words\n\n> headwork is the default\n",
    ] {
        assert!(brief.contains(part), "{part:?} in {brief}");
    }
    assert!(
        !brief.contains("The user's words for this analysis"),
        "{brief}"
    );
}

#[test]
fn an_analyzed_item_s_brief_names_its_analysis_when_it_has_no_stored_one() {
    let notes = vec!["keep it small".to_owned()];
    let brief = item_brief(&ItemBrief {
        id: 4,
        text: "Faster export",
        notes: &notes,
        project: "headwork",
        analysis: Some("/n/ideas/4-faster-export.md"),
        analysis_output: Some(12),
    });
    assert_eq!(goal_line(&brief).as_deref(), Some("Faster export"));
    for part in [
        "#4",
        "/n/ideas/4-faster-export.md",
        "- keep it small\n",
        "Project: headwork\n",
    ] {
        assert!(brief.contains(part), "{part:?} in {brief}");
    }
    assert!(!brief.contains("Writes:"), "{brief}");
    let bare = item_brief(&ItemBrief {
        id: 5,
        text: "Bare",
        notes: &[],
        project: "demo",
        analysis: None,
        analysis_output: None,
    });
    assert!(!bare.contains("analysis is"), "{bare}");
    let stored = item_brief(&ItemBrief {
        id: 6,
        text: "Home",
        notes: &[],
        project: "demo",
        analysis: None,
        analysis_output: Some(12),
    });
    assert!(
        stored.contains("`plan` output #12 on its ticket (`item_show` on #6)"),
        "{stored}"
    );
}
