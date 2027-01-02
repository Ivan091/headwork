//! Spawn, the queue and the launcher's command against the fake host, a temporary home and a temporary git repo.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::close::close_surface_or_workspace;
use headwork::ops::launch::{StartMode, claude_command, exited};
use headwork::ops::place::IDLE_LABEL;
use headwork::ops::spawn::{Outcome, SpawnRequest, pump, pump_queue, spawn_shaped};
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::host::zellij::session_name;
use headwork_adapters::host::{PaneId, SurfaceId, Target, TerminalHost, WorkspaceId};
use headwork_core::backlog::BacklogDraft;
use headwork_core::config::ZellijSessions;
use headwork_core::{
    Actor, Config, Effort, Model, PermissionMode, PlaceKind, ProjectName, Role, SessionState, Slug,
    TaskRequest, TaskShape, TaskState,
};
use headwork_store::{EventFilter, NewSession, NewTask, PrSeen, Store};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
    shape: TaskShape<headwork_store::TaskId>,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world(worktree_new: &str) -> World {
    world_with(worktree_new, "")
}

fn world_with(worktree_new: &str, extra: &str) -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let extra = extra.replace("{MAIN}", &main_text);
    let text = format!(
        r#"[machine]

[project.demo]
main = "{main_text}"
worktree_new = "{worktree_new}"
worktree_remove = "builtin"
worktree_path = "{{main}}-{{slug}}"
deliver = "pr"
merge = "deliver"
main_only = ["probe"]
{extra}
"#
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    World {
        shape: if extra.contains("[leads]") {
            TaskShape::Lead
        } else {
            TaskShape::Plain
        },
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        brief,
    }
}

fn request<'a>(brief: &'a Path, slug: &str, in_main: bool) -> SpawnRequest<'a> {
    SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: if in_main { "probe" } else { "task" }.to_owned(),
            model: Some(Model::Haiku),
            effort: Some(Effort::High),
            in_main,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: None,
    }
}

impl World {
    fn spawn(
        &mut self,
        slug: &str,
        in_main: bool,
    ) -> (headwork_store::Task, Vec<headwork::ops::spawn::Pumped>) {
        let request = request(&self.brief, slug, in_main);
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        spawn_shaped(&mut self.store, &env, &request, self.shape).unwrap()
    }
}

#[test]
fn a_spawn_stores_its_holds_before_the_queue_pump_and_a_second_one_waits() {
    let mut w = world("builtin");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let mut first = request(&w.brief, "first", false);
    first.holds = headwork_core::backlog::TaskHolds::new(true, Some("sand"));
    let (first, _) = spawn_shaped(&mut w.store, &env, &first, w.shape).unwrap();
    assert_ne!(first.state, TaskState::Queued, "the first starts");
    let mut second = request(&w.brief, "second", false);
    second.holds = headwork_core::backlog::TaskHolds::new(false, Some("sand"));
    let (second, pumped) = spawn_shaped(&mut w.store, &env, &second, w.shape).unwrap();
    assert_eq!(second.state, TaskState::Queued, "held by the first");
    assert!(
        pumped.iter().any(|line| matches!(
            &line.outcome,
            Outcome::Waiting { reason } if reason.contains("start-held")
        )),
        "{pumped:?}"
    );
}

#[test]
fn the_brief_holds_the_task_only_because_the_plugin_brings_the_rules() {
    let mut w = world("builtin");
    let (bare, _) = w.spawn("bare", false);
    let brief = std::fs::read_to_string(w.home.brief_path(&bare.name)).unwrap();
    assert_eq!(brief, "# Task\n\nSay ready.\n", "{brief}");
}

#[test]
fn spawn_refuses_to_overwrite_a_different_brief_and_accepts_the_same_text() {
    let mut w = world("builtin");
    let path = w.home.brief_path(&headwork_core::TaskName::new(
        ProjectName::new("demo").unwrap(),
        Slug::new("kept").unwrap(),
    ));
    let real = "# Real\n\nAn ended task's brief.\n";
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, real).unwrap();
    let pointer = w.brief.with_file_name("pointer.md");
    std::fs::write(&pointer, "# Pointer\n\nSee elsewhere.\n").unwrap();
    let request = request(&pointer, "kept", false);
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let refused = spawn_shaped(&mut w.store, &env, &request, TaskShape::Plain).unwrap_err();
    assert!(
        refused.to_string().contains("already exists") && refused.to_string().contains("new slug"),
        "{refused}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        real,
        "the real brief is untouched"
    );
    assert!(w.store.find_task("demo-kept").unwrap().is_none(), "no task");

    let stale = w.home.brief_path(&headwork_core::TaskName::new(
        ProjectName::new("demo").unwrap(),
        Slug::new("stale").unwrap(),
    ));
    std::fs::write(&stale, std::fs::read_to_string(&w.brief).unwrap()).unwrap();
    let (second, _) = w.spawn("stale", false);
    assert!(
        std::fs::read_to_string(w.home.brief_path(&second.name))
            .unwrap()
            .starts_with("# Task"),
        "a leftover file with the same text is accepted"
    );
}

#[test]
fn spawn_makes_the_worktree_the_workspace_and_the_launcher_pane() {
    let mut w = world("builtin");
    let (task, pumped) = w.spawn("sand", false);
    assert_eq!(task.state, TaskState::Spawning, "started at once");
    assert!(
        matches!(
            pumped.first().map(|p| &p.outcome),
            Some(Outcome::Started { .. })
        ),
        "{pumped:?}"
    );
    let worktree = w.dir.path().join("demo-sand");
    assert!(worktree.is_dir(), "the worktree exists");
    assert_eq!(
        w.store.worktree_of(task.id).unwrap().unwrap().branch,
        "sand",
        "worktree recorded"
    );
    let brief = w.home.brief_path(&task.name);
    assert!(
        std::fs::read_to_string(&brief)
            .unwrap()
            .contains("Say ready."),
        "brief copied"
    );
    let calls = w.host.calls();
    assert_eq!(calls[..2], ["ping", "new-workspace demo"], "{calls:?}");
    assert_eq!(
        w.host.groups(),
        [(Some("demo".to_owned()), "demo".to_owned())],
        "a plain task's workspace belongs to its project"
    );
    assert!(
        calls
            .get(2)
            .unwrap()
            .starts_with("spawn ws-1 demo/sand in ")
            && calls.get(2).unwrap().ends_with(" pane pane-2"),
        "{calls:?}"
    );
    let pane = w.host.panes().unwrap().into_iter().next().unwrap();
    let session = w.store.session_of(task.id).unwrap().unwrap();
    assert!(
        pane.command.starts_with(&format!(
            "S:/bin/headwork.exe launch --task {} --session {} --home ",
            task.id, session.id
        )),
        "{}",
        pane.command
    );
    assert_eq!(
        session.state,
        SessionState::Starting,
        "starting until the launcher runs"
    );
    assert_eq!(session.rc_name, "sand", "the shown name is the slug");
    assert_eq!(
        session.host_surface.as_deref(),
        Some(pane.surface.as_str()),
        "surface"
    );
    assert_eq!(session.id.len(), 36, "a uuid session id");
}

