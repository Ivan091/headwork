//! `console::open` and `live_consoles` against the fake host and a temporary home.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::Command;

use headwork::home::Home;
use headwork::ops::console::{
    CONSOLE_WORKSPACE, ConsoleOpened, ConsoleStart, Profile, focus_session, launch_argv,
    live_consoles, open, project_of, run_dir_of,
};
use headwork_adapters::host::TerminalHost;
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::runtime::ClaudeLaunch;
use headwork_core::{Actor, Role};
use headwork_core::{ConsoleConfig, DeskConfig, Effort, Model, PermissionMode};
use headwork_store::{Launched, NewSession, Place, ProjectRow, Store};

mod common;

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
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
        _dir: dir,
        home,
        store,
        host: FakeHost::new(),
    }
}

impl World {
    fn open(&mut self) -> ConsoleOpened {
        self.open_with(&ConsoleStart::default())
    }

    fn open_with(&mut self, start: &ConsoleStart) -> ConsoleOpened {
        open(
            &self.home,
            &mut self.store,
            &self.host,
            Path::new(EXE),
            start,
        )
        .unwrap()
    }

    fn console_row(&mut self, id: &str, surface: Option<&str>) {
        self.console_row_named(id, "console", surface);
    }

    fn console_row_named(&mut self, id: &str, title: &str, surface: Option<&str>) {
        self.store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role: Role::Console,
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
    let child = Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    common::reap(child)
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
    assert!(
        w.host.groups().iter().all(|(group, _)| group.is_none()),
        "the console keeps a workspace of its own, in no project: {:?}",
        w.host.groups()
    );
    let spawns = w.spawns();
    assert_eq!(spawns.len(), 1, "{calls:?}");
    assert!(spawns[0].contains(" console in "), "{spawns:?}");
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
fn a_fallback_note_of_the_host_lands_in_the_event_log_on_a_console_open() {
    let mut w = world();
    w.host.queue_note(
        "could not open the tab `console`; fell back to the session `headwork-console`",
    );
    w.open();
    let events = w
        .store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 50,
        })
        .unwrap();
    assert!(
        events.iter().any(|event| event.kind == "host-session-reset"
            && event.data.to_string().contains("fell back")),
        "{events:?}"
    );
    assert!(w.host.take_notes().is_empty(), "the notes were drained");
}

