use std::path::Path;
use std::time::Duration;

use crate::common;
use crate::support::{
    Recorder, TIMED_OUT, TestClock, host, json_pane, listing, live, plugin, ready, tabs, ws,
};
use headwork_adapters::host::zellij::{Clock, OnlySession, Zellij};
use headwork_adapters::host::{HostError, SurfaceId, Target, TerminalHost, WorkspaceId};

#[test]
fn an_existing_session_is_not_created_again_and_a_new_one_is_made_in_the_folder() {
    let labels = common::tempdir();
    let existing = Recorder::answering(&[&live(&["hw", "other"]).text(), &ready()]);
    let (id, created) = host(&existing, labels.path())
        .ensure_workspace("hw", Path::new("C:/Code"))
        .unwrap();
    assert_eq!((id.as_str(), created), ("hw", false), "found");
    assert!(existing.attached.borrow().is_empty(), "nothing attached");

    let welcome = listing(&[
        plugin(),
        json_pane(0, "bash", None, (0, 1, 50, 48), "Idle"),
        plugin()
            .replace("\"id\":2", "\"id\":4")
            .replace("\"is_floating\":false", "\"is_floating\":true"),
    ]);
    let fresh = Recorder::answering(&["other\n", &ready(), &welcome]);
    let (id, created) = host(&fresh, labels.path())
        .ensure_workspace("my project", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        (id.as_str(), created),
        ("my-project", true),
        "created under a clean name"
    );
    assert!(
        fresh
            .calls()
            .contains(&"-s my-project action close-pane --pane-id plugin_4".to_owned()),
        "the floating welcome plugin that blocks splits is closed"
    );
    assert_eq!(
        fresh.attached.borrow().as_slice(),
        ["my-project in C:/Code"],
        "attached"
    );

    let none = Recorder::answering(&[]).then_failing("No active zellij sessions found.");
    assert!(
        host(&none, labels.path()).workspaces().unwrap().is_empty(),
        "no session is no workspace"
    );
}

#[test]
fn an_exited_session_of_the_same_name_is_deleted_before_a_new_one_is_made() {
    let labels = common::tempdir();
    let old = labels.path().join("hw");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("3.label"), "old").unwrap();
    let recorder = Recorder::answering(&[
        &live(&["other"]).exited(&["hw"]).text(),
        "",
        &ready(),
        &ready(),
    ]);
    let zellij = host(&recorder, labels.path());
    let (id, created) = zellij.ensure_workspace("hw", Path::new("C:/Code")).unwrap();
    assert_eq!((id.as_str(), created), ("hw", true), "created again");
    assert_eq!(
        recorder.calls().get(1).unwrap(),
        "delete-session hw",
        "the exited one is deleted first"
    );
    assert_eq!(recorder.attached.borrow().as_slice(), ["hw in C:/Code"]);
    assert!(!old.join("3.label").exists(), "the old labels are gone");
    let notes = zellij.take_notes();
    assert_eq!(notes.len(), 1, "one note: {notes:?}");
    assert!(notes[0].contains("hw"), "names the session");
    assert!(zellij.take_notes().is_empty(), "drained");
    assert_eq!(
        zellij.take_reset_sessions(),
        ["hw"],
        "the reset is reported by name"
    );
    assert!(zellij.take_reset_sessions().is_empty(), "drained");

    let running = Recorder::answering(&[&live(&["hw"]).text(), &ready()]);
    host(&running, labels.path())
        .ensure_workspace("hw", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(running.calls().len(), 2, "a live session deletes nothing");
}

fn fresh_session(zellij: &Zellij<&Recorder>) {
    zellij
        .ensure_workspace("my project", Path::new("C:/Code"))
        .unwrap();
}

fn created_answers() -> Vec<String> {
    vec!["other\n".to_owned(), ready(), ready()]
}

fn fresh_recorder() -> Recorder {
    let answers = created_answers();
    Recorder::answering(&answers.iter().map(String::as_str).collect::<Vec<_>>())
}

fn touches(recorder: &Recorder) -> Vec<String> {
    recorder
        .calls
        .borrow()
        .iter()
        .filter(|call| call.starts_with("[touch]"))
        .cloned()
        .collect()
}