#[test]
fn main_checkout_tasks_need_no_worktree_and_share_the_workspace() {
    let mut w = world("builtin");
    w.spawn("sand", false);
    let (probe, _) = w.spawn("probe", true);
    assert_eq!(probe.state, TaskState::Spawning, "started");
    assert!(
        w.store.worktree_of(probe.id).unwrap().is_none(),
        "no worktree"
    );
    let calls = w.host.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("new-workspace"))
            .count(),
        1,
        "one workspace per project: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c.starts_with("split ")),
        "the second child gets a pane of its own: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .rfind(|c| !c.starts_with("rename-surface"))
            .unwrap()
            .ends_with(" replace"),
        "{calls:?}"
    );
}

#[test]
fn a_failing_worktree_command_fails_the_task_and_logs_why() {
    let mut w = world("echo cannot make {slug} >&2; exit 4");
    let (task, pumped) = w.spawn("sand", false);
    assert_eq!(task.state, TaskState::Failed, "nothing was started");
    assert!(
        matches!(pumped.first().map(|p| &p.outcome), Some(Outcome::Failed { error }) if error.contains("cannot make sand")),
        "{pumped:?}"
    );
    let events = w
        .store
        .events(EventFilter {
            task: Some(task.id),
            limit: 20,
        })
        .unwrap();
    assert!(events.iter().any(|e| e.kind == "launch-error"), "logged");
    assert!(
        w.host.calls().iter().all(|c| !c.starts_with("spawn")),
        "no pane"
    );
}

#[test]
fn a_slug_another_projects_live_task_has_is_shown_with_its_project() {
    let mut w = world_with(
        "builtin",
        r#"
[project.other]
main = "{MAIN}"
worktree_new = "builtin"
worktree_remove = "builtin"
worktree_path = "{main}-other-{slug}"
deliver = "pr"
merge = "deliver"
main_only = ["probe"]
"#,
    );
    let mut first = request(&w.brief, "cars", true);
    first.request.project = ProjectName::new("other").unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let (other, _) = spawn_shaped(&mut w.store, &env, &first, w.shape).unwrap();
    let (demo, _) = w.spawn("cars", false);
    let shown = |task: &headwork_store::Task| w.store.session_of(task.id).unwrap().unwrap().rc_name;
    assert_eq!(shown(&other), "cars", "the first keeps the bare slug");
    assert_eq!(shown(&demo), "demo-cars", "the clash shows the full name");
}

#[test]
fn the_launcher_names_claude_after_the_stored_rc_name_not_the_task_name() {
    let mut w = world("builtin");
    let (task, _) = w.spawn("sand", false);
    let mut session = w.store.session_of(task.id).unwrap().unwrap();
    session.rc_name = "kept-name".to_owned();
    let dir = w.dir.path().join("demo-sand");
    let command = claude_command(
        &w.home,
        &w.config,
        &task,
        &session,
        &dir,
        Path::new(EXE),
        StartMode::New,
    )
    .unwrap();
    let args: Vec<String> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let at = |flag: &str| {
        let index = args.iter().position(|arg| arg == flag).unwrap();
        args[index + 1].clone()
    };
    assert_eq!(at("-n"), "kept-name", "{args:?}");
    assert_eq!(at("--remote-control"), "kept-name", "{args:?}");
}

