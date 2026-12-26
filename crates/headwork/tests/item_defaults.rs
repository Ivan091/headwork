//! What a spawn for a backlog item takes from the item: its planned holds and its loop.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::{Path, PathBuf};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::spawn::{Explored, SpawnRequest};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{MoveVia, TaskHolds};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, PermissionMode, ProjectName, Slug, TaskRequest,
};
use headwork_store::{BacklogEdit, BacklogFilter, ItemPlan, ItemShape, Store, Task};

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

struct Start<'a> {
    slug: &'a str,
    kind: &'a str,
    holds: TaskHolds,
    epic: Option<Explored>,
    via: MoveVia,
    close: CloseMode,
}

impl<'a> Start<'a> {
    fn new(slug: &'a str) -> Self {
        Self {
            slug,
            kind: "code",
            holds: TaskHolds::default(),
            epic: None,
            via: MoveVia::Spawn,
            close: CloseMode::Confirm,
        }
    }
}

fn request_of(slug: &str, kind: &str, close: CloseMode) -> TaskRequest {
    TaskRequest {
        project: ProjectName::new("demo").unwrap(),
        slug: Slug::new(slug).unwrap(),
        kind: kind.to_owned(),
        model: None,
        effort: None,
        in_main: kind == "code",
        keep: false,
        close,
        review: None,
        decision: None,
        merge: MergeMode::Ask,
    }
}

fn start(w: &mut World, item: i64, start: &Start<'_>) -> anyhow::Result<Task> {
    let brief: PathBuf = w.home.root().join(format!("{}-brief.md", start.slug));
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    let request = SpawnRequest {
        holds: start.holds.clone(),
        request: request_of(start.slug, start.kind, start.close),
        brief: &brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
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

fn plan_loop(w: &mut World, item: i64) {
    let spec = headwork_core::backlog::LoopSpec::new("fewer spawns", None, None).unwrap();
    let edit = BacklogEdit {
        plan: ItemPlan {
            loop_spec: Some(Box::new(spec)),
            ..ItemPlan::default()
        },
        ..BacklogEdit::default()
    };
    w.store.edit_backlog_item(item, &edit, Actor::User).unwrap();
}

#[test]
fn a_loop_item_is_refused_with_close_silent() {
    let mut w = world();
    let id = add_item(&mut w, "Improve it", false, None);
    plan_loop(&mut w, id);
    let error = start(
        &mut w,
        id,
        &Start {
            close: CloseMode::Silent,
            ..Start::new("silent-loop")
        },
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("a loop is refused with close `silent`"),
        "{error:#}"
    );
    assert!(
        w.store.find_task("demo/silent-loop").unwrap().is_none(),
        "no task"
    );
}

#[test]
fn an_items_own_analyzer_and_epic_explorer_take_neither_its_loop_nor_keep() {
    let mut w = world();
    for (slug, of_item) in [("analyzer", true), ("epic-explorer", false)] {
        let id = add_item(&mut w, slug, false, None);
        plan_loop(&mut w, id);
        let brief = w.home.root().join(format!("{slug}-brief.md"));
        std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
        let request = SpawnRequest {
            holds: TaskHolds::default(),
            request: request_of(slug, "explore", CloseMode::Silent),
            brief: &brief,
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            epic: Some(if of_item {
                Explored::Analysis(id)
            } else {
                Explored::Epic(id)
            }),
        };
        let env = env_of!(w);
        let task = backlog::spawn_linked(&mut w.store, &env, &request, Some(id), MoveVia::Spawn)
            .unwrap()
            .task;
        assert_eq!(task.loop_spec, None, "{slug}");
        assert!(!task.keep, "{slug}");
    }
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
fn a_second_planned_migration_is_held_while_the_first_runs() {
    let mut w = world();
    let first = add_item(&mut w, "Add the first table", true, None);
    let second = add_item(&mut w, "Add the second table", true, None);
    let running = start(&mut w, first, &Start::new("first")).unwrap();
    assert_ne!(
        running.state,
        headwork_core::TaskState::Queued,
        "the first migration starts"
    );
    let brief = w.home.root().join("second-brief.md");
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    let request = SpawnRequest {
        holds: TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new("second").unwrap(),
            kind: "code".to_owned(),
            model: None,
            effort: None,
            in_main: true,
            keep: false,
            close: CloseMode::Confirm,
            review: None,
            decision: None,
            merge: MergeMode::Ask,
        },
        brief: &brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    let env = env_of!(w);
    let held =
        backlog::spawn_linked(&mut w.store, &env, &request, Some(second), MoveVia::Spawn).unwrap();
    assert_eq!(
        held.task.state,
        headwork_core::TaskState::Queued,
        "{:?}",
        held.pumped
    );
    assert!(
        held.pumped.iter().any(|line| matches!(
            &line.outcome,
            headwork::ops::spawn::Outcome::Waiting { reason } if reason.contains("start-held")
        )),
        "{:?}",
        held.pumped
    );
}
