//! What a spawn for a backlog item takes from the item: its planned holds and, for a main-only kind, its allowed commands.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::unwrap_in_result,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::spawn::{Explored, SpawnRequest};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{MoveVia, TaskHolds};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, PermissionMode, ProjectName, Slug, TaskRequest,
};
use headwork_store::{BacklogFilter, EventFilter, ItemPlan, ItemShape, Store, Task, TaskId};

const COMMAND: &str = "scripts/publish.sh --video wheel";
const OTHER: &str = "scripts/publish.sh --all";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{}\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\
         user_only = [\"scripts/publish.sh\"]\nmain_only = [\"code\"]\n\n[watch]\nexit_grace_s = 2\n",
        forward(&main)
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::write(home.config_path(), &text).unwrap();
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    World {
        _dir: dir,
        home,
        config,
        store,
        host: FakeHost::new(),
    }
}

macro_rules! env_of {
    ($w:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        }
    };
}

fn add_item(w: &mut World, text: &str, migration: bool, scene: Option<&str>) -> i64 {
    let env = env_of!(w);
    backlog::add(
        &mut w.store,
        &env,
        &AddRequest {
            project: "demo".to_owned(),
            text: text.to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape {
                plan: ItemPlan {
                    task_kind: Some("code".to_owned()),
                    model: Some("sonnet".to_owned()),
                    review: Some(1),
                    migration: migration.then_some(true),
                    scene: scene.map(str::to_owned),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        },
    )
    .unwrap();
    w.store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id
}

fn allow(commands: &[&str]) -> Vec<String> {
    commands
        .iter()
        .map(|command| (*command).to_owned())
        .collect()
}

struct Start<'a> {
    slug: &'a str,
    kind: &'a str,
    holds: TaskHolds,
    allow_ask: Vec<String>,
    epic: Option<Explored>,
    via: MoveVia,
}

impl<'a> Start<'a> {
    fn new(slug: &'a str) -> Self {
        Self {
            slug,
            kind: "code",
            holds: TaskHolds::default(),
            allow_ask: Vec::new(),
            epic: None,
            via: MoveVia::Spawn,
        }
    }
}

fn start(w: &mut World, item: i64, start: &Start<'_>) -> anyhow::Result<Task> {
    let brief: PathBuf = w.home.root().join(format!("{}-brief.md", start.slug));
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    let request = SpawnRequest {
        holds: start.holds.clone(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(start.slug).unwrap(),
            kind: start.kind.to_owned(),
            model: None,
            effort: None,
            in_main: start.kind == "code",
            keep: false,
            close: CloseMode::Confirm,
            review: None,
            decision: None,
            merge: MergeMode::Ask,
        },
        brief: &brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        allow_ask: &start.allow_ask,
        epic: start.epic,
    };
    let env = env_of!(w);
    Ok(backlog::spawn_linked(&mut w.store, &env, &request, Some(item), start.via)?.task)
}

fn holds_of(w: &World, task: &Task) -> (bool, Option<String>) {
    let db = rusqlite::Connection::open(w.home.root().join("state.db")).unwrap();
    db.query_row(
        "SELECT migration, scene FROM tasks WHERE id = ?1",
        [task.id.0],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

fn brief_of(task: &Task) -> String {
    std::fs::read_to_string(&task.brief_path).unwrap()
}

#[test]
fn an_explorer_takes_none_of_the_items_planned_holds() {
    let mut w = world();
    let id = add_item(&mut w, "Plan the tables", true, Some("wheel"));
    let task = start(
        &mut w,
        id,
        &Start {
            epic: Some(Explored::Analysis(id)),
            via: MoveVia::Analyze,
            ..Start::new("explorer")
        },
    )
    .unwrap();
    assert_eq!(holds_of(&w, &task), (false, None));
}

#[test]
fn an_analyze_start_takes_no_allowed_commands() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video", false, None);
    let env = env_of!(w);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap();
    let task = start(
        &mut w,
        id,
        &Start {
            epic: Some(Explored::Analysis(id)),
            via: MoveVia::Analyze,
            ..Start::new("analysis")
        },
    )
    .unwrap();
    assert!(
        !brief_of(&task).contains("## First action"),
        "{}",
        brief_of(&task)
    );
}

#[test]
fn the_requests_holds_join_the_items_planned_ones() {
    let mut w = world();
    let planned = add_item(&mut w, "Add the table", true, Some("planned-scene"));
    let first = start(
        &mut w,
        planned,
        &Start {
            holds: TaskHolds::new(false, Some("request-scene")),
            ..Start::new("scene-wins")
        },
    )
    .unwrap();
    assert_eq!(
        holds_of(&w, &first),
        (true, Some("request-scene".to_owned()))
    );
    let other = add_item(&mut w, "Tune the wheel", false, Some("other-scene"));
    let second = start(&mut w, other, &Start::new("scene-planned")).unwrap();
    assert_eq!(
        holds_of(&w, &second),
        (false, Some("other-scene".to_owned()))
    );
    let bare = add_item(&mut w, "Plain work", false, None);
    let third = start(
        &mut w,
        bare,
        &Start {
            holds: TaskHolds::new(true, None),
            ..Start::new("request-migration")
        },
    )
    .unwrap();
    assert_eq!(holds_of(&w, &third), (true, None));
}

#[test]
fn the_requests_commands_come_first_and_the_items_follow_without_repeats() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video", false, None);
    let env = env_of!(w);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND, OTHER])).unwrap();
    let task = start(
        &mut w,
        id,
        &Start {
            allow_ask: allow(&[OTHER]),
            ..Start::new("publish")
        },
    )
    .unwrap();
    let brief = brief_of(&task);
    let (other, command) = (brief.find(OTHER).unwrap(), brief.find(COMMAND).unwrap());
    assert!(other < command, "{brief}");
    assert_eq!(
        brief.matches(OTHER).count(),
        brief.matches(COMMAND).count(),
        "{brief}"
    );
}

