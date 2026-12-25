//! The questions headwork asks about a task it cannot bring back or finish: when, once, how they end, what an answer does and
//! who is told.

use headwork::ops::answer::{AnswerReport, answer};
use headwork_core::AskState;
use headwork_core::needs_you::Topic;
use headwork_core::{RecapKind, Role};
use headwork_store::{AskId, NeedsYouAsk, NewRecap, NewSession};

use super::*;

const IDLE: &str = "done\n\n────\n> \n────\n  ? for shortcuts";
const DRAFT: &str = "done\n\n────\n> wait, first\n────\n  ? for shortcuts";
const TURN: &str = "* Thinking (esc to interrupt)\n\n────\n> \n────\n  ? for shortcuts";

fn asks(w: &World) -> Vec<NeedsYouAsk> {
    w.store.needs_you_asks().unwrap()
}

/// The one question that waits, with its reason's word.
fn only_ask(w: &World) -> (NeedsYouAsk, &'static str) {
    let mut all = asks(w);
    assert_eq!(all.len(), 1, "{all:?}");
    let ask = all.remove(0);
    let reason = Topic::parse(&ask.topic).unwrap().reason.word();
    (ask, reason)
}

fn reply(w: &mut World, ask: AskId, choice: &str) -> anyhow::Result<AnswerReport> {
    let env = env_as!(w, Actor::User);
    answer(&mut w.store, &env, ask, choice)
}

fn ask_state(w: &World, ask: AskId) -> AskState {
    w.store.ask(ask).unwrap().unwrap().state
}

fn ended_task(w: &mut World, slug: &str) -> Task {
    let (task, session) = working(w, slug);
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    run_tick(w);
    assert_eq!(state(w, &task), TaskState::Interrupted, "interrupted");
    interrupted_for(w, &task, 100);
    task
}

fn lost_twice(w: &mut World) -> Task {
    let task = lost_task(w, "sand");
    interrupted_for(w, &task, 100);
    run_tick(w);
    lose_again(w, &task);
    interrupted_for(w, &task, 100);
    task
}

fn failed_task(w: &mut World) -> Task {
    let task = spawn_task(w, "sand");
    overdue_tick(w);
    overdue_tick(w);
    assert_eq!(state(w, &task), TaskState::Failed, "failed");
    task
}

fn closing_for(w: &World, task: &Task, seconds: u32) {
    sql_for(
        w,
        &format!(
            "UPDATE tasks SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds') WHERE id = {}",
            task.id.0
        ),
    );
}

/// A live desk in a pane that shows `screen`, quiet for ten minutes.
fn desk(w: &mut World, id: &str, screen: &str) -> SurfaceId {
    let surface = w.host.add_restored_surface("headwork-desk");
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    w.store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: None,
                role: Role::Desk,
                rc_name: id.to_owned(),
                host: "zellij".to_owned(),
                host_workspace: Some("headwork-desk".to_owned()),
                host_surface: Some(surface.as_str().to_owned()),
            },
            Actor::User,
        )
        .unwrap();
    w.store.session_launched(id, pid, pid, "job").unwrap();
    w.store
        .set_session_state(id, SessionState::Live, Actor::Hook)
        .unwrap();
    sql_for(
        w,
        &format!(
            "UPDATE sessions SET started_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-600 seconds'), last_event_at = NULL
             WHERE id = '{id}'"
        ),
    );
    w.host.set_screen(&surface, screen);
    surface
}

fn typed(w: &World) -> Vec<String> {
    w.host
        .calls()
        .into_iter()
        .filter(|call| call.contains("a question of headwork's own"))
        .collect()
}

fn notices(w: &World) -> usize {
    w.host
        .calls()
        .iter()
        .filter(|call| {
            call.starts_with("notify")
                && !call.contains("Needs you")
                && call.contains("What should headwork do?")
        })
        .count()
}

#[test]
fn a_second_failed_start_asks_once_and_close_closes_the_task() {
    let mut w = world();
    let task = failed_task(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "not-started");
    assert_eq!(ask.task, Some(task.id));
    assert_eq!(ask.options, ["Close it (Recommended)", "Leave it"]);
    assert!(ask.question.starts_with("demo-sand could not be started"));
    assert_eq!(notices(&w), 1, "{:?}", w.host.calls());
    run_tick(&mut w);
    assert_eq!(only_ask(&w).0.id, ask.id, "the same one");
    assert_eq!(notices(&w), 1, "told once");
    let report = reply(&mut w, ask.id, "close it (recommended)").unwrap();
    assert!(report.close.is_some(), "{report:?}");
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "settled");
}

