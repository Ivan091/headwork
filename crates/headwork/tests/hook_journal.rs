//! The hook failure journal: the hook side (error, timeout, panic, slow), the deadline constants against
//! `plugin/hooks/hooks.json`, and the tick's ingest into events.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error, and one test panics on purpose"
)]

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use headwork::home::Home;
use headwork::ops::hook::{HookEvent, HookReply};
use headwork::ops::hook_journal::{
    self, Call, EVENT_HOOK_CAPPED, EVENT_HOOK_FAILED, EVENT_HOOK_SLOW, INGEST_CAP, INGESTING_FILE,
    JOURNAL_FILE, Limits, Unanswered,
};
use serde_json::{Value, json};

const ALL: [(HookEvent, &str); 8] = [
    (HookEvent::SessionStart, "SessionStart"),
    (HookEvent::SessionRules, "SessionStart"),
    (HookEvent::SessionContext, "SessionStart"),
    (HookEvent::UserPromptSubmit, "UserPromptSubmit"),
    (HookEvent::PreToolUse, "PreToolUse"),
    (HookEvent::PostToolUse, "PostToolUse"),
    (HookEvent::Stop, "Stop"),
    (HookEvent::SessionEnd, "SessionEnd"),
];

fn lines(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(root.join(JOURNAL_FILE))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn call(root: &Path, event: HookEvent) -> Arc<Call> {
    Arc::new(Call::new(root.to_path_buf(), event, "s1"))
}

const fn short(deadline_ms: u64, slow_ms: u64) -> Limits {
    Limits {
        deadline: Duration::from_millis(deadline_ms),
        slow_after: Duration::from_millis(slow_ms),
    }
}

#[test]
fn each_deadline_is_below_its_events_plugin_timeout() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin/hooks/hooks.json"),
    )
    .unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    for (event, name) in ALL {
        let timeout = json["hooks"][name][0]["hooks"][0]["timeout"]
            .as_u64()
            .unwrap();
        assert_eq!(
            hook_journal::plugin_timeout_s(event),
            timeout,
            "{name} plugin timeout"
        );
        assert!(hook_journal::deadline_s(event) < timeout, "{name} deadline");
    }
}

#[test]
fn a_hook_whose_answer_errors_journals_an_error_and_exits_1() {
    let dir = common::tempdir();
    let root = dir.path().join("home");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("config.toml"), "this is = not [valid").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(["hook", "pre-tool-use"])
        .env(headwork::home::HOME_VAR, &root)
        .env("HEADWORK_SESSION", "s1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        child.stdin.as_mut().unwrap(),
        br#"{"tool_name":"Bash","session_id":"c1"}"#,
    )
    .unwrap();
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(1), "exit code");
    let journal = lines(&root);
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0]["kind"], "error");
    assert_eq!(journal[0]["event"], "PreToolUse");
    assert_eq!(journal[0]["session"], "s1");
    assert_eq!(journal[0]["tool"], "Bash");
    assert!(journal[0]["version"].as_str().is_some());
    assert!(journal[0]["commit"].as_str().is_some());
}

#[test]
fn an_answer_past_the_deadline_journals_a_timeout() {
    let dir = common::tempdir();
    let call = call(dir.path(), HookEvent::Stop);
    let result = hook_journal::guard(&call, short(50, 25), |_| {
        std::thread::sleep(Duration::from_millis(600));
        Ok(HookReply::default())
    });
    let said = result
        .err()
        .map(|error| format!("{error:#}"))
        .unwrap_or_default();
    assert!(
        said.starts_with(headwork_core::hook_event::TIMED_OUT),
        "{said}"
    );
    let journal = lines(dir.path());
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0]["kind"], "timeout");
}