#[test]
fn the_pane_runs_console_here_with_the_default_model_and_effort() {
    let mut w = world();
    w.open();
    let panes = w.host.panes().unwrap();
    let argv = panes.first().unwrap().command.clone();
    assert!(argv.contains("console --here"), "{argv}");
    assert!(argv.contains("--model haiku --effort medium"), "{argv}");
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
    assert!(live_consoles(&mut w.store).unwrap().is_empty(), "ended");
    assert!(
        w.store.live_console_sessions().unwrap().is_empty(),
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
    let row = live_consoles(&mut w.store).unwrap().remove(0);
    assert_eq!(row.id, "console-1");
}

#[test]
fn the_board_names_the_live_console() {
    let mut w = world();
    assert_eq!(w.store.board(false).unwrap().console.len(), 0);
    w.console_row("console-1", Some("surf-7"));
    let console = w.store.board(false).unwrap().console.remove(0);
    assert_eq!(console.id, "console-1");
    assert_eq!(console.host_surface.as_deref(), Some("surf-7"));
}

#[test]
fn a_console_row_with_no_launcher_is_dead() {
    let mut w = world();
    w.store
        .record_session(
            &NewSession {
                id: "console-1".to_owned(),
                task_id: None,
                role: Role::Console,
                rc_name: "console".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    assert_eq!(live_consoles(&mut w.store).unwrap().len(), 0);
    assert_eq!(w.store.live_console_sessions().unwrap().len(), 0);
}

fn with_project(w: &World) -> String {
    let main = w.home.root().parent().unwrap().join("demo-main");
    std::fs::create_dir_all(&main).unwrap();
    let main = main.display().to_string().replace('\\', "/");
    std::fs::write(
        w.home.config_path(),
        format!(
            "[machine]\n\n[project.demo]\nmain = \"{main}\"\nworktree_new = \"builtin\"\n\
             worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
             allowed_repos = [\"acme/demo\"]\n"
        ),
    )
    .unwrap();
    main
}

fn new_console() -> ConsoleStart {
    ConsoleStart {
        new: true,
        ..ConsoleStart::default()
    }
}

#[test]
fn new_starts_a_second_console_while_one_runs_and_titles_it_by_the_lowest_free_number() {
    let mut w = world();
    w.console_row("console-1", Some("surf-7"));
    let opened = w.open_with(&new_console());
    let ConsoleOpened::Opened { title, .. } = opened else {
        panic!("a second console opens: {opened:?}");
    };
    assert_eq!(title, "console-2");
    let spawns = w.spawns();
    assert_eq!(spawns.len(), 1, "{:?}", w.host.calls());
    assert!(spawns[0].contains(" console-2 in "), "{spawns:?}");
    let argv = w.host.panes().unwrap().last().unwrap().command.clone();
    assert!(argv.contains("--new"), "{argv}");
    assert!(argv.contains("--name console-2"), "{argv}");
}

#[test]
fn a_freed_number_is_taken_again() {
    let mut w = world();
    w.console_row_named("console-1", "console", Some("surf-1"));
    w.console_row_named("console-3", "console-3", Some("surf-3"));
    let ConsoleOpened::Opened { title, .. } = w.open_with(&new_console()) else {
        panic!("opens");
    };
    assert_eq!(title, "console-2");
    let live = live_consoles(&mut w.store).unwrap();
    assert_eq!(headwork::ops::console::next_title(&live), "console-2");
}

#[test]
fn without_new_the_newest_live_console_is_focused() {
    let mut w = world();
    w.console_row_named("console-1", "console", Some("surf-1"));
    w.console_row_named("console-2", "console-2", Some("surf-2"));
    let opened = w.open();
    assert_eq!(
        opened,
        ConsoleOpened::Focused {
            session: "console-2".to_owned()
        }
    );
    assert!(w.spawns().is_empty(), "{:?}", w.host.calls());
    assert!(
        w.host
            .calls()
            .contains(&"focus ws-console surf-2".to_owned()),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn project_runs_the_console_in_that_projects_main_checkout() {
    let mut w = world();
    let main = with_project(&w);
    let opened = w.open_with(&ConsoleStart {
        project: Some("demo".to_owned()),
        ..ConsoleStart::default()
    });
    assert!(matches!(opened, ConsoleOpened::Opened { .. }), "{opened:?}");
    let spawns = w.spawns();
    assert!(spawns[0].contains(&format!(" in {main} ")), "{spawns:?}");
    let argv = w.host.panes().unwrap().last().unwrap().command.clone();
    assert!(argv.contains("--project demo"), "{argv}");
}

#[test]
fn an_unknown_project_is_an_error_naming_the_known_ones() {
    let mut w = world();
    with_project(&w);
    let error = open(
        &w.home,
        &mut w.store,
        &w.host,
        Path::new(EXE),
        &ConsoleStart {
            project: Some("nope".to_owned()),
            ..ConsoleStart::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("unknown project `nope`"), "{error}");
    assert!(error.contains("known projects: demo"), "{error}");
    assert!(w.spawns().is_empty(), "{:?}", w.host.calls());
}

#[test]
fn a_named_project_with_no_projects_configured_says_to_add_one() {
    let mut w = world();
    let error = open(
        &w.home,
        &mut w.store,
        &w.host,
        Path::new(EXE),
        &ConsoleStart {
            project: Some("demo".to_owned()),
            ..ConsoleStart::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("no projects: register one with `headwork project add [path]`"),
        "{error}"
    );
}

#[test]
fn focus_session_focuses_the_named_console_not_the_newest_and_refuses_a_stale_id() {
    let mut w = world();
    w.console_row_named("console-1", "console", Some("surf-1"));
    w.console_row_named("console-2", "console-2", Some("surf-2"));
    let opened = focus_session(&mut w.store, &w.host, "console-1").unwrap();
    assert_eq!(
        opened,
        ConsoleOpened::Focused {
            session: "console-1".to_owned()
        }
    );
    assert!(
        w.host
            .calls()
            .contains(&"focus ws-console surf-1".to_owned()),
        "{:?}",
        w.host.calls()
    );
    let error = focus_session(&mut w.store, &w.host, "gone-9")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no console runs as session gone-9"),
        "{error}"
    );
}

#[test]
fn a_command_that_needs_a_project_says_to_add_one_when_there_is_no_config() {
    let w = world();
    let error = run_dir_of(&w.home, &Profile::CONSOLE, Some("demo"))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no projects: register one with `headwork project add [path]`"),
        "{error}"
    );
}

#[test]
fn project_of_names_the_project_whose_main_checkout_is_the_folder() {
    let w = world();
    let projects = [
        ProjectRow {
            name: "demo".parse().unwrap(),
            main_path: "S:/Code/demo".to_owned(),
            enabled: true,
        },
        ProjectRow {
            name: "other".parse().unwrap(),
            main_path: "S:/Code/other".to_owned(),
            enabled: true,
        },
    ];
    assert_eq!(
        project_of(&w.home, &projects, "S:/Code/demo/"),
        Some("demo".to_owned())
    );
    assert_eq!(project_of(&w.home, &projects, "S:/Code/else"), None);
    assert_eq!(
        project_of(
            &w.home,
            &projects,
            &w.home.root().join("console").display().to_string()
        ),
        None
    );
}

#[test]
fn project_without_new_starts_one_unless_a_console_already_runs_in_that_checkout() {
    let mut w = world();
    let main = with_project(&w);
    w.console_row_named("console-1", "console", Some("surf-1"));
    let start = ConsoleStart {
        project: Some("demo".to_owned()),
        ..ConsoleStart::default()
    };
    let opened = w.open_with(&start);
    assert!(matches!(opened, ConsoleOpened::Opened { .. }), "{opened:?}");
    w.console_row_named("console-2", "console-2", Some("surf-2"));
    w.store.set_session_dir("console-2", &main).unwrap();
    let focused = w.open_with(&start);
    assert_eq!(
        focused,
        ConsoleOpened::Focused {
            session: "console-2".to_owned()
        }
    );
    assert_eq!(w.spawns().len(), 1, "{:?}", w.host.calls());
}

#[test]
fn an_unknown_project_is_refused_even_while_a_console_runs() {
    let mut w = world();
    with_project(&w);
    w.console_row("console-1", Some("surf-1"));
    let error = open(
        &w.home,
        &mut w.store,
        &w.host,
        Path::new(EXE),
        &ConsoleStart {
            project: Some("nope".to_owned()),
            ..ConsoleStart::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("unknown project `nope`"), "{error}");
    assert!(w.spawns().is_empty(), "{:?}", w.host.calls());
}

#[cfg(unix)]
mod run_here {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Command, Output};

    use headwork::home::Home;
    use headwork_core::SessionState;
    use headwork_store::Store;

    struct Here {
        dir: crate::common::TestDir,
    }

    impl Here {
        fn new(claude_script: Option<&str>) -> Self {
            let dir = crate::common::tempdir();
            std::fs::create_dir_all(dir.path().join("home")).unwrap();
            std::fs::write(dir.path().join("home/config.toml"), "[machine]\n").unwrap();
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            if let Some(script) = claude_script {
                let claude = bin.join("claude");
                std::fs::write(&claude, script).unwrap();
                std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Self { dir }
        }

        fn home_dir(&self) -> PathBuf {
            self.dir.path().join("home")
        }

        fn store(&self) -> Store {
            Home::at(Some(self.home_dir()))
                .unwrap()
                .open_store()
                .unwrap()
        }

        fn run(&self, extra: &[&str]) -> Output {
            Command::new(env!("CARGO_BIN_EXE_headwork"))
                .args(["console", "--here", "--home"])
                .arg(self.home_dir())
                .args(extra)
                .env("PATH", self.dir.path().join("bin"))
                .env_remove("CMUX_SURFACE_ID")
                .env_remove("ZELLIJ_SESSION_NAME")
                .env_remove("ZELLIJ_PANE_ID")
                .env_remove("HEADWORK_SESSION")
                .env_remove("HEADWORK_ROLE")
                .env_remove("HEADWORK_HOME")
                .output()
                .unwrap()
        }
    }

    const EXIT_THREE: &str = "#!/bin/sh\nexit 3\n";

    #[test]
    fn run_here_records_the_console_and_ends_it_with_claudes_exit_code() {
        let here = Here::new(Some(EXIT_THREE));
        let output = here.run(&[]);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let mut store = here.store();
        let row = store.last_console_session().unwrap().unwrap();
        assert_eq!(row.state, SessionState::Ended);
        assert_eq!(row.exit_code, Some(3));
        let dir = store.session_dir(&row.id).unwrap().unwrap();
        assert!(dir.ends_with("/home/console"), "{dir}");
        assert_eq!(super::live_consoles(&mut store).unwrap().len(), 0);
    }

    #[test]
    fn run_here_records_the_build_the_session_runs() {
        let here = Here::new(Some(EXIT_THREE));
        here.run(&[]);
        let store = here.store();
        let row = store.last_console_session().unwrap().unwrap();
        let build = store
            .session_event(&row.id, headwork::ops::reload::EVENT_BUILD)
            .unwrap()
            .unwrap();
        assert!(
            build["exe"]
                .as_str()
                .is_some_and(|exe| exe.contains("headwork")),
            "{build}"
        );
        assert!(build["stamp"].is_string(), "{build}");
    }

    #[test]
    fn run_here_of_a_desk_records_the_build_too() {
        let here = Here::new(Some(EXIT_THREE));
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        let output = command
            .args(["desk", "--here", "--home"])
            .arg(here.home_dir())
            .env("PATH", here.dir.path().join("bin"))
            .env_remove("CMUX_SURFACE_ID")
            .env_remove("ZELLIJ_SESSION_NAME")
            .env_remove("ZELLIJ_PANE_ID")
            .env_remove("HEADWORK_SESSION")
            .env_remove("HEADWORK_ROLE")
            .env_remove("HEADWORK_HOME")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let store = here.store();
        let row = store
            .last_ended_session_of(headwork_core::Role::Desk)
            .unwrap()
            .unwrap();
        assert!(
            store
                .session_event(&row.id, headwork::ops::reload::EVENT_BUILD)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn run_here_with_continue_reuses_the_row() {
        let here = Here::new(Some(EXIT_THREE));
        here.run(&[]);
        let first = here.store().last_console_session().unwrap().unwrap().id;
        let output = here.run(&["--continue"]);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let row = here.store().last_console_session().unwrap().unwrap();
        assert_eq!(row.id, first);
        assert_eq!(row.state, SessionState::Ended);
        assert_eq!(row.exit_code, Some(3));
    }

    #[test]
    fn run_here_with_a_live_console_starts_nothing() {
        let here = Here::new(Some(EXIT_THREE));
        let mut store = here.store();
        store
            .record_session(
                &super::NewSession {
                    id: "console-live".to_owned(),
                    task_id: None,
                    role: super::Role::Console,
                    rc_name: "console".to_owned(),
                    host: "cmux".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                super::Actor::User,
            )
            .unwrap();
        let pid = std::process::id();
        store
            .session_launcher_recorded(
                "console-live",
                super::Launched {
                    pid,
                    identity: headwork_adapters::proc::identify(pid).as_ref(),
                },
            )
            .unwrap();
        let output = here.run(&[]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("console-live"),
            "{output:?}"
        );
        let row = store.last_console_session().unwrap().unwrap();
        assert_eq!(row.id, "console-live");
        assert_ne!(row.state, SessionState::Ended);
    }

    #[test]
    fn run_here_without_claude_fails_and_ends_its_row() {
        let here = Here::new(None);
        let output = here.run(&[]);
        assert_ne!(output.status.code(), Some(0), "{output:?}");
        let mut store = here.store();
        let row = store.last_console_session().unwrap().unwrap();
        assert_eq!(row.state, SessionState::Ended);
        assert_eq!(store.live_console_sessions().unwrap().len(), 0);
        assert_eq!(super::live_consoles(&mut store).unwrap().len(), 0);
    }

    impl Here {
        fn with_project(&self) -> String {
            let main = self.dir.path().join("demo-main");
            std::fs::create_dir_all(&main).unwrap();
            let main = main.display().to_string();
            std::fs::write(
                self.home_dir().join("config.toml"),
                format!(
                    "[machine]\n\n[project.demo]\nmain = \"{main}\"\nworktree_new = \"builtin\"\n\
                     worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\n\
                     merge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n"
                ),
            )
            .unwrap();
            main
        }

        fn live_row(&self, id: &str, title: &str) {
            let mut store = self.store();
            store
                .record_session(
                    &super::NewSession {
                        id: id.to_owned(),
                        task_id: None,
                        role: super::Role::Console,
                        rc_name: title.to_owned(),
                        host: "cmux".to_owned(),
                        host_workspace: None,
                        host_surface: None,
                    },
                    super::Actor::User,
                )
                .unwrap();
            let pid = std::process::id();
            store
                .session_launcher_recorded(
                    id,
                    super::Launched {
                        pid,
                        identity: headwork_adapters::proc::identify(pid).as_ref(),
                    },
                )
                .unwrap();
        }
    }

    #[test]
    fn run_here_with_new_records_a_second_row_under_the_given_name() {
        let here = Here::new(Some(EXIT_THREE));
        here.live_row("console-live", "console");
        let output = here.run(&["--new", "--name", "console-2"]);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let mut store = here.store();
        let row = store.last_ended_console_session().unwrap().unwrap();
        assert_eq!(row.rc_name, "console-2");
        assert_ne!(row.id, "console-live");
        assert_eq!(store.live_console_sessions().unwrap().len(), 1);
        assert_eq!(super::live_consoles(&mut store).unwrap().len(), 1);
    }

    #[test]
    fn run_here_takes_the_lowest_free_title_when_the_given_one_is_taken() {
        let here = Here::new(Some(EXIT_THREE));
        here.live_row("console-live", "console");
        here.live_row("console-live-2", "console-2");
        let output = here.run(&["--new", "--name", "console-2"]);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let row = here.store().last_ended_console_session().unwrap().unwrap();
        assert_eq!(row.rc_name, "console-3");
    }

    #[test]
    fn run_here_with_project_runs_and_records_the_projects_main_checkout() {
        let here = Here::new(Some(EXIT_THREE));
        let main = here.with_project();
        let output = here.run(&["--project", "demo"]);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let store = here.store();
        let row = store.last_console_session().unwrap().unwrap();
        assert_eq!(store.session_dir(&row.id).unwrap().unwrap(), main);
    }

    #[test]
    fn continue_resumes_in_the_folder_the_console_ran_in_and_refuses_to_move_it() {
        let here = Here::new(Some(EXIT_THREE));
        let main = here.with_project();
        here.run(&["--project", "demo"]);
        let first = here.store().last_console_session().unwrap().unwrap().id;
        let output = here.run(&["--continue"]);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let store = here.store();
        let row = store.last_console_session().unwrap().unwrap();
        assert_eq!(row.id, first);
        assert_eq!(store.session_dir(&first).unwrap().unwrap(), main);
        drop(store);
        here.run(&[]);
        let plain = here.store().last_console_session().unwrap().unwrap().id;
        let moved = here.run(&["--continue", "--project", "demo"]);
        assert_ne!(moved.status.code(), Some(3), "{moved:?}");
        assert!(
            String::from_utf8_lossy(&moved.stderr).contains("cannot move it"),
            "{moved:?}"
        );
        assert_eq!(
            here.store().last_console_session().unwrap().unwrap().id,
            plain
        );
    }
}

fn argv_of(w: &World, start: &ConsoleStart) -> Vec<String> {
    launch_argv(
        &w.home,
        Path::new(EXE),
        start,
        &ClaudeLaunch {
            session_id: "s-1",
            resume: start.resume,
            name: "console",
            remote_control: true,
            model: Some(start.model),
            effort: Some(start.effort),
            permission_mode: PermissionMode::Auto,
            plugin_dir: None,
            settings: None,
            prompt: "wait",
        },
    )
    .unwrap()
}

fn after(argv: &[String], flag: &str) -> String {
    let at = argv.iter().position(|word| word == flag).unwrap();
    argv[at + 1].clone()
}

#[test]
fn the_console_launches_on_haiku_in_auto_mode_with_only_ask_and_headwork_tools() {
    let w = world();
    let argv = argv_of(&w, &ConsoleStart::default());
    assert_eq!(after(&argv, "--model"), "haiku", "{argv:?}");
    assert_eq!(after(&argv, "--permission-mode"), "auto", "{argv:?}");
    assert_eq!(after(&argv, "--effort"), "medium", "{argv:?}");
    assert_eq!(
        after(&argv, "--tools"),
        "AskUserQuestion,SendUserFile",
        "{argv:?}"
    );
    assert!(argv.contains(&"--strict-mcp-config".to_owned()), "{argv:?}");
    assert_eq!(
        after(&argv, "--allowedTools"),
        "mcp__headwork__*",
        "{argv:?}"
    );
    let merged = std::fs::read_to_string(after(&argv, "--settings")).unwrap();
    assert!(merged.contains("\"defaultMode\":\"auto\""), "{merged}");
    assert!(merged.contains("headwork clean*"), "{merged}");
    assert_eq!(
        argv.iter().filter(|arg| *arg == "--settings").count(),
        1,
        "{argv:?}"
    );
    let mcp = std::fs::read_to_string(after(&argv, "--mcp-config")).unwrap();
    let mcp: serde_json::Value = serde_json::from_str(&mcp).unwrap();
    assert_eq!(mcp["mcpServers"].as_object().unwrap().len(), 1, "{mcp}");
    assert_eq!(mcp["mcpServers"]["headwork"]["command"], EXE, "{mcp}");
    assert_eq!(mcp["mcpServers"]["headwork"]["args"][0], "mcp", "{mcp}");
    assert_eq!(argv[argv.len() - 2], "--", "{argv:?}");
}

#[test]
fn the_launch_writes_the_pinned_settings_for_a_resume_outside_headwork() {
    let w = world();
    argv_of(
        &w,
        &ConsoleStart {
            model: Model::Sonnet,
            ..ConsoleStart::default()
        },
    );
    let text =
        std::fs::read_to_string(w.home.root().join("console/.claude/settings.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(settings["model"], "sonnet", "{text}");
    assert_eq!(settings["permissions"]["defaultMode"], "auto", "{text}");
}

#[test]
fn a_project_console_gets_the_pin_through_settings_and_nothing_in_the_checkout() {
    let w = world();
    let argv = argv_of(
        &w,
        &ConsoleStart {
            project: Some("demo".to_owned()),
            ..ConsoleStart::default()
        },
    );
    let settings = after(&argv, "--settings");
    assert!(settings.ends_with("console/settings.json"), "{settings}");
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(text.contains("\"model\":\"haiku\""), "{text}");
    assert!(text.contains("\"defaultMode\":\"auto\""), "{text}");
    assert!(text.contains("headwork reap*"), "{text}");
}

#[test]
fn continue_passes_the_same_model_mode_and_forward_flags() {
    let w = world();
    let fresh = argv_of(&w, &ConsoleStart::default());
    let resumed = argv_of(
        &w,
        &ConsoleStart {
            resume: true,
            ..ConsoleStart::default()
        },
    );
    assert_eq!(resumed[1], "--resume", "{resumed:?}");
    for flag in [
        "--model",
        "--permission-mode",
        "--tools",
        "--allowedTools",
        "--mcp-config",
    ] {
        assert_eq!(after(&resumed, flag), after(&fresh, flag), "{flag}");
    }
    assert!(
        resumed.contains(&"--strict-mcp-config".to_owned()),
        "{resumed:?}"
    );
}

#[test]
fn config_and_flag_override_the_built_in_model() {
    let config = ConsoleConfig {
        model: Model::Opus,
        effort: Effort::High,
    };
    let start = ConsoleStart::from_config(&config);
    assert_eq!((start.model, start.effort), (Model::Opus, Effort::High));
    let w = world();
    let argv = argv_of(&w, &start);
    assert_eq!(after(&argv, "--model"), "opus", "{argv:?}");
    assert_eq!(after(&argv, "--effort"), "high", "{argv:?}");
    let default = ConsoleStart::from_config(&ConsoleConfig::default());
    assert_eq!(default, ConsoleStart::default());
}

#[test]
fn a_pane_opened_from_config_passes_its_model_to_the_here_process() {
    let mut w = world();
    w.open_with(&ConsoleStart::from_config(&ConsoleConfig {
        model: Model::Sonnet,
        effort: Effort::Low,
    }));
    let argv = w.host.panes().unwrap().first().unwrap().command.clone();
    assert!(argv.contains("--model sonnet --effort low"), "{argv}");
}

#[test]
fn the_settings_files_are_whole_after_two_writes_and_leave_no_temporary_file() {
    let w = world();
    for model in [Model::Sonnet, Model::Haiku] {
        let files =
            headwork::ops::console::write_launch_files(&w.home, Path::new(EXE), model).unwrap();
        headwork::ops::console::write_desk_files(&w.home, Path::new(EXE), model, Effort::Low)
            .unwrap();
        let settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&files.settings).unwrap()).unwrap();
        assert_eq!(settings["model"], model.as_str());
        let mcp: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&files.mcp_config).unwrap()).unwrap();
        assert!(mcp["mcpServers"]["headwork"].is_object());
        let desk: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(w.home.root().join("desk/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(desk["model"], model.as_str());
    }
    for folder in ["console", "console/.claude", "desk", "desk/.claude"] {
        let left: Vec<_> = std::fs::read_dir(w.home.root().join(folder))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{folder}: {left:?}");
    }
}

#[test]
fn start_pair_opens_the_desk_then_the_console_each_new_with_their_own_models() {
    let desk = DeskConfig {
        model: Model::Sonnet,
        effort: Effort::Low,
    };
    let console = ConsoleConfig {
        model: Model::Opus,
        effort: Effort::High,
    };
    let [first, second] = ConsoleStart::pair(&desk, &console);
    assert_eq!(first.role, Role::Desk, "the desk starts first");
    assert_eq!(
        (first.model, first.effort),
        (Model::Sonnet, Effort::Low),
        "desk config"
    );
    assert_eq!(second.role, Role::Console, "the console starts second");
    assert_eq!(
        (second.model, second.effort),
        (Model::Opus, Effort::High),
        "console config"
    );
    assert!(first.new && second.new, "both start new sessions");
}

#[test]
fn a_session_command_removes_the_msys2_switch() {
    let w = world();
    let command = headwork::ops::console::session_command(
        &w.home,
        Path::new(EXE),
        ("s-1", "name", Path::new(".")),
        &ConsoleStart::default(),
    )
    .unwrap();
    let removed = command
        .get_envs()
        .any(|(name, value)| name.to_string_lossy() == "MSYS2_ARG_CONV_EXCL" && value.is_none());
    assert!(removed, "the switch must not reach claude");
}

#[test]
fn a_console_and_a_desk_start_load_the_plugin_written_to_the_home() {
    let w = world();
    let plugin = format!("{}/plugin", w.home.root().display()).replace('\\', "/");
    for start in [
        ConsoleStart::default(),
        ConsoleStart::desk_from_config(&DeskConfig::default()),
    ] {
        let command = headwork::ops::console::session_command(
            &w.home,
            Path::new(EXE),
            ("s-1", "name", Path::new(".")),
            &start,
        )
        .unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(after(&args, "--plugin-dir"), plugin, "{args:?}");
        let env = command
            .get_envs()
            .find(|(name, _)| name.to_string_lossy() == "HEADWORK_PLUGIN_DIR")
            .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()));
        assert_eq!(env, Some(plugin.clone()));
        let hyperlink = command
            .get_envs()
            .find(|(name, _)| name.to_string_lossy() == "FORCE_HYPERLINK")
            .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()));
        assert!(
            std::env::var_os("FORCE_HYPERLINK").is_some() || hyperlink.as_deref() == Some("1"),
            "{hyperlink:?}"
        );
    }
    let hooks = std::fs::read_to_string(w.home.root().join("plugin/hooks/hooks.json")).unwrap();
    assert!(
        hooks.contains("S:/bin/headwork.exe\\\" hook stop"),
        "{hooks}"
    );
    std::fs::create_dir_all(w.home.claude_dir()).unwrap();
    std::fs::write(
        w.home.claude_dir().join("settings.json"),
        r#"{"enabledPlugins": {"headwork@headwork": true}}"#,
    )
    .unwrap();
    let command = headwork::ops::console::session_command(
        &w.home,
        Path::new(EXE),
        ("s-1", "name", Path::new(".")),
        &ConsoleStart::default(),
    )
    .unwrap();
    assert!(
        command
            .get_args()
            .all(|arg| arg.to_string_lossy() != "--plugin-dir")
    );
}

#[test]
fn a_console_whose_place_a_newer_one_took_is_never_focused() {
    let mut w = world();
    w.console_row_named("console-1", "console", Some("surf-1"));
    w.console_row_named("console-2", "console-2", Some("surf-1"));
    let opened = focus_session(&mut w.store, &w.host, "console-1").unwrap();
    assert_eq!(
        opened,
        ConsoleOpened::Running {
            session: "console-1".to_owned()
        }
    );
    assert!(
        w.host
            .calls()
            .iter()
            .all(|call| !call.starts_with("focus ")),
        "{:?}",
        w.host.calls()
    );
}