#[test]
fn a_failed_start_of_an_item_can_start_again_as_a_new_task() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand"]);
    let task = spawn_task(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    overdue_tick(&mut w);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "failed");
    let (ask, _) = only_ask(&w);
    assert_eq!(ask.options[0], "Start it again (Recommended)");
    reply(&mut w, ask.id, "1").unwrap();
    let item = w.store.backlog_item(ids[0]).unwrap();
    let current = item.task.unwrap();
    assert!(current.is_live() && current.id != task.id.0, "{current:?}");
    assert_eq!(state(&w, &task), TaskState::Closed, "the failed one goes");
}

#[test]
fn a_task_lost_again_within_the_hour_asks_with_its_last_recap_line_and_reopens_on_the_users_word() {
    let mut w = world();
    let task = lost_twice(&mut w);
    w.store
        .add_recap(
            &NewRecap {
                task_id: Some(task.id),
                session_id: None,
                kind: RecapKind::Session,
                body: "# Recap\n\n- tuning friction, run 12 of 20\n",
            },
            Actor::Worker,
        )
        .unwrap();
    run_tick(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "lost-again");
    assert!(
        ask.question
            .contains("Last: \"tuning friction, run 12 of 20\"."),
        "{}",
        ask.question
    );
    assert_eq!(
        ask.options,
        ["Reopen it (Recommended)", "Close it", "Leave it"]
    );
    reply(&mut w, ask.id, "1").unwrap();
    assert_eq!(state(&w, &task), TaskState::Spawning, "reopened");
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "no question left");
    lose_again(&mut w, &task);
    interrupted_for(&w, &task, 100);
    run_tick(&mut w);
    let (second, _) = only_ask(&w);
    assert_ne!(second.id, ask.id, "a new loss is a new question");
}

#[test]
fn a_lost_task_whose_pane_cannot_open_asks_and_a_failed_reopen_leaves_the_question() {
    let mut w = world();
    let task = lost_task(&mut w, "sand");
    interrupted_for(&w, &task, 100);
    let workspace = newest_session(&w, &task).host_workspace.unwrap();
    w.host.hide(
        &WorkspaceId(workspace.clone()),
        UnreachableSession {
            listed: "0123456789ab".to_owned(),
            cached_name: Some(workspace),
            shares_name: false,
            command: "zellij delete-session --force 0123456789ab".to_owned(),
        },
    );
    run_tick(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "cannot-reopen");
    let error = reply(&mut w, ask.id, "1").unwrap_err();
    assert!(
        format!("{error:#}").contains("was not resumed"),
        "{error:#}"
    );
    assert_eq!(ask_state(&w, ask.id), AskState::Pending, "it waits again");
    assert_eq!(count(&w, "ask-restored"), 1);
    assert_eq!(state(&w, &task), TaskState::Interrupted);
}

#[test]
fn a_session_that_ended_unasked_asks_and_leave_it_is_final() {
    let mut w = world();
    let task = ended_task(&mut w, "sand");
    run_tick(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "ended");
    let report = reply(&mut w, ask.id, "leave it").unwrap();
    assert_eq!(report.did, None, "nothing done");
    for _ in 0..2 {
        run_tick(&mut w);
    }
    assert!(asks(&w).is_empty(), "never asked twice");
    assert_eq!(state(&w, &task), TaskState::Interrupted, "left as it is");
}

#[test]
fn an_ended_session_is_reopened_or_closed_as_picked() {
    for (choice, expected) in [("1", TaskState::Spawning), ("2", TaskState::Closed)] {
        let mut w = world();
        let task = ended_task(&mut w, "sand");
        run_tick(&mut w);
        let (ask, _) = only_ask(&w);
        reply(&mut w, ask.id, choice).unwrap();
        assert_eq!(state(&w, &task), expected, "choice {choice}");
    }
}

#[test]
fn a_session_headwork_asked_to_leave_is_asked_about_only_after_an_hour() {
    let mut w = world();
    let task = ended_task(&mut w, "sand");
    let session = newest_session(&w, &task).id;
    w.store
        .append_event(
            Actor::Tick,
            Some(task.id),
            Some(&session),
            "exit-asked",
            &serde_json::json!({}),
        )
        .unwrap();
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "{:?}", asks(&w));
    interrupted_for(&w, &task, 3700);
    run_tick(&mut w);
    assert_eq!(only_ask(&w).1, "left-open");
}

