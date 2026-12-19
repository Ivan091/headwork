//! `headwork control`: the entry steps against the fake host and a temporary home, and the commands over a temporary
//! `HEADWORK_HOME`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::{Command, Output};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::entry::{self, Attach};
use headwork_adapters::host::TerminalHost;
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::spawn::Logged;
use headwork_core::AskKind;
use headwork_core::{Actor, Config, Role};
use headwork_store::{Launched, NewAsk, NewSession, NewTask, Place, Store};
use serde_json::Value;

mod common;

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    _dir: common::TestDir,
}

fn world() -> World {
    let dir = common::tempdir();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let store = home.open_store().unwrap();
    World {
        config: Config::parse_tuned("[machine]\nhost = \"wmux\"\n", "test").unwrap(),
        _dir: dir,
        home,
        store,
        host: FakeHost::new(),
    }
}

impl World {
    fn live(&mut self, id: &str, role: Role, title: &str) {
        self.store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role,
                    rc_name: title.to_owned(),
                    host: "wmux".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        let pid = std::process::id();
        self.store
            .session_launcher_recorded(
                id,
                Launched {
                    pid,
                    identity: headwork_adapters::proc::identify(pid).as_ref(),
                },
            )
            .unwrap();
        self.store
            .set_session_place(
                id,
                &Place {
                    workspace: "ws-1",
                    surface: &format!("surf-{id}"),
                    pane: None,
                    kind: None,
                },
                Actor::User,
            )
            .unwrap();
    }

    fn enter(&mut self, new: bool) -> Vec<entry::Entered> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        entry::enter(&env, &mut self.store, new, |_| {}).unwrap()
    }

    fn calls(&self, prefix: &str) -> usize {
        self.host
            .calls()
            .iter()
            .filter(|call| call.starts_with(prefix))
            .count()
    }
}

fn outcomes(entered: &[entry::Entered]) -> Vec<(&str, &'static str)> {
    entered
        .iter()
        .map(|step| {
            let outcome = match step.result {
                headwork::ops::console::ConsoleOpened::Opened { .. } => "opened",
                headwork::ops::console::ConsoleOpened::Focused { .. } => "focused",
                headwork::ops::console::ConsoleOpened::Running { .. } => "running",
            };
            (step.role.as_str(), outcome)
        })
        .collect()
}

#[test]
fn nothing_runs_so_both_open() {
    let mut w = world();
    let entered = w.enter(false);
    assert_eq!(
        outcomes(&entered),
        [("desk", "opened"), ("console", "opened")]
    );
    assert_eq!(w.calls("spawn "), 2);
}

#[test]
fn both_run_so_both_are_focused_and_nothing_opens() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("c1", Role::Console, "console");
    let entered = w.enter(false);
    assert_eq!(
        outcomes(&entered),
        [("desk", "focused"), ("console", "focused")]
    );
    assert_eq!(w.calls("spawn "), 0);
    assert_eq!(w.calls("focus "), 2);
}

#[test]
fn only_one_runs_so_one_is_focused_and_one_opens() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    let entered = w.enter(false);
    assert_eq!(
        outcomes(&entered),
        [("desk", "focused"), ("console", "opened")]
    );
    assert_eq!(w.calls("spawn "), 1);
}

#[test]
fn new_opens_two_while_both_run() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("c1", Role::Console, "console");
    let entered = w.enter(true);
    assert_eq!(
        outcomes(&entered),
        [("desk", "opened"), ("console", "opened")]
    );
    assert_eq!(w.calls("spawn "), 2);
}

#[test]
fn status_lists_the_live_sessions_and_the_counts() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("c1", Role::Console, "console");
    let status = entry::status(&mut w.store, &w.config).unwrap();
    let titles: Vec<&str> = status
        .sessions
        .iter()
        .map(|line| line.title.as_str())
        .collect();
    assert_eq!(titles, ["desk", "console"]);
    assert_eq!(status.sessions[0].role, "desk");
    assert_eq!(status.sessions[0].state, "working");
    assert_eq!(status.asks.len(), 0);
    assert_eq!(status.queued, 0);
    let text = status.render();
    assert!(text.contains("desk  desk  working"), "{text}");
    assert!(text.contains("asks waiting: 0"), "{text}");
    assert!(text.contains("In progress 0/"), "{text}");
    assert!(text.contains("Needs you: "), "{text}");
}