#[test]
fn only_a_tool_call_the_guard_did_not_answer_in_time_is_refused() {
    let dir = common::tempdir();
    let late = |event| {
        hook_journal::guard(&call(dir.path(), event), short(20, 10), |_| {
            std::thread::sleep(Duration::from_millis(300));
            Ok(HookReply::default())
        })
        .unwrap_err()
    };
    for (event, name) in ALL {
        let error = late(event);
        let refused = event == HookEvent::PreToolUse;
        assert!(matches!(error, Unanswered::Timeout(_)), "{name}: {error}");
        assert_eq!(
            error.exit(event, false),
            if refused { 2 } else { 1 },
            "{name}"
        );
        assert_eq!(
            error
                .told(event)
                .contains("the guard did not answer, run it again"),
            refused,
            "{name}"
        );
    }
    let failed = Unanswered::Error(anyhow::anyhow!("a config key"));
    let panicked = Unanswered::Panic("boom".to_owned());
    for error in [failed, panicked] {
        assert_eq!(error.exit(HookEvent::PreToolUse, false), 1, "{error}");
        assert_eq!(
            error.exit(HookEvent::PreToolUse, true),
            2,
            "{error}: an eval home"
        );
        assert_eq!(
            error.exit(HookEvent::Stop, true),
            1,
            "{error}: no tool call"
        );
        assert!(
            !error.told(HookEvent::PreToolUse).contains("run it again"),
            "{error}"
        );
    }
}

#[test]
fn a_call_already_allowed_goes_on_when_what_follows_is_late() {
    let dir = common::tempdir();
    let reply = hook_journal::guard(
        &call(dir.path(), HookEvent::PreToolUse),
        short(100, 50),
        |call| {
            call.allowed()
                .store(true, std::sync::atomic::Ordering::Release);
            std::thread::sleep(Duration::from_secs(2));
            Ok(HookReply::default())
        },
    )
    .unwrap();
    assert_eq!(reply, HookReply::default(), "the call goes on");
    let journal = lines(dir.path());
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0]["kind"], "slow", "it is still recorded");
}

#[test]
fn the_program_refuses_a_late_tool_call_and_lets_a_late_stop_go() {
    let dir = common::tempdir();
    let started = ["pre-tool-use", "stop"].map(|event| {
        let child = Command::new(env!("CARGO_BIN_EXE_headwork"))
            .args(["hook", event])
            .env(headwork::home::HOME_VAR, dir.path().join(event))
            .env("HEADWORK_SESSION", "s1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        (event, child)
    });
    for ((event, mut child), code) in started.into_iter().zip([2, 1]) {
        let input_never_ends = child.stdin.take();
        let output = child.wait_with_output().unwrap();
        drop(input_never_ends);
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(code), "{event}: {said}");
        assert!(
            said.contains(headwork_core::hook_event::TIMED_OUT),
            "{event}: {said}"
        );
    }
}

#[test]
fn a_panicking_answer_journals_a_panic_with_its_message() {
    let dir = common::tempdir();
    let call = call(dir.path(), HookEvent::Stop);
    let result = hook_journal::guard(&call, short(5000, 5000), |_| -> anyhow::Result<HookReply> {
        panic!("boom here")
    });
    assert!(result.is_err());
    let journal = lines(dir.path());
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert_eq!(journal[0]["kind"], "panic");
    let error = journal[0]["error"].as_str().unwrap();
    assert!(
        error.contains("boom here") && error.contains("hook_journal.rs"),
        "{error}"
    );
}

#[test]
fn a_slow_success_is_journaled_and_a_fast_one_is_not() {
    let dir = common::tempdir();
    let call = call(dir.path(), HookEvent::Stop);
    hook_journal::guard(&call, short(5000, 5000), |_| Ok(HookReply::default())).unwrap();
    assert!(!dir.path().join(JOURNAL_FILE).exists(), "fast");
    let slow = hook_journal::guard(&call, short(5000, 20), |_| {
        std::thread::sleep(Duration::from_millis(80));
        Ok(HookReply::default())
    });
    assert!(slow.is_ok(), "a slow hook still answers");
    assert_eq!(lines(dir.path())[0]["kind"], "slow");
}

#[test]
fn a_long_error_is_cut() {
    let dir = common::tempdir();
    let call = call(dir.path(), HookEvent::Stop);
    drop(hook_journal::guard(&call, short(5000, 5000), |_| {
        Err(anyhow::anyhow!("x".repeat(900)))
    }));
    assert_eq!(lines(dir.path())[0]["error"].as_str().unwrap().len(), 500);
}

fn events(store: &headwork_store::Store, kind: &str) -> Vec<Value> {
    store
        .events_of_kind_after(kind, 0, 1000)
        .unwrap()
        .into_iter()
        .map(|event| event.data)
        .collect()
}

fn line(kind: &str, session: &str) -> String {
    json!({
        "at": "t0", "kind": kind, "event": "Stop", "session": session,
        "error": "e", "elapsed_ms": 1, "version": "dev", "commit": "dev"
    })
    .to_string()
}