#[test]
fn a_merged_or_reported_task_whose_session_ended_is_closed_without_a_question() {
    for merged in [true, false] {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        if merged {
            w.git.set("sand", pr(PrState::Merged));
            run_tick(&mut w);
            assert_eq!(state(&w, &task), TaskState::Merged);
        }
        reported(&w, &task, &session);
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Hook)
            .unwrap();
        w.store
            .transition(
                task.id,
                &Trigger::ProcessLost {
                    machine: MachineMode::Normal,
                },
                Actor::Hook,
            )
            .unwrap();
        for child in &mut w.children {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        interrupted_for(&w, &task, 100);
        run_tick(&mut w);
        run_tick(&mut w);
        assert_eq!(state(&w, &task), TaskState::Closed, "merged: {merged}");
        assert_eq!(count(&w, "ask-opened"), 0, "no question");
    }
}

#[test]
fn a_closing_task_that_keeps_a_process_asks_after_ten_minutes_and_ends_it_on_the_users_word() {
    let mut w = world();
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    let task = closing_with(&mut w, "sand", pid);
    w.limits.closing_grace = u64::MAX;
    closing_for(&w, &task, 500);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "not yet");
    closing_for(&w, &task, 700);
    run_tick(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "close-stuck");
    assert!(ask.question.contains("a process of it still runs"));
    reply(&mut w, ask.id, "1").unwrap();
    assert!(wait_dead(pid), "ended");
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
}

#[test]
fn a_close_only_the_user_can_allow_asks_and_does_not_hold_the_close_itself() {
    let mut w = world_extra(false, LEADS);
    let (task, session) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    reported(&w, &task, &session);
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    run_tick(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "close-refused");
    assert_eq!(ask.options, ["Close it (Recommended)", "Leave it"]);
    assert!(
        !w.store.has_waiting_ask(task.id).unwrap(),
        "headwork's own question never blocks a close"
    );
    reply(&mut w, ask.id, "1").unwrap();
    assert!(
        matches!(state(&w, &task), TaskState::Closed | TaskState::Closing),
        "closing"
    );
}

fn error_for(w: &mut World, slug: &str) -> Task {
    let (task, _) = working(w, slug);
    w.git.set_lookups_down(true);
    task
}

fn errors_since(w: &World, seconds: u32) {
    sql_for(
        w,
        &format!(
            "UPDATE findings SET first_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds')
             WHERE rule = 'tick-error'"
        ),
    );
}

#[test]
fn an_error_asks_only_after_an_hour_and_its_question_ends_with_it() {
    let mut w = world();
    let task = error_for(&mut w, "sand");
    run_tick(&mut w);
    errors_since(&w, 3500);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "not yet");
    errors_since(&w, 3700);
    run_tick(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!((reason, ask.task), ("error", Some(task.id)));
    assert!(ask.question.contains("has met the same error for 61 min: "));
    assert!(
        w.store.open_ask_for_task(task.id).unwrap().is_none(),
        "the task itself waits on nothing"
    );
    w.git.set_lookups_down(false);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "over");
    assert_eq!(ask_state(&w, ask.id), AskState::Superseded);
    let late = reply(&mut w, ask.id, "1").unwrap_err();
    assert!(format!("{late:#}").contains("no longer waits"), "{late:#}");
}

#[test]
fn one_error_of_several_tasks_is_one_question_and_tomorrow_asks_again() {
    let mut w = world();
    for slug in ["sand", "clay", "silt"] {
        error_for(&mut w, slug);
    }
    run_tick(&mut w);
    errors_since(&w, 3700);
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    assert_eq!(ask.task, None, "about the stage");
    assert!(ask.question.starts_with("headwork has met"));
    reply(&mut w, ask.id, "Ask me again tomorrow").unwrap();
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "not today");
    sql_for(
        &w,
        "UPDATE asks SET answered_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-25 hours')",
    );
    run_tick(&mut w);
    assert_ne!(only_ask(&w).0.id, ask.id, "asked again");
}

