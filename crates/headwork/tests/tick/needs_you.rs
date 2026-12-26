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
    for _ in 0..3 {
        overdue_tick(w);
    }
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

/// Hides the task's host session, as one an administrator console holds.
fn hide_session(w: &World, task: &Task) {
    let workspace = newest_session(w, task).host_workspace.unwrap();
    w.host.hide(
        &WorkspaceId(workspace.clone()),
        UnreachableSession {
            listed: "0123456789ab".to_owned(),
            cached_name: Some(workspace),
            shares_name: false,
            command: "zellij delete-session --force 0123456789ab".to_owned(),
        },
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
fn a_start_that_failed_every_try_asks_once_and_close_closes_the_task() {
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
    for _ in 0..3 {
        overdue_tick(&mut w);
    }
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
    hide_session(&w, &task);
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
        end_children(&mut w);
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
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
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

/// A task that reported `done` and whose session then ended by itself.
fn done_and_ended(w: &mut World) -> Task {
    let (task, session) = working(w, "sand");
    reported(w, &task, &session);
    end_by_itself(w, &task, &session);
    task
}

fn end_children(w: &mut World) {
    for child in &mut w.children {
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

fn end_by_itself(w: &mut World, task: &Task, session: &str) {
    w.store
        .set_session_state(session, SessionState::Ended, Actor::Hook)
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
    interrupted_for(w, task, 100);
}

fn running_job(w: &mut World, task: &Task, session: &str) {
    let child = sleeper();
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(session),
                project: "demo",
                label: "train",
                park_policy: ParkPolicy::Rerun,
                argv: &argv,
                cwd: ".",
                pid: Some(child.id()),
                identity: headwork_adapters::proc::identify(child.id()).as_ref(),
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    w.children.push(child);
}

#[test]
fn a_finished_task_whose_close_is_refused_stays_put_and_the_user_decides() {
    let mut w = world_extra(false, LEADS);
    let task = done_and_ended(&mut w);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "nothing moved");
    assert_eq!(count(&w, "close-refused"), 0, "refused before it began");
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "close-refused");
    assert_eq!(
        ask.options,
        ["Close it (Recommended)", "Reopen it", "Leave it"]
    );
    reply(&mut w, ask.id, "2").unwrap();
    assert_eq!(state(&w, &task), TaskState::Spawning, "reopened");
}

#[test]
fn a_finished_task_waits_for_its_running_job_or_part_without_a_question() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    reported(&w, &task, &session);
    running_job(&mut w, &task, &session);
    end_by_itself(&mut w, &task, &session);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "the job's end lets it close");
    assert_eq!(state(&w, &task), TaskState::Interrupted);

    let mut w = world_extra(false, LEADS);
    let (lead, session) = working(&mut w, "plan");
    working_part(&mut w, &lead, "part");
    reported(&w, &lead, &session);
    end_by_itself(&mut w, &lead, &session);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "the part's end lets it close");
}

#[test]
fn a_standing_task_or_one_with_an_open_pull_request_is_asked_about_as_ended() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    reported(&w, &task, &session);
    sql_for(
        &w,
        &format!("UPDATE tasks SET keep = 1 WHERE id = {}", task.id.0),
    );
    end_by_itself(&mut w, &task, &session);
    run_tick(&mut w);
    assert_eq!(only_ask(&w).1, "ended", "a standing session never closes");

    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Open));
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::InReview);
    reported(&w, &task, &session);
    end_by_itself(&mut w, &task, &session);
    run_tick(&mut w);
    assert_eq!(only_ask(&w).1, "ended", "its pull request is open");
}

#[test]
fn a_failed_look_at_a_finished_task_is_an_error_and_no_question() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    reported(&w, &task, &session);
    end_by_itself(&mut w, &task, &session);
    end_children(&mut w);
    w.git.set_lookups_down(true);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "GitHub is down");
    assert!(
        tick_error_keys(&w)
            .iter()
            .any(|key| *key == format!("tick-error:auto-resumes:{}", task.id.0)),
        "{:?}",
        tick_error_keys(&w)
    );
    w.git.set_lookups_down(false);
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed once it is up");
    assert_eq!(count(&w, "ask-opened"), 0, "never asked");
}

