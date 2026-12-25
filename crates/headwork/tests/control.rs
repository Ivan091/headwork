//! Restarting and closing desks, consoles and the whole control place, against the fake host and fake processes.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::cell::RefCell;
use std::time::Duration;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::control::{self, Ending};
use headwork::ops::restart::Processes;
use headwork_adapters::host::TerminalHost;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::restart::Seen;
use headwork_core::{Actor, Config, Role};
use headwork_store::{Launched, NewSession, Place, Store};
use std::path::Path;

mod common;

struct FakeProcesses {
    alive: bool,
    kill_fails: bool,
    killed: RefCell<Vec<u32>>,
}

impl Processes for FakeProcesses {
    fn seen(&self) -> Vec<Seen> {
        Vec::new()
    }

    fn kill(&self, pid: u32) -> Result<bool, String> {
        self.killed.borrow_mut().push(pid);
        if self.kill_fails {
            return Err("access denied".to_owned());
        }
        Ok(true)
    }

    fn alive(&self, _pid: u32) -> Result<bool, String> {
        Ok(self.alive)
    }
}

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
        config: Config::parse_tuned("[machine]\n", "test").unwrap(),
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
                    host: "zellij".to_owned(),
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
                    workspace: "ws-control",
                    surface: &format!("surf-{id}"),
                    pane: None,
                    kind: None,
                },
                Actor::User,
            )
            .unwrap();
    }

    fn run<T>(&mut self, act: impl FnOnce(&mut Store, &Env<'_>) -> T) -> T {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        act(&mut self.store, &env)
    }

    fn spawns(&self) -> Vec<String> {
        self.host
            .panes()
            .unwrap()
            .into_iter()
            .map(|pane| pane.command)
            .collect()
    }
}

const fn gone() -> FakeProcesses {
    FakeProcesses {
        alive: false,
        kill_fails: false,
        killed: RefCell::new(Vec::new()),
    }
}

fn ending(processes: &FakeProcesses) -> Ending<'_> {
    Ending {
        processes,
        wait: Duration::ZERO,
        poll: Duration::from_millis(1),
    }
}

#[test]
fn select_takes_the_name_then_the_caller_then_the_newest_and_lists_the_live_ones_on_a_miss() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("d2", Role::Desk, "desk-2");
    w.live("d3", Role::Desk, "desk-3");
    w.live("c1", Role::Console, "console");
    let pick = |w: &mut World, name: Option<&str>, own: Option<&str>| {
        control::select(&mut w.store, Role::Desk, name, own)
    };
    assert_eq!(pick(&mut w, Some("desk-2"), None).unwrap().id, "d2");
    assert_eq!(pick(&mut w, Some("d1"), Some("d3")).unwrap().id, "d1");
    assert_eq!(pick(&mut w, None, Some("d2")).unwrap().id, "d2");
    assert_eq!(
        pick(&mut w, None, Some("c1")).unwrap().id,
        "d3",
        "a console is no desk"
    );
    assert_eq!(pick(&mut w, None, None).unwrap().id, "d3", "the newest");
    let error = format!("{:#}", pick(&mut w, Some("desk-9"), None).unwrap_err());
    assert!(
        error.contains("desk, desk-2, desk-3") || error.contains("desk-3, desk-2, desk"),
        "{error}"
    );
    let none = control::select(&mut w.store, Role::Console, Some("x"), None).unwrap_err();
    assert!(format!("{none:#}").contains("console"), "{none:#}");
}

#[test]
fn a_restart_ends_one_of_many_and_opens_it_again_with_its_title_and_conversation() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("d2", Role::Desk, "desk-2");
    let row = control::select(&mut w.store, Role::Desk, Some("desk"), None).unwrap();
    let processes = gone();
    let done = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap();
    assert_eq!(done.opened, ["desk"]);
    assert_eq!(done.ended.len(), 1);
    let calls = w.host.calls();
    assert!(
        calls.contains(&"send surf-d1 /exit".to_owned()),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call.contains("surf-d2")),
        "the other desk is untouched: {calls:?}"
    );
    let spawns = w.spawns();
    assert_eq!(spawns.len(), 1, "{spawns:?}");
    assert!(spawns[0].contains("--continue-session d1"), "{spawns:?}");
    assert!(spawns[0].contains("--name desk"), "{spawns:?}");
    assert!(processes.killed.borrow().is_empty());
    let live = headwork::ops::console::live_sessions(&mut w.store, Role::Desk).unwrap();
    assert_eq!(live.len(), 1, "d2 still runs: {live:?}");
}

#[test]
fn a_fresh_restart_starts_a_new_conversation_under_the_same_title() {
    let mut w = world();
    w.live("c1", Role::Console, "console-2");
    let row = control::select(&mut w.store, Role::Console, None, None).unwrap();
    let processes = gone();
    w.run(|store, env| control::restart(store, env, ending(&processes), Role::Console, &row, true))
        .unwrap();
    let spawns = w.spawns();
    assert!(!spawns[0].contains("--continue"), "{spawns:?}");
    assert!(spawns[0].contains("--name console-2"), "{spawns:?}");
}