#[test]
fn the_launcher_starts_claude_with_identity_name_model_and_mode() {
    let mut w = world("builtin");
    let (task, _) = w.spawn("sand", false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let dir = w.dir.path().join("demo-sand");
    let command = claude_command(
        &w.home,
        &w.config,
        &task,
        &session,
        &dir,
        Path::new(EXE),
        StartMode::New,
    )
    .unwrap();
    assert_eq!(command.get_program(), "claude", "program");
    assert!(
        command
            .get_envs()
            .all(|(name, _)| !name.eq_ignore_ascii_case("PATH")),
        "PATH is left alone outside an eval home"
    );
    let args: Vec<String> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let plugin = format!("{}/plugin", w.home.root().display()).replace('\\', "/");
    let settings = format!("{plugin}/settings.json");
    let expected_start = [
        "--session-id",
        session.id.as_str(),
        "--remote-control",
        "sand",
        "-n",
        "sand",
        "--model",
        "haiku",
        "--permission-mode",
        "auto",
        "--effort",
        "high",
        "--plugin-dir",
        plugin.as_str(),
        "--settings",
        settings.as_str(),
        "--",
    ];
    assert_eq!(args.get(..17).unwrap(), expected_start, "{args:?}");
    assert!(
        args.last()
            .unwrap()
            .starts_with("You are the worker session demo-sand. Read your brief at "),
        "{args:?}"
    );
    let envs: Vec<(String, String)> = command
        .get_envs()
        .filter_map(|(k, v)| {
            Some((
                k.to_string_lossy().into_owned(),
                v?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    for (key, value) in [
        ("HEADWORK_SESSION", session.id.clone()),
        ("HEADWORK_ROLE", "worker".to_owned()),
        ("HEADWORK_TASK", task.id.to_string()),
        ("HEADWORK_EXE", EXE.to_owned()),
    ] {
        assert!(envs.contains(&(key.to_owned(), value)), "{key} in {envs:?}");
    }
    assert!(
        std::env::var_os("FORCE_HYPERLINK").is_some()
            || envs.contains(&("FORCE_HYPERLINK".to_owned(), "1".to_owned())),
        "FORCE_HYPERLINK in {envs:?}"
    );
    assert_eq!(command.get_current_dir(), Some(dir.as_path()), "cwd");
}

#[test]
fn exited_ends_the_session_and_leaves_a_task_that_never_got_going_spawning() {
    let mut w = world("builtin");
    let (task, _) = w.spawn("sand", false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.store.session_launched(&session.id, 1, 2, "job").unwrap();
    exited(&w.home, &session.id, Some(task.id), Some(3), 1).unwrap();
    let row = w.store.session_of(task.id).unwrap().unwrap();
    assert_eq!(
        row.state,
        SessionState::Gone,
        "a failing exit with no user reason is lost"
    );
    assert_eq!(row.exit_code, Some(3), "with claude's exit code");
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        TaskState::Spawning,
        "left for the tick to start once more"
    );
}

#[test]
fn the_exited_command_does_the_launchers_exit_work() {
    let mut w = world("builtin");
    let (task, _) = w.spawn("sand", false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.store.session_launched(&session.id, 1, 2, "job").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args([
            "exited",
            "--session",
            &session.id,
            "--launcher-pid",
            "1",
            "--code",
            "-1",
            "--task",
        ])
        .arg(task.id.to_string())
        .arg("--home")
        .arg(w.home.root())
        .env("HEADWORK_CLAUDE_JSON", w.home.root().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", w.home.root().join(".claude"))
        .output_logged()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let row = w.store.session_of(task.id).unwrap().unwrap();
    assert_eq!(
        (row.state, row.exit_code),
        (SessionState::Gone, Some(-1)),
        "gone with a negative code"
    );
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        TaskState::Spawning,
        "left for the tick to start once more"
    );
}

fn surface_of(w: &World, task: &headwork_store::Task) -> String {
    w.store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap()
}

fn layout_of(w: &World) -> Vec<(usize, f64, f64)> {
    let workspace = w.host.workspaces().unwrap().into_iter().next().unwrap().id;
    w.host
        .layout(&workspace)
        .unwrap()
        .cells()
        .into_iter()
        .map(|cell| (cell.surfaces.len(), cell.width, cell.height))
        .collect()
}

fn env(w: &World) -> Env<'_> {
    Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    }
}

fn release(w: &World, task: &headwork_store::Task) {
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let workspace = session.host_workspace.map(WorkspaceId);
    close_surface_or_workspace(
        &env(w),
        task.shape,
        workspace.as_ref(),
        &SurfaceId(surface_of(w, task)),
    )
    .unwrap();
}

#[test]
fn four_workers_split_into_four_panes_and_the_fifth_stacks_as_a_tab() {
    let mut w = world("builtin");
    let tasks: Vec<_> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|slug| w.spawn(&format!("task-{slug}"), false).0)
        .collect();
    let places: Vec<_> = tasks
        .iter()
        .map(|task| {
            let session = w.store.session_of(task.id).unwrap().unwrap();
            (session.host_place, session.host_pane)
        })
        .collect();
    let kinds: Vec<_> = places.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(
        kinds,
        [
            Some(PlaceKind::Pane),
            Some(PlaceKind::Pane),
            Some(PlaceKind::Pane),
            Some(PlaceKind::Pane),
            Some(PlaceKind::Tab),
        ],
        "four panes, then a tab"
    );
    let mut panes: Vec<_> = places
        .iter()
        .take(4)
        .map(|(_, pane)| pane.clone())
        .collect();
    panes.dedup();
    assert_eq!(panes.len(), 4, "four different panes: {places:?}");
    assert_eq!(
        layout_of(&w),
        [(1, 0.5, 0.5), (1, 0.5, 0.5), (1, 0.5, 0.5), (2, 0.5, 0.5)],
        "a grid of four equal quarters, the fifth worker a tab of the last"
    );
    let calls = w.host.calls();
    let splits: Vec<&String> = calls.iter().filter(|c| c.starts_with("split")).collect();
    assert_eq!(
        splits.len(),
        3,
        "one split per worker after the first: {calls:?}"
    );
    assert!(
        splits.first().unwrap().ends_with(" down")
            && splits.last().unwrap().starts_with("split-pane "),
        "top and bottom first, the bottom half split last: {splits:?}"
    );
}

fn spawned_placeholders(w: &World) -> usize {
    w.host
        .calls()
        .iter()
        .filter(|c| c.starts_with("spawn ") && c.contains(" headwork:free in "))
        .count()
}

#[test]
fn three_workers_close_one_by_one_and_leave_no_pane() {
    let mut w = world("builtin");
    let tasks: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|slug| w.spawn(&format!("task-{slug}"), false).0)
        .collect();
    assert_eq!(layout_of(&w).len(), 3, "three panes");
    let mut left = Vec::new();
    for task in &tasks {
        release(&w, task);
        left.push(
            w.host
                .workspaces()
                .unwrap()
                .first()
                .map_or(0, |_| layout_of(&w).len()),
        );
    }
    assert_eq!(left, [2, 1, 0], "each close takes its pane away");
    assert!(
        w.host.workspaces().unwrap().is_empty(),
        "the workspace closed"
    );
    assert_eq!(spawned_placeholders(&w), 0, "{:?}", w.host.calls());
}

#[test]
fn a_close_beside_a_busy_pane_leaves_no_placeholder_and_the_next_spawn_splits_again() {
    let mut w = world("builtin");
    let tasks: Vec<_> = ["a", "b", "c", "d"]
        .iter()
        .map(|slug| w.spawn(&format!("task-{slug}"), false).0)
        .collect();
    let gone = tasks.get(1).unwrap();
    let pane = w.store.session_of(gone.id).unwrap().unwrap().host_pane;
    release(&w, gone);
    let ended = w.store.session_of(gone.id).unwrap().unwrap().id;
    w.store.session_ended(&ended, Some(0)).unwrap();
    assert_eq!(layout_of(&w).len(), 3, "its pane is gone, three stay");
    assert_eq!(spawned_placeholders(&w), 0, "{:?}", w.host.calls());
    let splits = |w: &World| {
        w.host
            .calls()
            .iter()
            .filter(|c| c.starts_with("split"))
            .count()
    };
    let before = splits(&w);
    let (next, _) = w.spawn("task-e", false);
    let session = w.store.session_of(next.id).unwrap().unwrap();
    assert_eq!(
        session.host_place,
        Some(PlaceKind::Pane),
        "a pane of its own"
    );
    assert_ne!(session.host_pane, pane, "a new pane, not the closed one");
    assert_eq!(
        splits(&w),
        before + 1,
        "it split again: {:?}",
        w.host.calls()
    );
    assert_eq!(layout_of(&w).len(), 4, "four panes again");
}

#[test]
fn a_placeholder_an_older_build_left_is_closed() {
    let mut w = world("builtin");
    let (a, _) = w.spawn("task-a", false);
    let (b, _) = w.spawn("task-b", false);
    let workspace = w.host.workspaces().unwrap().into_iter().next().unwrap().id;
    let pane = w
        .store
        .session_of(b.id)
        .unwrap()
        .unwrap()
        .host_pane
        .unwrap();
    let placeholder = w
        .host
        .spawn(
            &workspace,
            Path::new("."),
            IDLE_LABEL,
            &[EXE.to_owned(), "idle".to_owned(), "demo".to_owned()],
            &Target::Pane {
                pane: PaneId(pane),
                replace_tab: false,
            },
        )
        .unwrap();
    release(&w, &b);
    assert!(
        w.host
            .calls()
            .contains(&format!("close-surface {}", placeholder.surface)),
        "{:?}",
        w.host.calls()
    );
    assert_eq!(
        layout_of(&w).len(),
        1,
        "only the first worker's pane is left"
    );
    release(&w, &a);
    assert!(
        w.host.workspaces().unwrap().is_empty(),
        "the workspace closed"
    );
}

#[test]
fn the_workspace_closes_with_its_last_worker() {
    let mut w = world("builtin");
    let (a, _) = w.spawn("task-a", false);
    let (b, _) = w.spawn("task-b", false);
    release(&w, &b);
    assert_eq!(w.host.workspaces().unwrap().len(), 1, "a worker is left");
    release(&w, &a);
    assert!(
        w.host.workspaces().unwrap().is_empty(),
        "shells hold no session: {:?}",
        w.host.calls()
    );
}

#[test]
fn a_free_pane_the_user_left_is_used_before_splitting() {
    let mut w = world("builtin");
    let (first, _) = w.spawn("task-a", false);
    let workspace = w.host.workspaces().unwrap().into_iter().next().unwrap().id;
    let (pane, _shell) = w
        .host
        .split(&SurfaceId(surface_of(&w, &first)), false)
        .unwrap();
    let (second, _) = w.spawn("task-b", false);
    let session = w.store.session_of(second.id).unwrap().unwrap();
    assert_eq!(
        session.host_pane.as_deref(),
        Some(pane.as_str()),
        "the user's pane"
    );
    let calls = w.host.calls();
    assert_eq!(
        calls.iter().filter(|c| c.starts_with("split ")).count(),
        1,
        "only the user's split: {calls:?}"
    );
    let replaced = format!("pane {pane} replace");
    assert!(
        calls
            .iter()
            .rfind(|c| !c.starts_with("rename-surface"))
            .unwrap()
            .ends_with(&replaced),
        "its lone shell is replaced: {calls:?}"
    );
    assert_eq!(
        w.host.layout(&workspace).unwrap().cells().len(),
        2,
        "two panes"
    );
}

#[test]
fn a_split_that_lands_elsewhere_is_closed_and_the_child_stacks() {
    let mut w = world("builtin");
    w.spawn("task-a", false);
    w.spawn("task-b", false);
    w.host.stray_splits();
    let (third, _) = w.spawn("task-c", false);
    let calls = w.host.calls();
    let stray = calls
        .iter()
        .position(|c| c.ends_with(" elsewhere"))
        .unwrap();
    assert!(
        calls.get(stray + 1).unwrap().starts_with("close-pane "),
        "the stray pane is closed: {calls:?}"
    );
    let session = w.store.session_of(third.id).unwrap().unwrap();
    assert_eq!(session.host_place, Some(PlaceKind::Tab), "stacked");
    assert_eq!(layout_of(&w).len(), 2, "still two panes");
}

#[test]
fn tabs_mode_keeps_one_pane() {
    let mut w = world_with("builtin", "\n[layout]\nmode = \"tabs\"\n");
    for slug in ["a", "b", "c"] {
        w.spawn(&format!("task-{slug}"), false);
    }
    let calls = w.host.calls();
    assert!(calls.iter().all(|c| !c.starts_with("split ")), "{calls:?}");
    let spawns: Vec<&String> = calls.iter().filter(|c| c.starts_with("spawn ")).collect();
    assert!(
        spawns.first().unwrap().ends_with(" pane pane-2 replace"),
        "{spawns:?}"
    );
    assert!(
        spawns.iter().skip(1).all(|c| c.ends_with(" tab")),
        "{spawns:?}"
    );
    assert_eq!(layout_of(&w), [(3, 1.0, 1.0)], "three tabs in one pane");
}

#[test]
fn a_limit_of_two_panes_stacks_the_third() {
    let mut w = world_with("builtin", "\n[layout]\npanes = 2\n");
    for slug in ["a", "b", "c"] {
        w.spawn(&format!("task-{slug}"), false);
    }
    assert_eq!(
        layout_of(&w),
        [(1, 0.5, 1.0), (2, 0.5, 1.0)],
        "two panes side by side, the third a tab"
    );
}

#[test]
fn workspaces_mode_gives_each_worker_a_workspace() {
    let mut w = world_with(
        "builtin",
        "
[layout]
mode = \"workspaces\"
",
    );
    for slug in ["a", "b"] {
        w.spawn(&format!("task-{slug}"), false);
    }
    let calls = w.host.calls();
    assert!(calls.iter().all(|c| !c.starts_with("split ")), "{calls:?}");
    let created: Vec<&String> = calls
        .iter()
        .filter(|c| c.starts_with("new-workspace "))
        .collect();
    assert_eq!(created.len(), 2, "a workspace per task: {calls:?}");
    assert!(
        created.iter().all(|c| c.starts_with("new-workspace task-")),
        "named after the shown name: {created:?}"
    );
}

#[test]
fn a_pane_is_titled_with_the_shown_name_when_it_opens() {
    let mut w = world("builtin");
    let (task, _) = w.spawn("sand", false);
    let surface = surface_of(&w, &task);
    assert!(
        w.host
            .calls()
            .contains(&format!("rename-surface {surface} sand")),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn retitle_sets_every_live_pane_or_the_one_named_and_follows_the_layout_template() {
    let mut w = world_with("builtin", "");
    let (sand, _) = w.spawn("sand", false);
    let (dune, _) = w.spawn("dune", false);
    w.config.layout.title = "{role}|{effort}|{model}|{name}".to_owned();
    let (all, failed) = headwork::ops::title::retitle(&w.store, &env(&w), None).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
    let titles: Vec<&str> = all.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(
        titles,
        ["worker|high|haiku|demo-sand", "worker|high|haiku|demo-dune"],
        "all live tasks"
    );
    let (one, _) = headwork::ops::title::retitle(&w.store, &env(&w), Some(&dune)).unwrap();
    assert_eq!(one.len(), 1, "one task");
    assert_eq!(
        one.first().unwrap().surface,
        surface_of(&w, &dune),
        "its surface"
    );
    assert_ne!(
        surface_of(&w, &sand),
        surface_of(&w, &dune),
        "distinct panes"
    );
}

#[test]
fn a_spawn_without_an_effort_stores_the_level_the_settings_give_its_model() {
    let mut w = world("builtin");
    let settings = w.dir.path().join("demo").join(".claude");
    std::fs::create_dir(&settings).unwrap();
    std::fs::write(
        settings.join("settings.json"),
        r#"{"effortLevel": "xhigh"}"#,
    )
    .unwrap();
    let mut request = request(&w.brief, "sand", false);
    request.request.effort = None;
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let (task, _) = spawn_shaped(&mut w.store, &env, &request, TaskShape::Plain).unwrap();
    assert_eq!(
        task.effort,
        Some(Effort::Xhigh),
        "the project's setting is stored"
    );
    let surface = surface_of(&w, &task);
    assert!(
        w.host
            .calls()
            .contains(&format!("rename-surface {surface} sand")),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn a_spawn_naming_no_model_or_effort_takes_the_flag_table_s() {
    let mut w = world("builtin");
    let settings = w.dir.path().join("demo").join(".claude");
    std::fs::create_dir(&settings).unwrap();
    std::fs::write(settings.join("settings.json"), r#"{"effortLevel": "low"}"#).unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let decision = Some(headwork_core::FlagDecision {
        decided_by: headwork_core::DecidedBy::User,
        reason: String::new(),
    });
    let mut strict = request(&w.brief, "strict", false);
    strict.request.model = None;
    strict.request.effort = None;
    strict.request.review = Some(headwork_core::review::Level::Strict);
    strict.request.decision.clone_from(&decision);
    let (task, _) = spawn_shaped(&mut w.store, &env, &strict, TaskShape::Plain).unwrap();
    assert_eq!(
        (task.model, task.effort),
        (Model::Opus, Some(Effort::High)),
        "level 3: Opus at high effort, over the settings"
    );
    let mut light = request(&w.brief, "light", false);
    light.request.model = None;
    light.request.effort = None;
    light.request.review = Some(headwork_core::review::Level::Light);
    light.request.decision = decision;
    let (task, _) = spawn_shaped(&mut w.store, &env, &light, TaskShape::Plain).unwrap();
    assert_eq!(
        (task.model, task.effort),
        (w.config.models.default, Some(Effort::Low)),
        "level 1: the default model at the effort the settings give"
    );
}

fn trust_events(w: &World) -> Vec<(String, String)> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .filter(|e| e.kind.starts_with("trust-"))
        .map(|e| (e.kind, e.data.to_string()))
        .collect()
}

#[test]
fn spawn_trusts_the_main_checkout_once_and_nothing_else() {
    let mut w = world("builtin");
    let file = w.home.claude_json().to_path_buf();
    std::fs::write(
        &file,
        r#"{"oauthAccount":{"token":"t"},"projects":{"S:/Elsewhere":{"hasTrustDialogAccepted":false}}}"#,
    )
    .unwrap();
    let main =
        headwork_adapters::trust::project_key(&w.dir.path().join("demo").display().to_string());
    let (task, _) = w.spawn("sand", false);
    assert_eq!(task.state, TaskState::Spawning, "started");
    let state: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        state["projects"][&main]["hasTrustDialogAccepted"], true,
        "main trusted"
    );
    assert_eq!(
        state["projects"]["S:/Elsewhere"]["hasTrustDialogAccepted"], false,
        "other key untouched"
    );
    assert_eq!(state["oauthAccount"]["token"], "t", "the rest kept");
    assert_eq!(
        state["projects"].as_object().unwrap().len(),
        2,
        "no worktree key, no broader key"
    );
    let events = trust_events(&w);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "trust-granted", "logged");
    assert!(events[0].1.contains(&main), "names the path: {events:?}");
    assert!(!events[0].1.contains("oauth"), "no contents: {events:?}");
    w.spawn("dune", false);
    assert_eq!(
        trust_events(&w).len(),
        1,
        "trusted already: nothing written or logged"
    );
}

#[test]
fn a_state_file_that_cannot_be_read_is_logged_and_the_spawn_goes_on() {
    let mut w = world("builtin");
    std::fs::write(w.home.claude_json(), "{ not json").unwrap();
    let (task, _) = w.spawn("sand", false);
    assert_eq!(task.state, TaskState::Spawning, "started anyway");
    let events = trust_events(&w);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "trust-error", "logged");
    assert_eq!(
        std::fs::read_to_string(w.home.claude_json()).unwrap(),
        "{ not json",
        "untouched"
    );
}

fn try_spawn(
    w: &mut World,
    brief: &str,
    slug: &str,
    in_main: bool,
) -> anyhow::Result<(headwork_store::Task, Vec<headwork::ops::spawn::Pumped>)> {
    std::fs::write(&w.brief, brief)?;
    let request = request(&w.brief, slug, in_main);
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    spawn_shaped(&mut w.store, &env, &request, TaskShape::Plain)
}

const PUBLISH: &str = "user_only = [\"scripts/publish.sh\"]";

#[test]
fn a_worktree_brief_naming_a_user_only_command_is_refused() {
    let mut w = world_with("builtin", PUBLISH);
    let error = try_spawn(
        &mut w,
        "Then run `scripts/publish.sh --all`.\n",
        "sand",
        false,
    )
    .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("`scripts/publish.sh`"),
        "names the command: {text}"
    );
    assert!(
        text.contains("`--kind probe --main`"),
        "names the main-only kind: {text}"
    );
    assert!(
        w.store.find_task("demo-sand").unwrap().is_none(),
        "no task was made"
    );
    let (task, _) = try_spawn(&mut w, "Never run publishing yourself.\n", "sand", false).unwrap();
    assert_eq!(task.state, TaskState::Spawning, "prose names no command");
    let (task, _) = try_spawn(
        &mut w,
        "Fix the thumbnail. Never run `scripts/publish.sh --all`; the user does.\n",
        "forbid",
        false,
    )
    .unwrap();
    assert_eq!(
        task.state,
        TaskState::Spawning,
        "a forbidden command names nothing"
    );
}