#[test]
fn a_reviewer_part_is_neither_asked_about_nor_closed() {
    let mut w = world();
    let task = ended_task(&mut w, "sand");
    let session = newest_session(&w, &task).id;
    reported(&w, &task, &session);
    let (lead, _) = working(&mut w, "plan");
    let review = w
        .store
        .request_review(
            lead.id,
            "code",
            headwork_core::review::Level::Standard,
            "",
            Actor::Hook,
        )
        .unwrap();
    sql_for(
        &w,
        &format!(
            "UPDATE reviews SET part_id = {}, state = 'running' WHERE id = {}",
            task.id.0, review.id
        ),
    );
    w.host.set_unrunnable(true);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "its review handles it");
    assert_eq!(state(&w, &task), TaskState::Interrupted, "not closed");
}

#[test]
fn a_live_finished_task_is_asked_about_only_after_the_idle_hour_and_in_one_voice() {
    for merged in [true, false] {
        let mut w = world_extra(false, LEADS);
        let (task, session) = working(&mut w, "sand");
        if merged {
            w.git.set("sand", pr(PrState::Merged));
            run_tick(&mut w);
        }
        reported(&w, &task, &session);
        w.limits.merged_grace = 0;
        run_tick(&mut w);
        assert!(
            asks(&w).is_empty(),
            "merged: {merged}: its session may still ask"
        );
        w.limits.merged_idle = 0;
        let before = w.host.calls().len();
        run_tick(&mut w);
        assert_eq!(only_ask(&w).1, "close-refused", "merged: {merged}");
        let pushed: Vec<String> = w.host.calls()[before..]
            .iter()
            .filter(|call| call.starts_with("notify") && call.contains("is still open"))
            .cloned()
            .collect();
        assert!(pushed.is_empty(), "the question replaces it: {pushed:?}");
    }
}

#[test]
fn another_open_question_of_the_task_holds_headworks_own_back() {
    let mut w = world();
    let task = ended_task(&mut w, "sand");
    let other = w
        .store
        .open_topic_ask(
            task.id,
            "worktree",
            "Keep it?",
            &[KEEP_WORKTREE.to_owned(), DELETE_WORKTREE.to_owned()],
            Actor::Tick,
        )
        .unwrap();
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "one at a time");
    w.store
        .answer_ask(other, KEEP_WORKTREE, Actor::User)
        .unwrap();
    run_tick(&mut w);
    assert_eq!(only_ask(&w).1, "ended");
}

#[test]
fn a_question_outlives_a_pass_that_could_not_look_at_its_task() {
    let mut w = world();
    let task = done_and_ended_lead(&mut w);
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    w.git.set_lookups_down(true);
    run_tick(&mut w);
    assert_eq!(only_ask(&w).0.id, ask.id, "kept");
    w.git.set_lookups_down(false);
    run_tick(&mut w);
    assert_eq!(only_ask(&w).0.id, ask.id, "the same one");
    assert_eq!(state(&w, &task), TaskState::Interrupted);
}

fn done_and_ended_lead(w: &mut World) -> Task {
    w.shape = TaskShape::Lead;
    done_and_ended(w)
}

#[test]
fn a_close_that_stays_pending_asks_after_an_hour_and_a_failed_answer_keeps_the_question() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let lock = headwork::ops::close::close_lock_path(w.home.root(), task.id);
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let held = std::fs::File::create(&lock).unwrap();
    held.lock().unwrap();
    closing_for(&w, &task, 700);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "no process: not after ten minutes");
    closing_for(&w, &task, 3700);
    run_tick(&mut w);
    let (ask, reason) = only_ask(&w);
    assert_eq!(reason, "close-stuck");
    reply(&mut w, ask.id, "1").unwrap_err();
    assert_eq!(ask_state(&w, ask.id), AskState::Pending, "it waits again");
    assert_eq!(state(&w, &task), TaskState::Closing);
    drop(held);
    reply(&mut w, ask.id, "1").unwrap();
    assert_eq!(state(&w, &task), TaskState::Closed, "closed once it could");
}