#[test]
fn a_new_session_is_touched_and_the_event_says_so() {
    let labels = common::tempdir();
    let recorder = fresh_recorder();
    let zellij = host(&recorder, labels.path());
    fresh_session(&zellij);
    assert_eq!(
        touches(&recorder),
        ["[touch] my-project"],
        "one touch after the session was made"
    );
    let events = zellij.take_events();
    assert_eq!(events.len(), 1, "one event");
    assert_eq!(events[0].kind, "host-session-touched", "kind");
    assert_eq!(events[0].text, "my-project", "session");
    assert!(zellij.take_events().is_empty(), "drained");
    assert!(
        labels.path().join("my-project/.entered").is_file(),
        "the touch is recorded"
    );
}

#[test]
fn a_session_created_again_forgets_the_old_marker() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("my-project")).unwrap();
    let marker = labels.path().join("my-project/.entered");
    std::fs::write(&marker, b"").unwrap();
    let recorder = fresh_recorder();
    let zellij = host(&recorder, labels.path());
    fresh_session(&zellij);
    assert!(marker.is_file(), "the new session's own touch wrote it");
    let failing = Recorder {
        touch_error: Some("no pty".to_owned()),
        ..fresh_recorder()
    };
    std::fs::write(&marker, b"").unwrap();
    fresh_session(&host(&failing, labels.path()));
    assert!(
        !marker.exists(),
        "a stale marker does not survive a new session"
    );
}

#[test]
fn a_burst_of_opens_costs_the_one_touch_of_the_new_session() {
    let labels = common::tempdir();
    let recorder = fresh_recorder();
    let zellij = host(&recorder, labels.path());
    fresh_session(&zellij);
    for _ in 0..3 {
        recorder
            .answers
            .borrow_mut()
            .extend([Ok(live(&["my-project"]).text()), Ok(ready())]);
        zellij
            .ensure_workspace("my-project", Path::new("C:/Code"))
            .unwrap();
    }
    std::thread::sleep(Duration::from_millis(1100));
    recorder
        .answers
        .borrow_mut()
        .extend([Ok(live(&["my-project"]).text()), Ok(ready())]);
    zellij
        .ensure_workspace("my-project", Path::new("C:/Code"))
        .unwrap();
    assert_eq!(
        touches(&recorder).len(),
        1,
        "only the new session's own touch"
    );
}

#[test]
fn an_existing_session_with_no_marker_is_touched_once_when_it_is_opened() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[&live(&["my-project"]).text(), &ready()]);
    let zellij = host(&recorder, labels.path());
    let (_, created) = zellij
        .ensure_workspace("my-project", Path::new("C:/Code"))
        .unwrap();
    assert!(!created, "reused");
    assert_eq!(touches(&recorder).len(), 1, "touched though it existed");
    assert!(
        labels.path().join("my-project/.entered").is_file(),
        "the touch is recorded"
    );
}

#[test]
fn an_entered_session_opened_again_is_not_touched() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("my-project")).unwrap();
    std::fs::write(labels.path().join("my-project/.entered"), b"").unwrap();
    let recorder = Recorder::answering(&[&live(&["my-project"]).text(), &ready()]);
    let zellij = host(&recorder, labels.path());
    let (_, created) = zellij
        .ensure_workspace("my-project", Path::new("C:/Code"))
        .unwrap();
    assert!(!created, "reused");
    assert!(
        touches(&recorder).is_empty(),
        "no touch of an entered session"
    );
}

#[test]
fn a_spawn_into_an_entered_session_does_not_touch() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("my-project")).unwrap();
    std::fs::write(labels.path().join("my-project/.entered"), b"").unwrap();
    let recorder = Recorder::answering(&["terminal_3\n"]);
    let zellij = host(&recorder, labels.path());
    zellij
        .spawn(
            &WorkspaceId("my-project".to_owned()),
            Path::new("C:/Code"),
            "task",
            &["claude".to_owned()],
            &Target::Tab,
        )
        .unwrap();
    assert!(
        touches(&recorder).is_empty(),
        "no touch of an entered session"
    );
    assert!(zellij.take_events().is_empty(), "no event");
}