#[test]
fn focus_title_hits_a_live_session_and_a_miss_names_the_live_titles() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("c1", Role::Console, "console-2");
    let hit = entry::focus_title(&mut w.store, &w.host, "console-2").unwrap();
    assert_eq!(hit.role, "console");
    assert_eq!(w.calls("focus "), 1);
    let miss = entry::focus_title(&mut w.store, &w.host, "nope").unwrap_err();
    let text = format!("{miss:#}");
    assert!(
        text.contains("desk") && text.contains("console-2"),
        "{text}"
    );
}

#[test]
fn attach_is_chosen_only_with_a_control_session_outside_the_host_and_without_the_flags() {
    let plain = FakeHost::new();
    assert_eq!(
        entry::attach_plan(&plain, false, false, false),
        Attach::Nothing
    );
    let shared = FakeHost::new().with_control_session();
    assert_eq!(
        entry::attach_plan(&shared, false, false, false),
        Attach::Session("headwork-control".to_owned())
    );
    assert_eq!(
        entry::attach_plan(&shared, true, false, false),
        Attach::Switch("headwork-control".to_owned())
    );
    assert_eq!(
        entry::attach_plan(&shared, false, true, false),
        Attach::Nothing
    );
    assert_eq!(
        entry::attach_plan(&shared, false, false, true),
        Attach::Nothing
    );
    shared.attach_terminal("headwork-control").unwrap();
    assert!(
        shared
            .calls()
            .contains(&"attach headwork-control".to_owned())
    );
}

struct Machine {
    dir: common::TestDir,
}

impl Machine {
    fn new() -> Self {
        let dir = common::tempdir();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("config.toml"), "[machine]\nhost = \"wmux\"\n").unwrap();
        Self { dir }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(self.dir.path())
            .args(args)
            .env("HEADWORK_HOME", self.dir.path().join("home"))
            .env("HEADWORK_CLAUDE_JSON", self.dir.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", self.dir.path().join(".claude"))
            .env_remove("HEADWORK_ROLE")
            .env_remove("HEADWORK_SESSION");
        command.output_logged().unwrap()
    }
}

#[test]
fn control_list_prints_the_block_as_text_and_as_json() {
    let m = Machine::new();
    let text = m.run(&["control", "list"]);
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(text.contains("no desk or console runs"), "{text}");
    assert!(text.contains("asks waiting: 0"), "{text}");
    let json = m.run(&["control", "list", "--json"]);
    let value: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["sessions"], serde_json::json!([]));
    assert_eq!(value["queued"], 0);
    assert!(value["needs_you"].is_u64(), "{value}");
}

#[test]
fn control_focus_of_an_unknown_title_fails_and_start_acts_as_control_new() {
    let m = Machine::new();
    let miss = m.run(&["control", "focus", "nope"]);
    assert!(!miss.status.success());
    assert!(String::from_utf8_lossy(&miss.stderr).contains("`nope`"));
    let started = m.run(&["start", "--json"]);
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let value: Value = serde_json::from_slice(&started.stdout).unwrap();
    let entered = value["entered"].as_array().unwrap();
    assert_eq!(entered.len(), 2, "{value}");
    assert!(
        entered.iter().all(|step| step["outcome"] == "opened"),
        "{value}"
    );
    assert_eq!(value["status"]["sessions"], serde_json::json!([]));
}

fn sql(w: &World, statement: &str) {
    let db = rusqlite::Connection::open(w.home.root().join("state.db")).unwrap();
    db.execute(statement, []).unwrap();
}

fn state_of(w: &mut World, title: &str) -> String {
    let status = entry::status(&mut w.store, &w.config).unwrap();
    status
        .sessions
        .into_iter()
        .find(|line| line.title == title)
        .unwrap()
        .state
}

#[test]
fn a_session_is_idle_when_quiet_and_working_again_after_an_event() {
    let mut w = world();
    w.live("c1", Role::Console, "console");
    assert_eq!(state_of(&mut w, "console"), "working");
    sql(
        &w,
        "UPDATE sessions SET last_event_at = datetime('now', '-1 hour') WHERE id = 'c1'",
    );
    assert_eq!(state_of(&mut w, "console"), "idle");
    w.store.touch_session("c1").unwrap();
    assert_eq!(state_of(&mut w, "console"), "working");
}

