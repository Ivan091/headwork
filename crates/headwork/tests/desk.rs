//! `console::open` and the launch argv for the desk, against the fake host and a temporary home.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork::home::Home;
use headwork::ops::console::{
    ConsoleOpened, ConsoleStart, DESK_WORKSPACE, Profile, focus_session_of, launch_argv,
    live_sessions, next_title_of, open,
};
use headwork_adapters::host::TerminalHost;
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::runtime::ClaudeLaunch;
use headwork_core::{Actor, DeskConfig, Effort, Model, PermissionMode, Role};
use headwork_store::{Launched, NewSession, Place, Store};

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

fn desk_start() -> ConsoleStart {
    ConsoleStart::desk_from_config(&DeskConfig::default())
}

impl World {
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

    fn live_row(&mut self, id: &str, role: Role, title: &str, surface: Option<&str>) {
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
        if let Some(surface) = surface {
            self.store
                .set_session_place(
                    id,
                    &Place {
                        workspace: "ws-desk",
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

    fn with_project(&self) -> String {
        let main = self.home.root().parent().unwrap().join("demo-main");
        std::fs::create_dir_all(&main).unwrap();
        let main = main.display().to_string().replace('\\', "/");
        std::fs::write(
            self.home.config_path(),
            format!(
                "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{main}\"\nworktree_new = \"builtin\"\n\
                 worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\n\
                 merge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n"
            ),
        )
        .unwrap();
        main
    }
}

#[test]
fn with_no_desk_open_starts_one_in_its_own_workspace_and_folder() {
    let mut w = world();
    let opened = w.open_with(&desk_start());
    let ConsoleOpened::Opened {
        title, workspace, ..
    } = opened
    else {
        panic!("a desk opens: {opened:?}");
    };
    assert_eq!(title, "desk");
    assert_ne!(workspace, "");
    let calls = w.host.calls();
    assert!(
        calls.contains(&format!("new-workspace {DESK_WORKSPACE}")),
        "{calls:?}"
    );
    let spawns = w.spawns();
    assert_eq!(spawns.len(), 1, "{calls:?}");
    assert!(spawns[0].contains(" desk in "), "{spawns:?}");
    assert!(
        w.home.root().join("desk").is_dir(),
        "the desk folder exists"
    );
    assert!(
        calls.iter().any(|call| call.starts_with("focus ")),
        "the new pane is focused: {calls:?}"
    );
}

#[test]
fn the_pane_runs_desk_here_on_opus_at_high_effort() {
    let mut w = world();
    w.open_with(&desk_start());
    let argv = w.host.panes().unwrap().first().unwrap().command.clone();
    assert!(argv.contains("desk --here --new"), "{argv}");
    assert!(argv.contains("--model opus --effort high"), "{argv}");
    assert!(!argv.contains("--continue"), "{argv}");
}

#[test]
fn a_live_desk_is_focused_and_a_live_console_does_not_stop_a_desk() {
    let mut w = world();
    w.live_row("console-1", Role::Console, "console", Some("surf-1"));
    let opened = w.open_with(&desk_start());
    assert!(matches!(opened, ConsoleOpened::Opened { .. }), "{opened:?}");
    w.live_row("desk-1", Role::Desk, "desk", Some("surf-9"));
    let spawns_before = w.spawns().len();
    let focused = w.open_with(&desk_start());
    assert_eq!(
        focused,
        ConsoleOpened::Focused {
            session: "desk-1".to_owned()
        }
    );
    assert!(
        w.host.calls().contains(&"focus ws-desk surf-9".to_owned()),
        "{:?}",
        w.host.calls()
    );
    assert_eq!(w.spawns().len(), spawns_before, "no second desk");
}

#[test]
fn a_live_desk_with_no_surface_is_named_not_focused() {
    let mut w = world();
    w.live_row("desk-1", Role::Desk, "desk", None);
    let opened = w.open_with(&desk_start());
    assert_eq!(
        opened,
        ConsoleOpened::Running {
            session: "desk-1".to_owned()
        }
    );
    assert!(w.spawns().is_empty(), "{:?}", w.host.calls());
}

#[test]
fn new_starts_a_second_desk_titled_by_the_lowest_free_number() {
    let mut w = world();
    w.live_row("desk-1", Role::Desk, "desk", Some("surf-9"));
    let opened = w.open_with(&ConsoleStart {
        new: true,
        ..desk_start()
    });
    let ConsoleOpened::Opened { title, .. } = opened else {
        panic!("a second desk opens: {opened:?}");
    };
    assert_eq!(title, "desk-2");
    let live = live_sessions(&mut w.store, Role::Desk).unwrap();
    assert_eq!(next_title_of(&Profile::DESK, &live), "desk-2");
    assert_eq!(next_title_of(&Profile::CONSOLE, &live), "console");
}

#[test]
fn a_project_desk_runs_in_the_main_checkout_and_the_pane_carries_the_project() {
    let mut w = world();
    let main = w.with_project();
    w.open_with(&ConsoleStart {
        project: Some("demo".to_owned()),
        ..desk_start()
    });
    let spawns = w.spawns();
    assert!(
        spawns[0].contains(&format!(" desk in {main}")),
        "{spawns:?}"
    );
    let argv = w.host.panes().unwrap().first().unwrap().command.clone();
    assert!(argv.contains("--project demo"), "{argv}");
}

#[test]
fn an_unknown_project_names_the_known_ones_and_starts_nothing() {
    let mut w = world();
    w.with_project();
    let error = open(
        &w.home,
        &mut w.store,
        &w.host,
        Path::new(EXE),
        &ConsoleStart {
            project: Some("nope".to_owned()),
            ..desk_start()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("unknown project `nope`"), "{error}");
    assert!(error.contains("demo"), "{error}");
    assert_eq!(w.spawns().len(), 0);
}

#[test]
fn the_focus_finds_a_desk_by_its_session() {
    let mut w = world();
    w.live_row("desk-1", Role::Desk, "desk", Some("surf-9"));
    let focused = focus_session_of(&mut w.store, &w.host, Role::Desk, "desk-1").unwrap();
    assert_eq!(
        focused,
        ConsoleOpened::Focused {
            session: "desk-1".to_owned()
        }
    );
    let error = focus_session_of(&mut w.store, &w.host, Role::Console, "desk-1")
        .unwrap_err()
        .to_string();
    assert!(error.contains("no console runs"), "{error}");
}

fn argv_of(w: &World, start: &ConsoleStart) -> Vec<String> {
    launch_argv(
        &w.home,
        Path::new(EXE),
        start,
        &ClaudeLaunch {
            session_id: "s-1",
            resume: start.resume,
            name: "desk",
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
fn the_desk_launches_on_opus_high_in_auto_mode_with_every_tool_and_server() {
    let w = world();
    let argv = argv_of(&w, &desk_start());
    assert_eq!(after(&argv, "--model"), "opus", "{argv:?}");
    assert_eq!(after(&argv, "--effort"), "high", "{argv:?}");
    assert_eq!(after(&argv, "--permission-mode"), "auto", "{argv:?}");
    for flag in [
        "--tools",
        "--strict-mcp-config",
        "--mcp-config",
        "--allowedTools",
    ] {
        assert!(!argv.contains(&flag.to_owned()), "{flag} in {argv:?}");
    }
    assert!(
        after(&argv, "--settings").ends_with("desk/settings.json"),
        "{argv:?}"
    );
    assert_eq!(argv[argv.len() - 2], "--", "{argv:?}");
}

#[test]
fn the_launch_writes_the_pinned_settings_for_a_resume_outside_headwork() {
    let w = world();
    argv_of(
        &w,
        &ConsoleStart {
            model: Model::Sonnet,
            effort: Effort::Low,
            ..desk_start()
        },
    );
    let text = std::fs::read_to_string(w.home.root().join("desk/.claude/settings.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(settings["model"], "sonnet", "{text}");
    assert_eq!(settings["effortLevel"], "low", "{text}");
    assert_eq!(settings["permissions"]["defaultMode"], "auto", "{text}");
}

#[test]
fn a_project_desk_gets_the_pin_through_settings_and_nothing_in_the_checkout() {
    let w = world();
    let main = w.with_project();
    let argv = argv_of(
        &w,
        &ConsoleStart {
            project: Some("demo".to_owned()),
            ..desk_start()
        },
    );
    let settings = after(&argv, "--settings");
    assert!(settings.ends_with("desk/settings.json"), "{settings}");
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(text.contains("\"model\":\"opus\""), "{text}");
    assert!(text.contains("\"effortLevel\":\"high\""), "{text}");
    assert!(text.contains("\"defaultMode\":\"auto\""), "{text}");
    assert!(text.contains("headwork clean*"), "{text}");
    assert_eq!(
        argv.iter().filter(|arg| *arg == "--settings").count(),
        1,
        "{argv:?}"
    );
    assert!(
        !Path::new(&main).join(".claude").exists(),
        "no file lands in the checkout"
    );
}

#[test]
fn continue_resumes_with_the_same_model_effort_mode_and_flags() {
    let w = world();
    let fresh = argv_of(&w, &desk_start());
    let resumed = argv_of(
        &w,
        &ConsoleStart {
            resume: true,
            ..desk_start()
        },
    );
    assert_eq!(resumed[1], "--resume", "{resumed:?}");
    for flag in ["--model", "--effort", "--permission-mode"] {
        assert_eq!(after(&resumed, flag), after(&fresh, flag), "{flag}");
    }
}

#[test]
fn config_and_flag_override_the_built_in_model() {
    let start = ConsoleStart::desk_from_config(&DeskConfig {
        model: Model::Sonnet,
        effort: Effort::Low,
    });
    assert_eq!(start.role, Role::Desk);
    let w = world();
    let argv = argv_of(&w, &start);
    assert_eq!(after(&argv, "--model"), "sonnet", "{argv:?}");
    assert_eq!(after(&argv, "--effort"), "low", "{argv:?}");
    let flagged = argv_of(
        &w,
        &ConsoleStart {
            model: Model::Fable,
            effort: Effort::Max,
            ..start
        },
    );
    assert_eq!(after(&flagged, "--model"), "fable", "{flagged:?}");
    assert_eq!(after(&flagged, "--effort"), "max", "{flagged:?}");
    let default = ConsoleStart::desk_from_config(&DeskConfig::default());
    assert_eq!((default.model, default.effort), (Model::Opus, Effort::High));
}

#[test]
fn a_console_start_keeps_the_console_role_and_its_forward_only_flags() {
    let w = world();
    let argv = argv_of(&w, &ConsoleStart::default());
    assert_eq!(
        after(&argv, "--tools"),
        "AskUserQuestion,SendUserFile",
        "{argv:?}"
    );
    assert!(argv.contains(&"--strict-mcp-config".to_owned()), "{argv:?}");
}