#[test]
fn a_spawn_touches_its_session_and_a_failed_touch_does_not_fail_it() {
    let labels = common::tempdir();
    let ok = Recorder {
        touch_error: Some("no pty".to_owned()),
        ..Recorder::answering(&["terminal_3\n"])
    };
    let zellij = host(&ok, labels.path());
    let pane = zellij
        .spawn(
            &WorkspaceId("my-project".to_owned()),
            Path::new("C:/Code"),
            "task",
            &["claude".to_owned()],
            &Target::Tab,
        )
        .unwrap();
    assert_eq!(
        pane.surface.as_str(),
        "my-project:3",
        "the spawn went through"
    );
    assert_eq!(touches(&ok).len(), 1, "touched after the spawn");
    let events = zellij.take_events();
    assert_eq!(events[0].kind, "host-touch-failed", "kind");
    assert!(events[0].text.contains("no pty"), "the error: {events:?}");
    assert!(
        !labels.path().join("my-project/.entered").exists(),
        "a failed touch leaves no marker"
    );
}

#[test]
fn the_tick_touches_a_live_session_with_no_client_once() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("old-task")).unwrap();
    std::fs::create_dir_all(labels.path().join("gone-task")).unwrap();
    let recorder = Recorder::answering(&[&live(&["old-task", "other"]).text()]);
    let zellij = host(&recorder, labels.path());
    zellij.touch_untouched().unwrap();
    assert_eq!(
        touches(&recorder),
        ["[touch] old-task"],
        "only the live session headwork has a folder for"
    );
    assert_eq!(
        zellij.take_events()[0].kind,
        "host-session-touched",
        "event"
    );
    assert!(
        labels.path().join("old-task/.entered").is_file(),
        "the touch is recorded"
    );
}

#[test]
fn a_session_the_tick_already_touched_is_not_touched_again() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("old-task")).unwrap();
    std::fs::write(labels.path().join("old-task/.entered"), b"").unwrap();
    let recorder = Recorder::answering(&[&live(&["old-task"]).text()]);
    host(&recorder, labels.path()).touch_untouched().unwrap();
    assert!(touches(&recorder).is_empty(), "no second touch");
}

#[test]
fn a_session_with_a_client_is_left_for_a_later_touch() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("busy")).unwrap();
    let recorder = Recorder::answering(&[&live(&["busy"]).text(), "1 | Zellij | 80x24\n"]);
    let zellij = host(&recorder, labels.path());
    zellij.touch_untouched().unwrap();
    assert!(
        touches(&recorder).is_empty(),
        "no second client beside the user's"
    );
    assert!(zellij.take_events().is_empty(), "no event");
}

#[test]
fn a_session_headwork_never_closed_and_zellij_no_longer_lists_is_deleted() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("task-a")).unwrap();
    let surface = SurfaceId("task-a:1".to_owned());
    let gone = Recorder::answering(&["other\n"]);
    assert!(host(&gone, labels.path()).session_deleted(&surface), "gone");
    let alive = Recorder::answering(&[&live(&["task-a"]).text()]);
    assert!(
        !host(&alive, labels.path()).session_deleted(&surface),
        "alive"
    );
    let exited = Recorder::answering(&[&live(&[]).exited(&["task-a"]).text()]);
    assert!(
        !host(&exited, labels.path()).session_deleted(&surface),
        "exited can be resurrected"
    );
    let closed = Recorder::answering(&["other\n"]);
    assert!(
        !host(&closed, labels.path()).session_deleted(&SurfaceId("task-b:1".to_owned())),
        "headwork closed it: no folder"
    );
}

#[test]
fn a_session_that_ended_while_its_panes_were_listed_has_no_surfaces() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&["not json", &live(&["other"]).text()]);
    let zellij = host(&recorder, labels.path());
    assert!(
        zellij.surfaces(&ws()).unwrap().is_empty(),
        "a session that ended lists no surfaces"
    );
    assert_eq!(
        recorder.calls(),
        [
            "-s hw action list-panes --json --all",
            "list-sessions -n",
            "list-sessions -n"
        ],
        "calls"
    );
}

fn client_lookups(recorder: &Recorder) -> usize {
    recorder
        .calls()
        .iter()
        .filter(|call| call.contains("list-clients"))
        .count()
}

