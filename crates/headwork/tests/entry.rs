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
use headwork_core::{Actor, Config, Role};
use headwork_store::{Launched, NewSession, Place, Store};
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
