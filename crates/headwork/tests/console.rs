//! `console::open` and `live_console` against the fake host and a temporary home.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::Command;

use headwork::home::Home;
use headwork::ops::console::{CONSOLE_WORKSPACE, ConsoleOpened, ConsoleStart, live_console, open};
use headwork_adapters::host::TerminalHost;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::{Actor, Role};
use headwork_store::{NewSession, Place, Store};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    _dir: tempfile::TempDir,
    home: Home,
    store: Store,
    host: FakeHost,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let store = home.open_store().unwrap();
    World {
        _dir: dir,
        home,
        store,
        host: FakeHost::new(),
    }
}

impl World {
    fn open(&mut self) -> ConsoleOpened {
        open(
            &self.home,
            &mut self.store,
            &self.host,
            Path::new(EXE),
            ConsoleStart::default(),
        )
        .unwrap()
    }

    fn console_row(&mut self, id: &str, surface: Option<&str>) {
        self.store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role: Role::Console,
                    rc_name: "console".to_owned(),
                    host: "wmux".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        if let Some(surface) = surface {
            self.store
                .set_session_place(
                    id,
                    &Place {
                        workspace: "ws-console",
                        surface,
                        pane: None,
                        kind: None,
                    },
                    Actor::User,
                )
                .unwrap();
        }
    }

    fn spawns(&self) -> Vec<String> {
        self.host
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("spawn "))
            .collect()
    }
}

fn dead_pid() -> u32 {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

#[test]
fn with_no_console_open_starts_one_in_its_own_workspace() {
    let mut w = world();
    let opened = w.open();
    assert!(matches!(opened, ConsoleOpened::Opened { .. }), "{opened:?}");
    let calls = w.host.calls();
    assert!(
        calls.contains(&format!("new-workspace {CONSOLE_WORKSPACE}")),
        "{calls:?}"
    );
    let spawns = w.spawns();
    assert_eq!(spawns.len(), 1, "{calls:?}");
    assert!(spawns[0].contains(CONSOLE_WORKSPACE), "{spawns:?}");
    assert!(
        w.home.root().join("console").is_dir(),
        "the console folder exists"
    );
    assert!(
        calls.iter().any(|call| call.starts_with("focus ")),
        "the new pane is focused: {calls:?}"
    );
}

#[test]
fn the_pane_runs_console_here_with_the_default_model_and_effort() {
    let mut w = world();
    w.open();
    let panes = w.host.panes().unwrap();
    let argv = panes.first().unwrap().command.clone();
    assert!(argv.contains("console --here"), "{argv}");
    assert!(argv.contains("--model sonnet --effort medium"), "{argv}");
    assert!(!argv.contains("--continue"), "{argv}");
}

#[test]
fn a_live_console_with_a_surface_is_focused_not_started_again() {
    let mut w = world();
    w.console_row("console-1", Some("surf-7"));
    let opened = w.open();
    assert_eq!(
        opened,
        ConsoleOpened::Focused {
            session: "console-1".to_owned()
        }
    );
    let calls = w.host.calls();
    assert!(
        calls.contains(&"focus ws-console surf-7".to_owned()),
        "{calls:?}"
    );
    assert!(w.spawns().is_empty(), "no second console: {calls:?}");
}

#[test]
fn a_live_console_with_no_surface_is_named_not_focused() {
    let mut w = world();
    w.console_row("console-1", None);
    let opened = w.open();
    assert_eq!(
        opened,
        ConsoleOpened::Running {
            session: "console-1".to_owned()
        }
    );
    assert!(w.spawns().is_empty(), "{:?}", w.host.calls());
    assert!(
        w.host
            .calls()
            .iter()
            .all(|call| !call.starts_with("focus ")),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn a_console_whose_launcher_is_gone_is_ended_and_replaced() {
    let mut w = world();
    w.console_row("console-1", Some("surf-7"));
    let pid = dead_pid();
    w.store
        .session_launched("console-1", pid, pid, "process-group")
        .unwrap();
    assert!(live_console(&mut w.store).unwrap().is_none(), "ended");
    assert!(
        w.store.live_console_session().unwrap().is_none(),
        "row ended"
    );
    let opened = w.open();
    assert!(matches!(opened, ConsoleOpened::Opened { .. }), "{opened:?}");
    assert_eq!(w.spawns().len(), 1, "{:?}", w.host.calls());
}

#[test]
fn a_console_whose_launcher_runs_stays_live() {
    let mut w = world();
    w.console_row("console-1", Some("surf-7"));
    let pid = std::process::id();
    w.store
        .session_launched("console-1", pid, pid, "process-group")
        .unwrap();
    let row = live_console(&mut w.store).unwrap().unwrap();
    assert_eq!(row.id, "console-1");
}

#[test]
fn the_board_names_the_live_console() {
    let mut w = world();
    assert!(w.store.board(false).unwrap().console.is_none());
    w.console_row("console-1", Some("surf-7"));
    let console = w.store.board(false).unwrap().console.unwrap();
    assert_eq!(console.id, "console-1");
    assert_eq!(console.host_surface.as_deref(), Some("surf-7"));
}