#[test]
fn a_session_with_no_event_is_judged_by_its_start_and_a_future_event_counts_as_now() {
    let mut w = world();
    w.live("c1", Role::Console, "console");
    sql(
        &w,
        "UPDATE sessions SET last_event_at = NULL, started_at = datetime('now', '-1 hour') WHERE id = 'c1'",
    );
    assert_eq!(w.store.session_quiet_s("c1").unwrap() / 60, 60);
    assert_eq!(state_of(&mut w, "console"), "idle");
    sql(
        &w,
        "UPDATE sessions SET last_event_at = datetime('now', '+1 hour') WHERE id = 'c1'",
    );
    assert_eq!(w.store.session_quiet_s("c1").unwrap(), 0);
    assert_eq!(w.store.session_quiet_s("nobody").unwrap(), 0);
}

#[test]
fn a_waiting_mark_or_a_dialog_ask_makes_a_session_asking() {
    let mut w = world();
    w.live("c1", Role::Console, "console");
    w.live("d1", Role::Desk, "desk");
    w.store
        .set_session_waiting("c1", true, Actor::User)
        .unwrap();
    assert_eq!(state_of(&mut w, "console"), "asking");
    assert_eq!(state_of(&mut w, "desk"), "working");
    w.store
        .set_session_waiting("c1", false, Actor::User)
        .unwrap();
    w.store
        .open_ask(
            &NewAsk {
                task_id: None,
                session_id: Some("d1".to_owned()),
                kind: AskKind::Question,
                question: "Which?".to_owned(),
                options: vec!["a".to_owned(), "b".to_owned()],
                header: None,
            },
            Actor::User,
        )
        .unwrap();
    assert_eq!(state_of(&mut w, "console"), "working");
    assert_eq!(state_of(&mut w, "desk"), "asking");
}

#[test]
fn asks_and_the_queue_show_in_the_block() {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let mut made = Vec::new();
    for slug in ["waits", "plain"] {
        let task = store
            .create_task(
                &config,
                &NewTask {
                    request: headwork_core::TaskRequest {
                        project: headwork_core::ProjectName::new("demo").unwrap(),
                        slug: headwork_core::Slug::new(slug).unwrap(),
                        kind: "work".to_owned(),
                        model: None,
                        effort: None,
                        in_main: false,
                        keep: false,
                        close: headwork_core::CloseMode::Silent,
                        review: None,
                        decision: None,
                        merge: headwork_core::MergeMode::Ask,
                    },
                    brief_path: "briefs/demo-task.md".to_owned(),
                    depends_on: None,
                    permission_mode: headwork_core::PermissionMode::Auto,
                    shape: headwork_core::TaskShape::Plain,
                    holds: headwork_core::backlog::TaskHolds::default(),
                },
                Actor::User,
            )
            .unwrap();
        made.push(task);
    }
    let task = made.remove(0);
    for task_id in [Some(task.id), None] {
        store
            .open_ask(
                &NewAsk {
                    task_id,
                    session_id: None,
                    kind: AskKind::Question,
                    question: "Keep it?".to_owned(),
                    options: vec!["Keep".to_owned(), "Drop".to_owned()],
                    header: None,
                },
                Actor::User,
            )
            .unwrap();
    }
    let status = entry::status(&mut store, &config).unwrap();
    let tasks: Vec<Option<&str>> = status.asks.iter().map(|ask| ask.task.as_deref()).collect();
    assert_eq!(tasks, [Some("demo-waits"), None]);
    assert_eq!(status.queued, 1);
    let text = status.render();
    assert!(
        text.contains("asks waiting: 2 (demo-waits, (no task))"),
        "{text}"
    );
}

#[test]
fn finish_attaches_switches_or_does_nothing_and_the_zellij_variable_is_read() {
    let host = FakeHost::new().with_control_session();
    let mut out = Vec::new();
    entry::finish(&host, &Attach::Nothing, &mut out).unwrap();
    assert_eq!(out.len(), 0);
    assert_eq!(
        host.calls()
            .iter()
            .filter(|call| call.starts_with("attach "))
            .count(),
        0
    );
    entry::finish(
        &host,
        &Attach::Switch("headwork-control".to_owned()),
        &mut out,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "switch to the Zellij session headwork-control\n"
    );
    assert_eq!(
        host.calls()
            .iter()
            .filter(|call| call.starts_with("attach "))
            .count(),
        0
    );
    entry::finish(
        &host,
        &Attach::Session("headwork-control".to_owned()),
        &mut Vec::new(),
    )
    .unwrap();
    assert!(host.calls().contains(&"attach headwork-control".to_owned()));
    assert!(!entry::inside_host(None));
    assert!(!entry::inside_host(Some(std::ffi::OsStr::new(""))));
    assert!(entry::inside_host(Some(std::ffi::OsStr::new("0"))));
}