#[test]
fn an_exit_that_does_not_end_the_launcher_ends_in_a_kill() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    let row = control::select(&mut w.store, Role::Desk, None, None).unwrap();
    let processes = FakeProcesses {
        alive: true,
        kill_fails: false,
        killed: RefCell::new(Vec::new()),
    };
    let done = w
        .run(|store, env| control::close(store, env, ending(&processes), &row))
        .unwrap();
    assert!(done.ended[0].killed, "{done:?}");
    assert_eq!(processes.killed.borrow().as_slice(), [std::process::id()]);
}

#[test]
fn a_close_ends_the_session_and_opens_nothing() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("d2", Role::Desk, "desk-2");
    let row = control::select(&mut w.store, Role::Desk, Some("desk-2"), None).unwrap();
    let processes = gone();
    let done = w
        .run(|store, env| control::close(store, env, ending(&processes), &row))
        .unwrap();
    assert_eq!(done.opened, Vec::<String>::new(), "{done:?}");
    assert_eq!(w.spawns(), Vec::<String>::new());
    assert!(w.host.calls().contains(&"close-surface surf-d2".to_owned()));
    let live = headwork::ops::console::live_sessions(&mut w.store, Role::Desk).unwrap();
    assert_eq!(
        live.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["d1"]
    );
}

#[test]
fn a_restart_with_the_host_down_ends_nothing() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    let row = control::select(&mut w.store, Role::Desk, None, None).unwrap();
    w.host.set_down(true);
    let processes = gone();
    let error = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap_err();
    assert!(format!("{error:#}").contains("not running"), "{error:#}");
    assert!(!w.host.calls().iter().any(|call| call.starts_with("send ")));
}

#[test]
fn a_control_restart_brings_every_desk_and_console_back_and_ends_the_host_sessions_once() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("d2", Role::Desk, "desk-2");
    w.live("c1", Role::Console, "console");
    let processes = gone();
    let done = w
        .run(|store, env| control::restart_control(store, env, ending(&processes)))
        .unwrap();
    assert!(done.problems.is_empty(), "{done:?}");
    assert_eq!(done.host_sessions, ["headwork-control"]);
    let mut opened = done.opened;
    opened.sort();
    assert_eq!(opened, ["console", "desk", "desk-2"]);
    let calls = w.host.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.starts_with("end-control-sessions"))
            .count(),
        1
    );
    let ended_at = calls
        .iter()
        .position(|call| call.starts_with("end-control-sessions"))
        .unwrap();
    let first_spawn = calls
        .iter()
        .position(|call| call.starts_with("spawn "))
        .unwrap();
    let last_exit = calls
        .iter()
        .rposition(|call| call.ends_with("/exit"))
        .unwrap();
    assert!(last_exit < ended_at && ended_at < first_spawn, "{calls:?}");
    let spawns = w.spawns();
    for id in ["d1", "d2", "c1"] {
        assert!(
            spawns
                .iter()
                .any(|argv| argv.contains(&format!("--continue-session {id}"))),
            "{spawns:?}"
        );
    }
}

#[test]
fn the_detached_command_has_no_surface_variables() {
    let w = world();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    let args = ["desk".to_owned(), "--restart".to_owned(), "d1".to_owned()];
    let command = control::detached_command(&env, &args);
    let seen: Vec<String> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(&seen[..3], ["desk", "--restart", "d1"], "{seen:?}");
    assert!(seen.contains(&"--home".to_owned()));
    for var in headwork::ops::resume::SURFACE_VARS {
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == var && value.is_none()),
            "{var}"
        );
    }
}

#[test]
fn a_kill_that_fails_leaves_the_session_running_and_opens_no_second_one() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    let row = control::select(&mut w.store, Role::Desk, None, None).unwrap();
    let processes = FakeProcesses {
        alive: true,
        kill_fails: true,
        killed: RefCell::new(Vec::new()),
    };
    let error = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap_err();
    assert!(format!("{error:#}").contains("access denied"), "{error:#}");
    assert_eq!(w.spawns(), Vec::<String>::new(), "nothing was opened");
    let live = headwork::ops::console::live_sessions(&mut w.store, Role::Desk).unwrap();
    assert_eq!(live.len(), 1, "the row stays live: {live:?}");
}

#[test]
fn a_session_that_will_not_start_again_is_named_in_the_error() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    let row = control::select(&mut w.store, Role::Desk, None, None).unwrap();
    w.host.fail_spawn();
    let processes = gone();
    let error = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("ended but did not start again"),
        "{error:#}"
    );
}

#[test]
fn a_control_restart_that_cannot_open_a_session_reports_it_and_carries_on() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("c1", Role::Console, "console");
    w.host.fail_spawn();
    let processes = gone();
    let done = w
        .run(|store, env| control::restart_control(store, env, ending(&processes)))
        .unwrap();
    assert_eq!(done.ended.len(), 2, "{done:?}");
    assert_eq!(done.problems.len(), 2, "one per session: {done:?}");
    assert!(
        w.host
            .calls()
            .iter()
            .any(|call| call.starts_with("end-control-sessions headwork desk,headwork console"))
    );
}