#[test]
fn the_ingest_turns_lines_into_events_and_handles_bad_lines_and_a_leftover_file() {
    let dir = common::tempdir();
    let home = Home::at(Some(dir.path().join("home"))).unwrap();
    let store = home.open_store().unwrap();
    let root = home.root();
    std::fs::write(
        root.join(INGESTING_FILE),
        format!("{}\n", line("timeout", "old")),
    )
    .unwrap();
    std::fs::write(
        root.join(JOURNAL_FILE),
        format!(
            "{}\nnot json\n{}\n",
            line("error", "s1"),
            line("slow", "s1")
        ),
    )
    .unwrap();
    let done = hook_journal::ingest(&store, root).unwrap();
    assert_eq!(done.events, 1, "the leftover goes first, alone");
    assert!(!root.join(INGESTING_FILE).exists());
    assert!(
        root.join(JOURNAL_FILE).exists(),
        "the journal waits for the next tick"
    );
    let done = hook_journal::ingest(&store, root).unwrap();
    assert_eq!(done.events, 3);
    assert!(!root.join(JOURNAL_FILE).exists() && !root.join(INGESTING_FILE).exists());
    let failed = events(&store, EVENT_HOOK_FAILED);
    let kinds: Vec<&str> = failed
        .iter()
        .map(|data| data["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["timeout", "error", "unreadable"]);
    assert_eq!(failed[0]["at"], "t0", "the line's time is kept");
    assert_eq!(events(&store, EVENT_HOOK_SLOW).len(), 1);
}

#[test]
fn the_ingest_caps_one_tick_and_counts_the_rest() {
    let dir = common::tempdir();
    let home = Home::at(Some(dir.path().join("home"))).unwrap();
    let store = home.open_store().unwrap();
    let text: String = (0..INGEST_CAP + 7)
        .map(|_| line("error", "s1") + "\n")
        .collect();
    std::fs::write(home.root().join(JOURNAL_FILE), text).unwrap();
    hook_journal::ingest(&store, home.root()).unwrap();
    assert_eq!(events(&store, EVENT_HOOK_FAILED).len(), INGEST_CAP);
    let capped = events(&store, EVENT_HOOK_CAPPED);
    assert_eq!(capped.len(), 1);
    assert_eq!(capped[0]["count"], 7);
}

#[test]
fn a_failed_event_write_keeps_only_the_lines_not_yet_written() {
    let dir = common::tempdir();
    let home = Home::at(Some(dir.path().join("home"))).unwrap();
    let store = home.open_store().unwrap();
    let db = rusqlite::Connection::open(home.store_path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse_third BEFORE INSERT ON events WHEN NEW.session_id = 'bad' BEGIN SELECT RAISE(ABORT, 'refused'); END;",
    )
    .unwrap();
    let text = format!(
        "{}\n{}\n{}\n",
        line("error", "s1"),
        line("error", "bad"),
        line("error", "s2")
    );
    std::fs::write(home.root().join(JOURNAL_FILE), text).unwrap();
    assert!(hook_journal::ingest(&store, home.root()).is_err());
    assert_eq!(events(&store, EVENT_HOOK_FAILED).len(), 1);
    db.execute_batch("DROP TRIGGER refuse_third").unwrap();
    hook_journal::ingest(&store, home.root()).unwrap();
    assert_eq!(events(&store, EVENT_HOOK_FAILED).len(), 3, "no line twice");
}

#[test]
fn a_session_row_that_cannot_be_read_does_not_hold_back_the_lines_after_it() {
    let dir = common::tempdir();
    let home = Home::at(Some(dir.path().join("home"))).unwrap();
    let store = home.open_store().unwrap();
    let root = home.root();
    rusqlite::Connection::open(home.store_path())
        .unwrap()
        .execute(
            "INSERT INTO sessions (id, role, rc_name, runtime, host, state, started_at, conversation_id)
             VALUES ('bad', 'worker', 'bad', 'pane', 'zellij', 'live', 'now', X'00')",
            [],
        )
        .unwrap();
    std::fs::write(
        root.join(JOURNAL_FILE),
        format!("{}\n{}\n", line("error", "bad"), line("error", "s1")),
    )
    .unwrap();
    let done = hook_journal::ingest(&store, root).unwrap();
    assert_eq!(done.events, 2);
}