#[test]
fn a_reminder_that_reached_nobody_is_tried_again_and_a_fast_pass_sends_none() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    open_ask(&mut w, &task, &session);
    sql_for(
        &w,
        "UPDATE asks SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-7300 seconds')",
    );
    let tries = |w: &World| {
        w.host
            .calls()
            .iter()
            .filter(|call| call.contains("min for your answer"))
            .count()
    };
    run_pass(&mut w, Pass::Fast, &mut TickCache::default());
    assert_eq!(tries(&w), 0, "full passes only");
    w.host.fail_notify();
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(tries(&w), 2, "tried again");
    assert_eq!(
        w.store.overdue_asks(7200).unwrap()[0].since_notified_s,
        None,
        "nobody was told"
    );
}

#[test]
fn a_desk_line_whose_enter_failed_is_not_typed_twice_and_a_refused_one_is_tried_again() {
    let mut w = world();
    let surface = desk(&mut w, "desk", IDLE);
    w.host.fail_texts(&surface);
    ended_task(&mut w, "sand");
    run_tick(&mut w);
    assert!(!only_ask(&w).0.desk_told, "the host refused the text");
    w.host.heal_texts(&surface);
    w.host.fail_keys(&surface);
    run_tick(&mut w);
    let told = typed(&w).len();
    assert!(only_ask(&w).0.desk_told, "typed");
    run_tick(&mut w);
    assert_eq!(typed(&w).len(), told, "never typed twice");
}

#[test]
fn a_desk_that_asks_or_waits_gets_nothing() {
    for marked in [true, false] {
        let mut w = world();
        desk(&mut w, "desk", IDLE);
        if marked {
            w.store
                .set_session_waiting("desk", true, Actor::Hook)
                .unwrap();
        } else {
            w.store
                .open_ask(
                    &headwork_store::NewAsk {
                        task_id: None,
                        session_id: Some("desk".to_owned()),
                        kind: headwork_core::AskKind::Question,
                        question: "Which one?".to_owned(),
                        options: vec!["A".to_owned(), "B".to_owned()],
                        header: None,
                    },
                    Actor::Hook,
                )
                .unwrap();
        }
        ended_task(&mut w, "sand");
        sql_for(
            &w,
            "UPDATE sessions SET last_event_at = NULL WHERE id = 'desk'",
        );
        run_tick(&mut w);
        assert!(typed(&w).is_empty(), "marked: {marked}");
    }
}

#[test]
fn an_outage_stays_one_question_while_its_tasks_recover_one_by_one() {
    let mut w = world();
    let tasks: Vec<Task> = ["sand", "clay", "silt"]
        .into_iter()
        .map(|slug| error_for(&mut w, slug))
        .collect();
    run_tick(&mut w);
    errors_since(&w, 3700);
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    let forget = |w: &World, task: &Task| {
        sql_for(
            w,
            &format!("UPDATE tasks SET state = 'parked' WHERE id = {}", task.id.0),
        );
    };
    forget(&w, &tasks[0]);
    run_tick(&mut w);
    assert_eq!(only_ask(&w).0.id, ask.id, "the first recovered");
    reply(&mut w, ask.id, "1").unwrap();
    forget(&w, &tasks[1]);
    run_tick(&mut w);
    assert!(
        asks(&w).is_empty(),
        "leave it is final for the whole outage"
    );
}

#[test]
fn a_job_that_came_back_is_silent_and_one_that_did_not_is_told() {
    for (cwd_gone, told_times) in [(false, 0), (true, 1)] {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        let job = lost_candidate(&mut w, &task, &session, "killed", true);
        if cwd_gone {
            sql_for(
                &w,
                &format!("UPDATE jobs SET cwd = 'S:/no/such/folder' WHERE id = {job}"),
            );
        }
        w.store
            .append_event(
                Actor::Tick,
                None,
                None,
                "machine-loss",
                &serde_json::json!({}),
            )
            .unwrap();
        run_tick(&mut w);
        assert_eq!(count(&w, "job-lost-restart"), 1, "tried");
        assert_eq!(
            told(&w, "could not bring job"),
            told_times,
            "{:?}",
            w.host.calls()
        );
    }
}