#[test]
fn the_detached_arguments_name_the_session_and_the_verb() {
    assert_eq!(
        control::detached_args(Role::Desk, "d1", control::Verb::Restart { fresh: true }),
        ["desk", "--restart", "d1", "--fresh", "--now"]
    );
    assert_eq!(
        control::detached_args(Role::Console, "c1", control::Verb::Close),
        ["console", "--close", "c1", "--now"]
    );
    assert_eq!(
        control::control_restart_args(),
        ["control", "restart", "--now"]
    );
}

#[test]
fn continuing_an_unknown_or_live_session_is_refused() {
    let mut w = world();
    std::fs::write(w.home.config_path(), "[machine]\n").unwrap();
    w.live("d1", Role::Desk, "desk");
    for id in ["nope", "d1"] {
        let start = headwork::ops::console::ConsoleStart {
            role: Role::Desk,
            resume: true,
            new: true,
            continue_session: Some(id.to_owned()),
            ..headwork::ops::console::ConsoleStart::default()
        };
        let error = headwork::ops::console::run_here(&w.home, &start, None, None).unwrap_err();
        assert!(
            format!("{error:#}").contains("no ended desk has session id"),
            "{id}: {error:#}"
        );
    }
}

#[test]
fn a_control_restart_from_an_administrator_console_fails_and_ends_nothing() {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    w.live("c1", Role::Console, "console");
    w.host.run_elevated();
    let processes = gone();
    let error = w
        .run(|store, env| control::restart_control(store, env, ending(&processes)))
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("administrator console"),
        "{error:#}"
    );
    assert!(processes.killed.borrow().is_empty(), "nothing is killed");
    assert_eq!(w.host.calls(), ["ping"], "nothing is typed or ended");
    for id in ["d1", "c1"] {
        let (row, _) = w.store.session(id).unwrap().unwrap();
        assert!(
            row.host_surface.is_some() && row.state == headwork_core::SessionState::Starting,
            "{id}: {row:?}"
        );
    }
}

fn elevated_desk(panes_in_its_session: usize) -> (World, headwork_store::SessionRow) {
    let mut w = world();
    w.live("d1", Role::Desk, "desk");
    let (workspace, _) = w
        .host
        .ensure_workspace("headwork control", Path::new("."))
        .unwrap();
    let surfaces: Vec<_> = (0..panes_in_its_session)
        .map(|_| w.host.add_restored_surface("headwork control"))
        .collect();
    w.store
        .set_session_place(
            "d1",
            &Place {
                workspace: workspace.as_str(),
                surface: surfaces[0].as_str(),
                pane: None,
                kind: None,
            },
            Actor::User,
        )
        .unwrap();
    w.host.run_elevated();
    let row = control::select(&mut w.store, Role::Desk, None, None).unwrap();
    (w, row)
}

#[test]
fn a_restart_from_an_administrator_console_of_the_only_pane_of_a_session_ends_nothing() {
    let (mut w, row) = elevated_desk(1);
    let processes = gone();
    let before = w.host.calls().len();
    let error = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("administrator console"),
        "{error:#}"
    );
    assert!(processes.killed.borrow().is_empty(), "nothing is killed");
    assert_eq!(
        w.host.calls()[before..],
        ["ping"],
        "nothing is typed or ended"
    );
    let live = headwork::ops::console::live_sessions(&mut w.store, Role::Desk).unwrap();
    assert_eq!(live.len(), 1, "{live:?}");
}

#[test]
fn a_restart_from_an_administrator_console_goes_on_when_the_session_keeps_another_pane() {
    let (mut w, row) = elevated_desk(2);
    let processes = gone();
    let done = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap();
    assert_eq!(done.ended.len(), 1, "{done:?}");
    assert_eq!(done.opened, ["desk"]);
}

#[test]
fn a_restart_whose_control_session_may_not_be_opened_ends_nothing() {
    let mut w = world();
    w.host = FakeHost::new().with_control_session();
    w.live("d1", Role::Desk, "desk");
    w.host.refuse_opening("headwork-control");
    let row = control::select(&mut w.store, Role::Desk, None, None).unwrap();
    let processes = gone();
    let one = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap_err();
    let all = w
        .run(|store, env| control::restart_control(store, env, ending(&processes)))
        .unwrap_err();
    for error in [one, all] {
        assert!(
            format!("{error:#}").contains("nothing was ended"),
            "{error:#}"
        );
    }
    assert_eq!(
        w.host.calls(),
        ["ping", "ping"],
        "nothing is typed or ended"
    );
}

#[test]
fn an_elevated_restart_out_of_an_older_session_needs_only_the_shared_one() {
    let mut w = world();
    w.host = FakeHost::new().with_control_session();
    w.live("d1", Role::Desk, "desk");
    w.host.run_elevated();
    let row = control::select(&mut w.store, Role::Desk, None, None).unwrap();
    let processes = gone();
    let done = w
        .run(|store, env| control::restart(store, env, ending(&processes), Role::Desk, &row, false))
        .unwrap();
    assert_eq!(done.opened, ["desk"], "{done:?}");
}