#[test]
fn the_main_checkout_refusal_names_the_main_only_kinds() {
    let mut w = world("builtin");
    let mut request = request(&w.brief, "sand", true);
    request.request.kind = "publish".to_owned();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let error = spawn_shaped(&mut w.store, &env, &request, TaskShape::Plain).unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("kind `publish` is not main-only")
            && text.contains("the main-only kinds are `probe`"),
        "{text}"
    );
}

const LEADS: &str = "
[leads]
enabled = true
";

impl World {
    fn part(&mut self, lead: &headwork_store::Task, part: &str) -> headwork_store::Task {
        let slug = format!("{}-{part}", lead.slug());
        let new = NewTask {
            loop_spec: None,
            request: request(&self.brief, &slug, false).request,
            brief_path: self.brief.display().to_string(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: TaskShape::Part { parent: lead.id },
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        let task = self
            .store
            .create_task(&self.config, &new, Actor::Worker)
            .unwrap();
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        pump(&mut self.store, &env).unwrap();
        self.store.task(task.id).unwrap()
    }
}

fn workspace_of(w: &World, task: &headwork_store::Task) -> String {
    w.store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_workspace
        .unwrap()
}

#[test]
fn a_lead_opens_full_screen_in_a_workspace_of_its_own_whatever_the_layout_mode() {
    let mut w = world_with("builtin", LEADS);
    let (lead, _) = w.spawn("plan", false);
    let (other, _) = w.spawn("dune", false);
    assert_eq!(lead.shape, TaskShape::Lead, "a lead");
    let calls = w.host.calls();
    assert!(calls.iter().all(|c| !c.starts_with("split ")), "{calls:?}");
    assert!(
        calls.contains(&"new-workspace plan".to_owned())
            && calls.contains(&"new-workspace dune".to_owned()),
        "a workspace per lead, titled with its shown name, though the mode is panes: {calls:?}"
    );
    assert!(
        w.host
            .groups()
            .contains(&(Some("demo".to_owned()), "plan".to_owned())),
        "a lead's workspace belongs to its project: {:?}",
        w.host.groups()
    );
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("spawn ws-1 demo/plan in ")
                && c.ends_with(" pane pane-2 replace")),
        "the lead replaces the fresh shell: {calls:?}"
    );
    let row = w.store.session_of(lead.id).unwrap().unwrap();
    assert_eq!(row.host_place, Some(PlaceKind::Pane), "a pane of its own");
    assert_ne!(
        workspace_of(&w, &lead),
        workspace_of(&w, &other),
        "never shared"
    );
}