#[test]
fn a_question_goes_away_when_the_task_comes_back_and_a_late_answer_does_nothing() {
    let mut w = world();
    let task = ended_task(&mut w, "sand");
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    w.store
        .transition(task.id, &Trigger::SessionAlive, Actor::Hook)
        .unwrap();
    let late = reply(&mut w, ask.id, "Close it").unwrap_err();
    assert!(format!("{late:#}").contains("is over"), "{late:#}");
    assert_eq!(state(&w, &task), TaskState::Working, "not closed");
    assert_eq!(ask_state(&w, ask.id), AskState::Superseded);
}

#[test]
fn a_worker_cannot_answer() {
    let mut w = world();
    ended_task(&mut w, "sand");
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    let env = env_as!(w, Actor::Worker);
    answer(&mut w.store, &env, ask.id, "1").unwrap_err();
    assert_eq!(ask_state(&w, ask.id), AskState::Pending);
}

#[test]
fn nothing_is_asked_while_the_machine_parks() {
    let mut w = world();
    ended_task(&mut w, "sand");
    w.store
        .set_machine_mode(MachineMode::Parked, Actor::User)
        .unwrap();
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "the park owns every task");
}

#[test]
fn the_newest_idle_desk_gets_one_line() {
    let mut w = world();
    desk(&mut w, "desk-old", IDLE);
    let newest = desk(&mut w, "desk-new", IDLE);
    sql_for(
        &w,
        "UPDATE sessions SET started_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-900 seconds') WHERE id = 'desk-old'",
    );
    ended_task(&mut w, "sand");
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    assert!(ask.desk_told && ask.notified, "{ask:?}");
    let lines = typed(&w);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(newest.as_str()), "{lines:?}");
    run_tick(&mut w);
    assert_eq!(typed(&w).len(), 1, "once");
}

#[test]
fn a_desk_with_a_draft_or_a_running_turn_gets_nothing_until_it_rests() {
    for screen in [DRAFT, TURN] {
        let mut w = world();
        let surface = desk(&mut w, "desk", screen);
        ended_task(&mut w, "sand");
        run_tick(&mut w);
        assert!(typed(&w).is_empty(), "{:?}", typed(&w));
        assert!(!only_ask(&w).0.desk_told);
        w.host.set_screen(&surface, IDLE);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 1, "told once it rests");
    }
}

#[test]
fn a_desk_that_moved_a_moment_ago_gets_nothing() {
    let mut w = world();
    desk(&mut w, "desk", IDLE);
    sql_for(
        &w,
        "UPDATE sessions SET last_event_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = 'desk'",
    );
    ended_task(&mut w, "sand");
    run_tick(&mut w);
    assert!(typed(&w).is_empty(), "{:?}", typed(&w));
}

#[test]
fn a_question_that_reached_nobody_waits_untold_and_is_tried_again() {
    let mut w = world();
    w.host.fail_notify();
    ended_task(&mut w, "sand");
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    assert!(!ask.notified && !ask.desk_told, "{ask:?}");
    let tries = notices(&w);
    run_tick(&mut w);
    assert_eq!(notices(&w), tries + 1, "tried again");
    desk(&mut w, "desk", IDLE);
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    assert!(ask.notified && ask.desk_told, "the desk took it: {ask:?}");
}

#[test]
fn a_question_is_reminded_of_once() {
    let mut w = world();
    ended_task(&mut w, "sand");
    run_tick(&mut w);
    let reminders = |w: &World| {
        w.host
            .calls()
            .iter()
            .filter(|call| call.contains("min for your answer"))
            .count()
    };
    let age = |w: &World, asked: u32, told: u32| {
        sql_for(
            w,
            &format!(
                "UPDATE asks SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{asked} seconds'),
                                 notified_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{told} seconds')"
            ),
        );
    };
    age(&w, 7300, 7290);
    run_tick(&mut w);
    assert_eq!(reminders(&w), 1, "after two hours");
    age(&w, 30_000, 22_000);
    run_tick(&mut w);
    assert_eq!(reminders(&w), 1, "then only the digest");
}

#[test]
fn what_headwork_solved_itself_is_one_digest_line_and_no_push() {
    let mut w = world();
    let task = lost_task(&mut w, "sand");
    interrupted_for(&w, &task, 100);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "reopened");
    assert!(!notified(&w, "demo-sand"), "{:?}", w.host.calls());
    let digest = headwork::ops::digest::digest(&w.store, &w.config).unwrap();
    assert_eq!(
        digest.solved.as_deref(),
        Some("Solved by headwork in the last day: 1 lost session reopened")
    );
}