#[test]
fn a_kind_that_is_not_main_only_leaves_the_items_commands_out_and_logs_it() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video", false, None);
    let env = env_of!(w);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap();
    let task = start(
        &mut w,
        id,
        &Start {
            kind: "task",
            ..Start::new("elsewhere")
        },
    )
    .unwrap();
    assert!(
        !brief_of(&task).contains("## First action"),
        "{}",
        brief_of(&task)
    );
    let events = w
        .store
        .events(EventFilter {
            task: Some(TaskId(task.id.0)),
            limit: 50,
        })
        .unwrap();
    let logged = events
        .iter()
        .find(|event| event.kind == "item-allow-ask-skipped")
        .expect("the skipped event");
    assert_eq!(logged.data["item"], id);
    assert_eq!(logged.data["kind"], "task");
    assert_eq!(logged.data["commands"], 1);
    let project = ProjectName::new("demo").unwrap();
    let left =
        backlog::item_commands(&w.store, &w.config, &project, "task", id, MoveVia::Spawn).unwrap();
    assert_eq!(
        left.left_out_note(id, &project, "task").unwrap(),
        format!("item #{id}'s allowed commands were left out: kind task is not main-only in demo")
    );
}

#[test]
fn a_headwork_release_may_be_allowed_on_any_kind_that_has_its_tool() {
    let mut w = world();
    w.config.update.project = ProjectName::new("demo").unwrap();
    let id = add_item(&mut w, "Release it", false, None);
    let mut plan = headwork_store::BacklogEdit::default();
    plan.plan.task_kind = Some("task".to_owned());
    let release = headwork_core::release::COMMAND;
    let env = env_of!(w);
    backlog::edit_with_allow_ask(&mut w.store, &env, id, &plan, Some(&allow(&[release]))).unwrap();
    let project = ProjectName::new("demo").unwrap();
    for (kind, taken) in [("task", 1), ("code", 1), ("explore", 0), ("review", 0)] {
        let found = backlog::item_commands(&w.store, &w.config, &project, kind, id, MoveVia::Spawn)
            .unwrap();
        assert_eq!(
            (found.commands.len(), found.left_out),
            (taken, 1 - taken),
            "{kind}"
        );
    }
    let env = env_of!(w);
    let mixed = allow(&[release, COMMAND]);
    assert!(
        backlog::set_allow_ask(&mut w.store, &env, id, &mixed).is_err(),
        "other commands still need a main-only kind"
    );
    w.config.update.project = ProjectName::new("headwork").unwrap();
    let env = env_of!(w);
    assert!(
        backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[release])).is_err(),
        "another project's task has no release tool"
    );
}

#[test]
fn an_explicit_allow_ask_on_a_kind_that_is_not_main_only_is_still_refused() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video", false, None);
    let error = start(
        &mut w,
        id,
        &Start {
            kind: "task",
            allow_ask: allow(&[COMMAND]),
            ..Start::new("refused")
        },
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("main-only"), "{error:#}");
}

#[test]
fn the_cli_accepts_merge_auto_for_an_item_with_commands() {
    let dir = common::tempdir();
    let root = dir.path().join("home");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(dir.path().join("demo")).unwrap();
    std::fs::write(
        root.join("config.toml"),
        format!(
            "[machine]\n\n[project.demo]\nmain = \"{}\"\nuser_only = [\"scripts/publish.sh\"]\nmain_only = [\"code\"]\n",
            forward(&dir.path().join("demo"))
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_headwork"))
            .current_dir(dir.path())
            .args(args)
            .env("HEADWORK_HOME", &root)
            .env("HEADWORK_CLAUDE_JSON", dir.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", dir.path().join(".claude"))
            .env_remove("HEADWORK_ROLE")
            .env_remove("HEADWORK_SESSION")
            .output_logged()
            .unwrap()
    };
    assert!(
        run(&["backlog", "add", "demo", "Publish the wheel video"])
            .status
            .success()
    );
    assert!(
        run(&["backlog", "edit", "1", "--allow-ask", COMMAND])
            .status
            .success()
    );
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    let brief = forward(&brief);
    let refused = run(&[
        "spawn",
        "demo",
        "publish",
        &brief,
        "--kind",
        "code",
        "--backlog",
        "1",
        "--merge",
        "auto",
        "--review",
        "2",
    ]);
    let text = String::from_utf8_lossy(&refused.stdout).into_owned();
    assert!(
        text.contains("demo-publish"),
        "allowed commands do not refuse merge auto: {text} {}",
        String::from_utf8_lossy(&refused.stderr)
    );
}