#[test]
fn a_session_with_a_client_is_not_looked_at_again_on_the_next_pass() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("busy")).unwrap();
    let recorder = Recorder::answering(&[
        &live(&["busy"]).text(),
        "1 | Zellij | 80x24\n",
        &live(&["busy"]).text(),
    ]);
    let zellij = host(&recorder, labels.path());
    zellij.touch_untouched().unwrap();
    zellij.touch_untouched().unwrap();
    assert_eq!(
        client_lookups(&recorder),
        1,
        "one client lookup over two passes"
    );
    assert!(touches(&recorder).is_empty(), "no touch");
}

#[test]
fn a_session_whose_touch_failed_is_not_touched_again_on_the_next_pass() {
    let labels = common::tempdir();
    std::fs::create_dir_all(labels.path().join("stuck")).unwrap();
    let recorder = Recorder {
        touch_error: Some("no pty".to_owned()),
        ..Recorder::answering(&[&live(&["stuck"]).text(), "", &live(&["stuck"]).text()])
    };
    let zellij = host(&recorder, labels.path());
    zellij.touch_untouched().unwrap();
    zellij.touch_untouched().unwrap();
    assert_eq!(touches(&recorder).len(), 1, "one touch over two passes");
    assert_eq!(
        client_lookups(&recorder),
        1,
        "one client lookup over two passes"
    );
}

#[test]
fn a_host_kept_to_one_session_ends_it_live_or_exited_and_no_other() {
    let own = "hw-eval-demo";
    let live_list = live(&["headwork-all", own]).text();
    let exited_list = format!(
        "headwork-all [Created 1h ago]\n{own} [Created 1h ago] (EXITED - attach to resurrect)\n"
    );
    for (listed, what) in [(live_list, "live"), (exited_list, "exited")] {
        let labels = common::tempdir();
        let gone = live(&["headwork-all"]).text();
        let recorder = Recorder::answering(&[&listed, "", "", &gone]);
        let host = Zellij::new(
            OnlySession::new(&recorder, own.to_owned()),
            labels.path().to_path_buf(),
        )
        .with_own_session(own.to_owned());
        assert!(
            !host.end_own_session().unwrap(),
            "{what}: there was one to end"
        );
        assert!(host.end_own_session().unwrap(), "{what}: it is gone");
        assert_eq!(
            recorder.calls(),
            [
                "list-sessions -n",
                "kill-session hw-eval-demo",
                "delete-session hw-eval-demo",
                "list-sessions -n",
            ],
            "{what}"
        );
    }
}

#[test]
fn a_host_with_shared_sessions_has_no_own_session_to_end() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[&live(&["headwork-all"]).text()]);
    assert!(host(&recorder, labels.path()).end_own_session().unwrap());
    assert_eq!(recorder.calls(), Vec::<String>::new());
}

#[test]
fn a_host_kept_to_one_session_sees_and_reaches_no_other() {
    let labels = common::tempdir();
    let own = "hw-eval-demo";
    let recorder = Recorder::answering(&[
        &live(&["headwork-all", own]).text(),
        &tabs(&[(4, 0, "app/thing"), (5, 1, "desk")]),
        &live(&["headwork-all", own]).text(),
    ]);
    let host = Zellij::new(
        OnlySession::new(&recorder, own.to_owned()),
        labels.path().to_path_buf(),
    )
    .with_own_session(own.to_owned());
    let seen: Vec<String> = host
        .workspaces()
        .unwrap()
        .into_iter()
        .map(|workspace| format!("{} {}", workspace.id.as_str(), workspace.title))
        .collect();
    assert_eq!(
        seen,
        [
            "hw-eval-demo hw-eval-demo",
            "hw-eval-demo#4 thing",
            "hw-eval-demo#5 desk"
        ],
        "the user's session is not listed, and a tab is titled without its project"
    );
    let before = recorder.calls().len();
    let theirs = SurfaceId("headwork-all:3".to_owned());
    assert!(host.read_screen(&theirs, 5).is_err(), "not read");
    assert!(host.close_surface(&theirs).is_err(), "not closed");
    assert!(
        recorder
            .calls()
            .iter()
            .skip(before)
            .all(|call| !call.contains("headwork-all")),
        "no command named it: {:?}",
        recorder.calls()
    );
}

/// The answers of a session or tab listed with `panes` for the whole of the 5 s look.
fn listed_for_the_whole_look(panes: &str) -> Vec<String> {
    vec![panes.to_owned(); 26]
}