#[test]
fn a_part_opens_as_a_tab_of_its_leads_workspace_titled_with_the_part_only() {
    let mut w = world_with("builtin", LEADS);
    let (lead, _) = w.spawn("plan", false);
    let review = w.part(&lead, "review");
    let render = w.part(&lead, "render");
    assert_eq!(review.state, TaskState::Spawning, "started");
    let workspace = workspace_of(&w, &lead);
    assert_eq!(workspace_of(&w, &review), workspace, "the lead's workspace");
    assert_eq!(workspace_of(&w, &render), workspace, "the lead's workspace");
    let calls = w.host.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("new-workspace "))
            .count(),
        1,
        "a part opens no workspace: {calls:?}"
    );
    assert!(
        calls.iter().any(
            |c| c.starts_with(&format!("spawn {workspace} demo/plan-review in "))
                && c.ends_with(" tab")
        ),
        "a new tab: {calls:?}"
    );
    let row = w.store.session_of(review.id).unwrap().unwrap();
    assert_eq!(row.host_place, Some(PlaceKind::Tab), "a tab");
    assert_eq!(row.rc_name, "plan-review", "the shown name is the slug");
    let surface = surface_of(&w, &review);
    assert!(
        calls.contains(&format!("rename-surface {surface} review")),
        "the tab shows the part: {calls:?}"
    );
    let surfaces = w.host.surfaces(&WorkspaceId(workspace)).unwrap();
    assert_eq!(
        surfaces.len(),
        3,
        "the lead and two parts as tabs: {surfaces:?}"
    );
}