#[test]
fn the_solved_line_counts_each_kind_and_makes_no_digest_alone() {
    let mut w = world();
    let event = |w: &World, kind: &str, data: serde_json::Value| {
        w.store
            .append_event(Actor::Tick, None, None, kind, &data)
            .unwrap();
    };
    event(
        &w,
        "auto-resume",
        serde_json::json!({ "outcome": "failed" }),
    );
    for _ in 0..2 {
        event(&w, "launch-retry", serde_json::json!({}));
    }
    for _ in 0..3 {
        event(
            &w,
            "finding",
            serde_json::json!({ "rule": "merged-grace", "detail": {} }),
        );
    }
    event(
        &w,
        "job-lost-restart",
        serde_json::json!({ "outcome": "started again as process 7" }),
    );
    event(
        &w,
        "job-lost-restart",
        serde_json::json!({ "outcome": "could not start again: gone" }),
    );
    let digest = headwork::ops::digest::digest(&w.store, &w.config).unwrap();
    assert_eq!(
        digest.solved.as_deref(),
        Some(
            "Solved by headwork in the last day: 2 starts tried again, 3 merged tasks closed, 1 lost job restarted"
        )
    );
    assert!(digest.is_empty(), "nothing waits on the user");
    run_tick(&mut w);
    assert!(!notified(&w, "Solved by headwork"), "no push of its own");
}

#[test]
fn control_shows_the_question_its_options_and_how_to_answer() {
    let mut w = world();
    ended_task(&mut w, "sand");
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    let text = headwork::ops::entry::status(&mut w.store, &w.config)
        .unwrap()
        .render();
    assert!(
        text.contains("- The session of demo-sand ended")
            && text.contains("1 Reopen it (Recommended), 2 Close it, 3 Leave it")
            && text.contains(&format!("headwork answer {} <number>", ask.id.0)),
        "{text}"
    );
    let done = reply(&mut w, ask.id, "1").unwrap();
    assert_eq!(done.did.as_deref(), Some("demo-sand runs in a new session"));
}

#[test]
fn a_finished_task_waits_for_its_open_review_without_a_question_or_an_error() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store
        .request_review(
            task.id,
            "code",
            headwork_core::review::Level::Standard,
            "",
            Actor::Hook,
        )
        .unwrap();
    reported(&w, &task, &session);
    end_by_itself(&mut w, &task, &session);
    run_tick(&mut w);
    assert!(asks(&w).is_empty(), "{:?}", asks(&w));
    assert!(tick_error_keys(&w).is_empty(), "{:?}", tick_error_keys(&w));
    assert_eq!(state(&w, &task), TaskState::Interrupted);
}

#[test]
fn a_task_with_a_question_of_headworks_own_gets_no_second_one_for_an_error() {
    let mut w = world_extra(false, LEADS);
    let (task, session) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    reported(&w, &task, &session);
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    run_tick(&mut w);
    let (ask, _) = only_ask(&w);
    w.limits.merged_grace = u64::MAX;
    w.git.set_lookups_down(true);
    run_tick(&mut w);
    errors_since(&w, 3700);
    run_tick(&mut w);
    assert!(!tick_error_keys(&w).is_empty(), "the error stands");
    assert_eq!(only_ask(&w).0.id, ask.id, "the first question stays alone");
}

#[test]
fn errors_of_several_places_without_a_task_are_one_question_for_good() {
    let mut w = world();
    w.config.machine.zellij_sidebar = true;
    for slug in ["sand", "clay", "silt"] {
        let (task, session) = working(&mut w, slug);
        sql_for(
            &w,
            &format!("UPDATE sessions SET conversation_id = X'00' WHERE id = '{session}'"),
        );
        let surface = surface(&w, &task);
        let place = surface.as_str();
        let host_session = place.rsplit_once(':').map_or(place, |it| it.0);
        w.host.set_clients(host_session, &[7]);
    }
    run_tick(&mut w);
    let failing = tick_error_keys(&w)
        .iter()
        .filter(|key| key.starts_with("tick-error:sidebar:"))
        .count();
    assert!(failing > 1, "{:?}", tick_error_keys(&w));
    errors_since(&w, 3700);
    for _ in 0..3 {
        run_tick(&mut w);
    }
    let asked = events_named(&w, "ask-opened")
        .iter()
        .filter(|event| {
            event.data["question"]
                .as_str()
                .unwrap()
                .contains(": sidebar, for ")
        })
        .count();
    assert_eq!(asked, 1, "one for the stage");
    let all = events_named(&w, "ask-opened");
    let places = all.iter().filter(|event| event.task_id.is_none()).count();
    assert_eq!(places, 1, "and none for a single place later: {all:?}");
}