fn answering(answers: &[String]) -> Recorder {
    Recorder::answering(&answers.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn a_live_session_with_no_terminal_is_ended_and_made_again() {
    let labels = common::tempdir();
    let old = labels.path().join("hw");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("3.label"), "old").unwrap();
    let mut answers = vec![live(&["hw"]).text()];
    answers.extend(listed_for_the_whole_look(&listing(&[plugin()])));
    answers.extend([String::new(), String::new(), ready(), ready()]);
    let recorder = answering(&answers);
    let zellij = host(&recorder, labels.path());
    let (id, created) = zellij.ensure_workspace("hw", Path::new("C:/Code")).unwrap();
    assert_eq!((id.as_str(), created), ("hw", true), "made again");
    assert_eq!(recorder.asked("kill-session hw"), 1, "ended");
    assert_eq!(recorder.asked("delete-session hw"), 1, "and deleted");
    assert_eq!(recorder.attached.borrow().as_slice(), ["hw in C:/Code"]);
    assert!(!old.join("3.label").exists(), "the old labels are gone");
    let notes = zellij.take_notes();
    assert_eq!(notes.len(), 1, "one note: {notes:?}");
    assert!(notes[0].contains("no terminal"), "says why: {notes:?}");
    assert_eq!(zellij.take_reset_sessions(), ["hw"], "numbers start over");
}

#[test]
fn an_elevated_process_ends_no_session_it_could_not_make_again() {
    let labels = common::tempdir();
    let mut answers = vec![live(&["hw"]).text()];
    answers.extend(listed_for_the_whole_look(&listing(&[plugin()])));
    let recorder = Recorder {
        would_hide: true,
        ..answering(&answers)
    };
    let zellij = host(&recorder, labels.path());
    let refused = zellij.ensure_workspace("hw", Path::new("C:/Code"));
    assert!(
        matches!(refused, Err(HostError::Elevated { .. })),
        "{refused:?}"
    );
    assert_eq!(recorder.asked("kill-session"), 0, "nothing ended");
    assert_eq!(recorder.asked("delete-session"), 0, "nothing deleted");
    assert!(zellij.take_reset_sessions().is_empty(), "nothing forgotten");
}

#[test]
fn a_terminal_that_appears_during_the_look_keeps_the_session() {
    let labels = common::tempdir();
    let empty = listing(&[plugin()]);
    let recorder = Recorder::answering(&[&live(&["hw"]).text(), &empty, &empty, &ready()]);
    let (_, created) = host(&recorder, labels.path())
        .ensure_workspace("hw", Path::new("C:/Code"))
        .unwrap();
    assert!(!created, "reused");
    assert_eq!(recorder.asked("list-panes"), 3, "looked until it was there");
    assert_eq!(recorder.asked("kill-session"), 0, "nothing ended");
}

#[test]
fn a_listing_that_fails_or_is_late_ends_nothing() {
    let labels = common::tempdir();
    for failure in ["no such luck", TIMED_OUT] {
        let recorder = Recorder::answering(&[&live(&["hw"]).text()]).then_failing(failure);
        let zellij = host(&recorder, labels.path());
        let (_, created) = zellij.ensure_workspace("hw", Path::new("C:/Code")).unwrap();
        assert!(!created, "reused as before: {failure}");
        assert_eq!(
            recorder.calls().len(),
            2,
            "{failure}: {:?}",
            recorder.calls()
        );
        assert!(recorder.attached.borrow().is_empty(), "nothing made");
        assert!(zellij.take_reset_sessions().is_empty(), "nothing forgotten");
    }
}

#[test]
fn a_session_with_a_terminal_is_reused_after_one_listing() {
    let labels = common::tempdir();
    let recorder = Recorder::answering(&[&live(&["hw"]).text(), &ready()]);
    let clock = TestClock::default();
    let (_, created) = host(&recorder, labels.path())
        .with_clock(Box::new(clock.clone()))
        .ensure_workspace("hw", Path::new("C:/Code"))
        .unwrap();
    assert!(!created, "reused");
    assert_eq!(recorder.calls().len(), 2, "one extra call");
    assert_eq!(clock.now(), Duration::ZERO, "no waiting");
}