#[test]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "the placeholders are the config template's own, not format arguments"
)]
fn the_role_names_the_kind_of_session_in_a_pane_title() {
    let mut w = world_with(
        "builtin",
        "
[leads]
enabled = true
part_title = \"{role}:{part}\"
",
    );
    w.config.layout.title = "{role}:{name}".to_owned();
    let (lead, _) = w.spawn("plan", false);
    let part = w.part(&lead, "build");
    let mut reviewer = w.part(&lead, "check");
    reviewer.kind = "review".to_owned();
    let mut plain = lead.clone();
    plain.shape = TaskShape::Plain;
    let titles: Vec<String> = [&lead, &part, &reviewer, &plain]
        .iter()
        .map(|task| headwork::ops::title::title_of(&w.store, &env(&w), task).unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "lead:demo-plan",
            "part:build",
            "reviewer:check",
            "worker:demo-plan"
        ],
        "lead, part, reviewer and plain worker"
    );
}

#[test]
fn part_title_follows_its_template_and_retitle_covers_part_tabs() {
    let mut w = world_with(
        "builtin",
        "
[leads]
enabled = true
part_title = \"{part}|{name}|{model}\"
",
    );
    let (lead, _) = w.spawn("plan", false);
    let review = w.part(&lead, "review");
    let (all, failed) = headwork::ops::title::retitle(&w.store, &env(&w), None).unwrap();
    assert!(failed.is_empty(), "{failed:?}");
    let titles: Vec<(&str, &str)> = all
        .iter()
        .map(|item| (item.name.as_str(), item.title.as_str()))
        .collect();
    assert_eq!(
        titles,
        [
            ("demo-plan", "plan"),
            ("demo-plan-review", "review|demo-plan-review|haiku")
        ],
        "the lead keeps [layout] title, the part [leads] part_title"
    );
    assert_eq!(
        all.get(1).unwrap().surface,
        surface_of(&w, &review),
        "the part's tab"
    );
}

#[test]
fn a_part_finds_its_leads_workspace_by_title_when_the_recorded_id_is_gone() {
    let mut w = world_with("builtin", LEADS);
    let (lead, _) = w.spawn("plan", false);
    let row = w.store.session_of(lead.id).unwrap().unwrap();
    w.store
        .set_session_place(
            &row.id,
            &headwork_store::Place {
                workspace: "ws-gone",
                surface: row.host_surface.as_deref().unwrap(),
                pane: row.host_pane.as_deref(),
                kind: row.host_place,
            },
            Actor::User,
        )
        .unwrap();
    let review = w.part(&lead, "review");
    assert_eq!(review.state, TaskState::Spawning, "started");
    assert_eq!(
        workspace_of(&w, &review),
        "ws-1",
        "the workspace titled plan"
    );
}

#[test]
fn a_part_finds_its_leads_workspace_titled_with_the_old_long_name_when_the_recorded_id_is_gone() {
    let mut w = world_with("builtin", LEADS);
    let (lead, _) = w.spawn("plan", false);
    let row = w.store.session_of(lead.id).unwrap().unwrap();
    w.host
        .retitle_workspace(&WorkspaceId(workspace_of(&w, &lead)), "demo-plan");
    w.store
        .set_session_place(
            &row.id,
            &headwork_store::Place {
                workspace: "ws-gone",
                surface: row.host_surface.as_deref().unwrap(),
                pane: row.host_pane.as_deref(),
                kind: row.host_place,
            },
            Actor::User,
        )
        .unwrap();
    let review = w.part(&lead, "review");
    assert_eq!(review.state, TaskState::Spawning, "started");
    assert_eq!(
        workspace_of(&w, &review),
        "ws-1",
        "the long-titled workspace"
    );
}

const WORKSPACES: &str = "
[layout]
mode = \"workspaces\"
";

fn workspace_titles(w: &World) -> Vec<String> {
    w.host
        .groups()
        .into_iter()
        .map(|(_, title)| title)
        .collect()
}

#[test]
fn a_new_lead_and_a_new_plain_task_in_workspaces_mode_ask_for_the_shown_name() {
    let mut lead = world_with("builtin", LEADS);
    lead.spawn("plan", false);
    assert_eq!(
        workspace_titles(&lead),
        ["plan"],
        "{:?}",
        lead.host.groups()
    );
    let mut plain = world_with("builtin", WORKSPACES);
    plain.spawn("sand", false);
    assert_eq!(
        workspace_titles(&plain),
        ["sand"],
        "{:?}",
        plain.host.groups()
    );
}

fn interrupt_and_resume(w: &mut World, task: &headwork_store::Task) {
    w.store
        .transition(
            task.id,
            &headwork_core::Trigger::SessionStarted(headwork_core::lifecycle::SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Hook,
        )
        .unwrap();
    w.store
        .transition(
            task.id,
            &headwork_core::Trigger::ProcessLost {
                machine: headwork_core::MachineMode::Normal,
            },
            Actor::Tick,
        )
        .unwrap();
    let task = w.store.task(task.id).unwrap();
    let e = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    headwork::ops::resume::resume_interrupted(
        &mut w.store,
        &e,
        &task,
        headwork_core::MachineMode::Normal,
    )
    .unwrap();
}

#[test]
fn a_task_whose_session_shows_the_full_name_asks_for_the_full_name() {
    let mut w = world_with("builtin", WORKSPACES);
    let (task, _) = w.spawn("sand", false);
    let row = w.store.session_of(task.id).unwrap().unwrap();
    w.host
        .close_workspace(&WorkspaceId(row.host_workspace.unwrap()))
        .unwrap();
    w.store
        .record_session(
            &NewSession {
                id: "older-headwork".to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: task.name.to_string(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Hook,
        )
        .unwrap();
    interrupt_and_resume(&mut w, &task);
    assert_eq!(
        workspace_titles(&w),
        ["sand", "demo-sand"],
        "{:?}",
        w.host.groups()
    );
}

#[test]
fn a_resume_reuses_the_recorded_workspace_that_still_has_the_old_long_title() {
    let mut w = world_with("builtin", WORKSPACES);
    let (task, _) = w.spawn("sand", false);
    let workspace = workspace_of(&w, &task);
    w.host
        .retitle_workspace(&WorkspaceId(workspace.clone()), "demo-sand");
    interrupt_and_resume(&mut w, &task);
    let calls = w.host.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("new-workspace "))
            .count(),
        1,
        "no second workspace: {calls:?}"
    );
    assert_eq!(
        workspace_of(&w, &task),
        workspace,
        "the same workspace: {calls:?}"
    );
}

#[test]
fn a_recorded_workspace_with_another_title_is_not_reused() {
    let mut w = world_with("builtin", WORKSPACES);
    let (task, _) = w.spawn("sand", false);
    w.host
        .retitle_workspace(&WorkspaceId(workspace_of(&w, &task)), "demo");
    interrupt_and_resume(&mut w, &task);
    assert_eq!(
        workspace_titles(&w),
        ["sand", "sand"],
        "{:?}",
        w.host.groups()
    );
}

#[test]
fn a_slug_clash_with_another_projects_live_task_titles_the_workspace_with_its_project() {
    let mut w = world_with(
        "builtin",
        r#"
[layout]
mode = "workspaces"

[project.other]
main = "{MAIN}"
worktree_new = "builtin"
worktree_remove = "builtin"
worktree_path = "{main}-other-{slug}"
deliver = "pr"
merge = "deliver"
main_only = ["probe"]
"#,
    );
    let mut first = request(&w.brief, "cars", true);
    first.request.project = ProjectName::new("other").unwrap();
    let e = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    spawn_shaped(&mut w.store, &e, &first, w.shape).unwrap();
    w.spawn("cars", false);
    assert_eq!(
        workspace_titles(&w),
        ["cars", "demo-cars"],
        "{:?}",
        w.host.groups()
    );
}

#[test]
fn a_part_is_refused_when_its_leads_workspace_is_gone() {
    let mut w = world_with("builtin", LEADS);
    let (lead, _) = w.spawn("plan", false);
    w.host
        .close_workspace(&WorkspaceId(workspace_of(&w, &lead)))
        .unwrap();
    let review = w.part(&lead, "review");
    assert_eq!(
        review.state,
        TaskState::Spawning,
        "a start error decides nothing"
    );
    let calls = w.host.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("new-workspace "))
            .count(),
        1,
        "no workspace of its own: {calls:?}"
    );
    let errors = w
        .store
        .events(EventFilter {
            task: Some(review.id),
            limit: 50,
        })
        .unwrap();
    assert!(
        errors.iter().any(|e| e.kind == "launch-error"
            && e.data
                .to_string()
                .contains("workspace of the lead demo-plan is gone")),
        "{errors:?}"
    );
}

#[test]
fn a_parts_release_closes_only_its_tab_and_the_leads_closes_the_workspace_with_its_helpers() {
    let mut w = world_with("builtin", LEADS);
    let (lead, _) = w.spawn("plan", false);
    let review = w.part(&lead, "review");
    let workspace = WorkspaceId(workspace_of(&w, &lead));
    headwork::ops::place::open_helper(&env(&w), &workspace, w.dir.path(), &["sleep".to_owned()])
        .unwrap();
    release(&w, &review);
    assert!(
        w.host
            .workspaces()
            .unwrap()
            .iter()
            .any(|ws| ws.id == workspace),
        "the workspace stays"
    );
    assert_eq!(
        w.host.surfaces(&workspace).unwrap().len(),
        2,
        "the lead and the helper are left"
    );
    let calls = w.host.calls();
    assert!(
        calls.contains(&format!("close-surface {}", surface_of(&w, &review))),
        "{calls:?}"
    );
    release(&w, &lead);
    assert!(
        w.host.workspaces().unwrap().is_empty(),
        "the lead's close takes the workspace and its helper: {:?}",
        w.host.calls()
    );
}

fn argv_text(command: &Command) -> Vec<String> {
    command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn env_of(command: &Command, key: &str) -> Option<String> {
    command
        .get_envs()
        .find(|(name, _)| name.to_string_lossy() == key)
        .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
}

#[test]
fn a_task_start_loads_the_plugin_written_to_the_home_and_skips_it_while_settings_enable_it() {
    let mut w = world("builtin");
    let (task, _) = w.spawn("sand", false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let dir = w.dir.path().join("demo-sand");
    let start = |w: &World| {
        claude_command(
            &w.home,
            &w.config,
            &task,
            &session,
            &dir,
            Path::new(EXE),
            StartMode::New,
        )
        .unwrap()
    };
    let plugin = format!("{}/plugin", w.home.root().display()).replace('\\', "/");
    let command = start(&w);
    let args = argv_text(&command);
    let at = args.iter().position(|arg| arg == "--plugin-dir").unwrap();
    assert_eq!(args[at + 1], plugin, "{args:?}");
    let settings = args.iter().position(|arg| arg == "--settings").unwrap();
    assert_eq!(
        args[settings + 1],
        format!("{plugin}/settings.json"),
        "{args:?}"
    );
    assert_eq!(
        env_of(&command, "HEADWORK_PLUGIN_DIR"),
        Some(plugin.clone())
    );
    let hooks = std::fs::read_to_string(w.home.root().join("plugin/hooks/hooks.json")).unwrap();
    assert!(
        hooks.contains("S:/bin/headwork.exe\\\" hook stop"),
        "{hooks}"
    );
    let mcp = std::fs::read_to_string(w.home.root().join("plugin/.mcp.json")).unwrap();
    assert!(
        mcp.contains("\"command\": \"S:/bin/headwork.exe\""),
        "{mcp}"
    );
    assert!(
        w.home
            .root()
            .join("plugin/.claude-plugin/plugin.json")
            .is_file()
    );

    std::fs::create_dir_all(w.home.claude_dir()).unwrap();
    std::fs::write(
        w.home.claude_dir().join("settings.json"),
        r#"{"enabledPlugins": {"headwork@headwork": true}}"#,
    )
    .unwrap();
    let command = start(&w);
    assert!(!argv_text(&command).contains(&"--plugin-dir".to_owned()));
    assert_eq!(env_of(&command, "HEADWORK_PLUGIN_DIR"), Some(plugin));
}

impl World {
    fn queued(
        &mut self,
        slug: &str,
        kind: &str,
        shape: TaskShape<headwork_store::TaskId>,
    ) -> headwork_store::Task {
        let mut request = request(&self.brief, slug, false).request;
        kind.clone_into(&mut request.kind);
        let new = NewTask {
            loop_spec: None,
            request,
            brief_path: self.brief.display().to_string(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        self.store
            .create_task(&self.config, &new, Actor::Worker)
            .unwrap()
    }

    /// Links a new item titled `title` to `task` and returns its id.
    fn item_of(&mut self, task: &headwork_store::Task, title: &str) -> i64 {
        let item = self
            .store
            .add_backlog_item(&BacklogDraft::from_line("demo", title), Actor::User)
            .unwrap()
            .id;
        rusqlite::Connection::open(self.home.store_path())
            .unwrap()
            .execute(
                "INSERT INTO item_tasks (item_id, task_id, role, linked_at)
                 VALUES (?1, ?2, 'worker', strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
                rusqlite::params![item, task.id.0],
            )
            .unwrap();
        item
    }

    fn shown(&self, task: &headwork_store::Task) -> String {
        headwork::ops::title::shown_for_new(&self.store, task).unwrap()
    }

    fn sql(&self, statement: &str, values: impl rusqlite::Params) {
        rusqlite::Connection::open(self.home.store_path())
            .unwrap()
            .execute(statement, values)
            .unwrap();
    }

    /// Records a session of `task`, or of no task, in a surface of its own, and returns what the sidebar shows for it.
    fn sidebar(
        &mut self,
        task: Option<&headwork_store::Task>,
        rc_name: &str,
    ) -> headwork_adapters::host::SidebarState {
        let id = format!("s-{rc_name}");
        let session = NewSession {
            id: id.clone(),
            task_id: task.map(|task| task.id),
            role: if task.is_some() {
                Role::Worker
            } else {
                Role::Desk
            },
            rc_name: rc_name.to_owned(),
            host: "zellij".to_owned(),
            host_workspace: None,
            host_surface: Some(format!("surface:{rc_name}")),
        };
        self.store.record_session(&session, Actor::User).unwrap();
        headwork::ops::sidebar::state_of(&self.store, &id)
            .unwrap()
            .unwrap()
            .1
    }

    fn pull(&mut self, task: &headwork_store::Task, number: i64) {
        let url = format!("https://github.com/o/r/pull/{number}");
        let seen = PrSeen {
            repo: "o/r",
            number,
            url: &url,
            state: "open",
        };
        self.store.record_pr(task.id, &seen, Actor::Tick).unwrap();
    }

    fn child_of_an_epic(&mut self, item: i64) -> i64 {
        let epic = self
            .store
            .add_backlog_item(&BacklogDraft::from_line("demo", "The epic"), Actor::User)
            .unwrap()
            .id;
        self.sql(
            "UPDATE backlog_items SET parent_id = ?2 WHERE id = ?1",
            rusqlite::params![item, epic],
        );
        epic
    }
}

#[test]
fn the_second_line_of_a_reviewer_is_the_line_of_the_task_it_reviews() {
    let mut w = world_with("builtin", LEADS);
    let lead = w.queued("i1-guard", "task", TaskShape::Lead);
    let part = TaskShape::Part { parent: lead.id };
    let reviewer = w.queued("i1-guard-review", "review", part);
    w.pull(&lead, 7);
    w.pull(&reviewer, 99);
    w.sql(
        "INSERT INTO reviews (task_id, part_id, flow, level, state, round, requested_at)
         VALUES (?1, ?2, 'default', 1, 'running', 2, strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
        rusqlite::params![lead.id.0, reviewer.id.0],
    );
    let line = "demo \u{b7} review round 2 \u{b7} PR 7";
    assert_eq!(w.sidebar(Some(&reviewer), "reviewer").task, line);
    assert_eq!(w.sidebar(Some(&lead), "lead").task, line);
}

#[test]
fn the_second_line_names_the_epic_of_the_item_or_the_part() {
    let mut w = world_with("builtin", LEADS);
    let lead = w.queued("i1-guard", "task", TaskShape::Lead);
    let item = w.item_of(&lead, "Enforce six ready guard rules");
    let epic = w.child_of_an_epic(item);
    let docs = w.queued("i1-guard-docs", "task", TaskShape::Part { parent: lead.id });
    assert_eq!(
        w.sidebar(Some(&lead), "lead").task,
        format!("demo \u{b7} building \u{b7} epic {epic}")
    );
    assert_eq!(w.sidebar(Some(&docs), "docs").task, "demo \u{b7} part docs");
}

#[test]
fn the_desk_and_the_console_keep_their_title_as_the_second_line() {
    let mut w = world("builtin");
    for name in ["desk", "console-2"] {
        let state = w.sidebar(None, name);
        assert_eq!((state.task.as_str(), state.project.as_str()), (name, ""));
    }
}

#[test]
fn an_explore_task_of_an_epics_child_is_an_analysis_only_when_it_is_the_analyzer() {
    let mut w = world("builtin");
    let free = w.queued("a1-free", "explore", TaskShape::Plain);
    let id = w.item_of(&free, "Weigh the idea");
    assert_eq!(w.shown(&free), format!("a{id} Weigh the idea"));
    assert_eq!(w.sidebar(Some(&free), "free").task, "demo \u{b7} analysis");
    let epic = w.child_of_an_epic(id);
    assert_eq!(w.shown(&free), format!("{id} Weigh the idea"), "no letter");
    assert_eq!(
        w.sidebar(Some(&free), "child").task,
        format!("demo \u{b7} building \u{b7} epic {epic}")
    );
}

#[test]
fn a_task_and_its_parts_are_named_by_the_item_they_work_on() {
    let mut w = world_with("builtin", LEADS);
    let lead = w.queued("i1-guard", "task", TaskShape::Lead);
    assert_eq!(w.shown(&lead), "i1-guard", "no item yet");
    let id = w.item_of(&lead, "Enforce six ready guard rules");
    assert_eq!(
        w.shown(&lead),
        format!("{id} Enforce six ready guard rules")
    );
    let part = TaskShape::Part { parent: lead.id };
    let first = w.queued("i1-guard-review", "review", part);
    let second = w.queued("i1-guard-review-2", "review", part);
    let other = w.queued("i1-guard-docs", "task", part);
    assert_eq!(
        w.shown(&first),
        format!("r{id} Enforce six ready guard rules")
    );
    assert_eq!(
        w.shown(&second),
        format!("{id} review-2: Enforce six ready guard\u{2026}")
    );
    assert_eq!(
        w.shown(&other),
        format!("{id} docs: Enforce six ready guard rules")
    );
}

fn one_item_lead(sessions: ZellijSessions) -> (World, headwork_store::Task, String) {
    let mut w = world_with("builtin", LEADS);
    w.config.machine.zellij_sessions = sessions;
    let task = w.queued("i1-guard", "task", TaskShape::Lead);
    let id = w.item_of(&task, "Enforce six ready guard rules");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    pump_queue(&mut w.store, &env).unwrap();
    let task = w.store.task(task.id).unwrap();
    let name = format!("{id} Enforce six ready guard rules");
    assert_eq!(
        w.store.session_of(task.id).unwrap().unwrap().rc_name,
        name,
        "the readable name in every mode"
    );
    (w, task, name)
}

#[test]
fn a_task_mode_workspace_keeps_the_slug_and_shared_modes_take_the_readable_name() {
    let (task_mode, _, _) = one_item_lead(ZellijSessions::Task);
    assert_eq!(workspace_titles(&task_mode), ["i1-guard"]);
    let (shared, _, name) = one_item_lead(ZellijSessions::Project);
    assert_eq!(workspace_titles(&shared), [name]);
}

#[test]
fn a_resume_finds_a_tab_titled_the_old_way_or_the_new_one() {
    let sanitised = |name: &str| session_name(name);
    let as_it_is = |_: &str| String::new();
    let older: [&dyn Fn(&str) -> String; 5] = [
        &as_it_is,
        &|_| "demo/i1-guard".to_owned(),
        &|_| "i1-guard".to_owned(),
        &|_| "demo-i1-guard".to_owned(),
        &sanitised,
    ];
    for older in older {
        let (mut w, task, name) = one_item_lead(ZellijSessions::Project);
        let workspace = workspace_of(&w, &task);
        let old = Some(older(&name)).filter(|old| !old.is_empty());
        if let Some(old) = &old {
            assert_ne!(*old, name, "the title changes");
            w.host
                .retitle_workspace(&WorkspaceId(workspace.clone()), old);
        }
        interrupt_and_resume(&mut w, &task);
        assert_eq!(
            workspace_titles(&w).len(),
            1,
            "{old:?}: {:?}",
            w.host.calls()
        );
        assert_eq!(workspace_of(&w, &task), workspace, "{old:?}");
    }
}
