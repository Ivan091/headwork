//! The allowed commands of a backlog item: only the user sets them, each is checked when set, and the item's task carries
//! them as its first action, the `Allow` ask.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::dash_write::{self, ItemVerb, WriteAction, WritePath};
use headwork::ops::detached::Detach;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{BacklogActor, BlockReason, Target};
use headwork_core::{Actor, Config, Role};
use headwork_store::{
    ALLOW_ASK_USER_ONLY, BacklogFilter, BacklogMove, EVENT_ITEM_ALLOW_ASK, EventFilter, ItemPlan,
    ItemShape, NewSession, Store, StoreError,
};

const COMMAND: &str = "scripts/publish.sh --video wheel";

struct World {
    _dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output_logged()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?}");
}

fn config_text(main: &Path) -> String {
    format!(
        "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{}\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\
         user_only = [\"scripts/publish.sh\"]\nmain_only = [\"code\"]\n\n[watch]\nexit_grace_s = 2\n",
        forward(main)
    )
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "master"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let text = config_text(&main);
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
    ($w:expr, $actor:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: $actor,
        }
    };
}

fn add_item(w: &mut World, text: &str) -> i64 {
    add_planned(w, text, None)
}

fn add_planned(w: &mut World, text: &str, migration: Option<bool>) -> i64 {
    let env = env_of!(w, Actor::User);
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
                    migration,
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

/// A detach that starts nothing: no edit of an item parks or resumes.
#[derive(Debug)]
struct NoDetach;

impl Detach for NoDetach {
    fn detach(&self, _command: &mut Command, _log: &Path) -> anyhow::Result<u32> {
        anyhow::bail!("an item edit starts no process")
    }
}

#[test]
fn the_store_takes_allowed_commands_from_the_user_only() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    for actor in [Actor::Worker, Actor::Tick, Actor::Hook] {
        let error = w
            .store
            .set_item_allow_ask(id, &allow(&[COMMAND]), actor)
            .unwrap_err();
        assert!(
            matches!(&error, StoreError::BacklogRefused { reason, .. } if reason == ALLOW_ASK_USER_ONLY),
            "{actor:?}: {error}"
        );
    }
    assert_eq!(w.store.item_allow_ask(id).unwrap(), Vec::<String>::new());
    w.store
        .set_item_allow_ask(
            id,
            &allow(&[COMMAND, "scripts/publish.sh --all"]),
            Actor::User,
        )
        .unwrap();
    assert_eq!(
        w.store.item_allow_ask(id).unwrap(),
        allow(&[COMMAND, "scripts/publish.sh --all"])
    );
    assert_eq!(
        w.store.item_view(id).unwrap().allow_ask,
        allow(&[COMMAND, "scripts/publish.sh --all"])
    );
    let logged = w
        .store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == EVENT_ITEM_ALLOW_ASK)
        .expect("the write is logged");
    assert_eq!(logged.data["item"], id, "{logged:?}");
    assert_eq!(logged.data["commands"][0], COMMAND, "{logged:?}");
    w.store.set_item_allow_ask(id, &[], Actor::User).unwrap();
    assert_eq!(w.store.item_allow_ask(id).unwrap(), Vec::<String>::new());
}

#[test]
fn each_command_is_checked_when_set() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::User);
    let cases = [
        ("", "one command on one line"),
        ("   ", "one command on one line"),
        ("scripts/publish.sh `x`", "one command on one line"),
        ("scripts/publish.sh\nrm -rf x", "one command on one line"),
        ("cargo test", "runs none of them"),
    ];
    for (command, wanted) in cases {
        let error = backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[command])).unwrap_err();
        assert!(
            format!("{error:#}").contains(wanted),
            "{command:?}: {error:#}"
        );
    }
    assert!(
        w.store.item_allow_ask(id).unwrap().is_empty(),
        "nothing was stored"
    );
    backlog::set_allow_ask(
        &mut w.store,
        &env,
        id,
        &allow(&["  scripts/publish.sh --video wheel  "]),
    )
    .unwrap();
    assert_eq!(
        w.store.item_allow_ask(id).unwrap(),
        allow(&[COMMAND]),
        "stored trimmed"
    );
}

#[test]
fn the_ops_layer_refuses_an_agent_before_it_checks_the_commands() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::Worker);
    let error = backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap_err();
    assert!(
        format!("{error:#}").contains(ALLOW_ASK_USER_ONLY),
        "{error:#}"
    );
}

#[test]
fn the_dashboard_edit_sets_and_clears_them_as_the_user() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let body = serde_json::json!({ "allow_ask": [COMMAND], "append": "a note" }).to_string();
    let action = WriteAction::parse(
        WritePath::of(&format!("/api/items/{id}/edit")).unwrap(),
        body.as_bytes(),
    )
    .unwrap();
    let env = env_of!(w, Actor::User);
    let answer = dash_write::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &NoDetach,
        &action,
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(w.store.item_allow_ask(id).unwrap(), allow(&[COMMAND]));
    let kept = WriteAction::parse(
        WritePath::of(&format!("/api/items/{id}/edit")).unwrap(),
        br#"{"append":"another"}"#,
    )
    .unwrap();
    let answer = dash_write::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &NoDetach,
        &kept,
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        w.store.item_allow_ask(id).unwrap(),
        allow(&[COMMAND]),
        "an edit that names none leaves them"
    );
    let bad = WriteAction::parse(
        WritePath::of(&format!("/api/items/{id}/edit")).unwrap(),
        br#"{"allow_ask":["cargo test"]}"#,
    )
    .unwrap();
    let answer = dash_write::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &NoDetach,
        &bad,
    );
    assert_ne!(answer.status, 200, "{}", answer.body);
    let clear = WriteAction::parse(
        WritePath::of(&format!("/api/items/{id}/edit")).unwrap(),
        br#"{"allow_ask":[]}"#,
    )
    .unwrap();
    let answer = dash_write::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &NoDetach,
        &clear,
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(w.store.item_allow_ask(id).unwrap(), Vec::<String>::new());
}

#[test]
fn a_task_started_for_an_item_with_allowed_commands_asks_first_and_keeps_the_merge_an_ask() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::User);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap();
    backlog::start_now(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        id,
    )
    .unwrap();
    let task = w
        .store
        .backlog_item(id)
        .unwrap()
        .task
        .expect("the item is linked to its task");
    let stored = w.store.find_task(&task.name).unwrap().unwrap();
    let brief = std::fs::read_to_string(w.home.brief_path(&stored.name)).unwrap();
    assert!(brief.contains("## First action"), "{brief}");
    assert!(brief.contains(&format!("run `{COMMAND}`?")), "{brief}");
    assert!(
        stored.in_main,
        "a user-only command runs in the main checkout"
    );
    let events = w
        .store
        .events(EventFilter {
            task: Some(headwork_store::TaskId(task.id)),
            limit: 50,
        })
        .unwrap();
    let logged = events
        .iter()
        .find(|event| event.kind == "allow-ask")
        .expect("the allow-ask event");
    assert_eq!(logged.data["commands"][0], COMMAND, "{logged:?}");
    assert_eq!(
        stored.merge.as_str(),
        "ask",
        "allowed commands keep the merge an ask"
    );
}

#[test]
fn a_respawn_of_a_lost_task_carries_the_items_allowed_commands() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::User);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap();
    backlog::start_now(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        id,
    )
    .unwrap();
    let first = w.store.backlog_item(id).unwrap().task.unwrap().name;
    let lost = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some("gone".to_owned()),
        },
        BacklogActor::Headwork,
        Actor::Tick,
        true,
    );
    w.store.move_backlog_item(id, &lost).unwrap();
    let action = WriteAction::Item {
        id,
        verb: ItemVerb::Retry,
    };
    let answer = dash_write::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &NoDetach,
        &action,
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    let name = answer.body["respawned"]["task"].as_str().unwrap();
    assert_ne!(name, first, "a new task");
    let stored = w.store.find_task(name).unwrap().unwrap();
    let brief = std::fs::read_to_string(&stored.brief_path).unwrap();
    assert!(brief.contains("## First action"), "{brief}");
    assert!(brief.contains(&format!("run `{COMMAND}`?")), "{brief}");
    assert!(
        stored.in_main,
        "a user-only command runs in the main checkout"
    );
    let events = w
        .store
        .events(EventFilter {
            task: Some(headwork_store::TaskId(stored.id.0)),
            limit: 50,
        })
        .unwrap();
    let logged = events
        .iter()
        .find(|event| event.kind == "allow-ask")
        .expect("the allow-ask event");
    assert_eq!(logged.data["commands"][0], COMMAND, "{logged:?}");
}

#[test]
fn a_start_of_an_item_whose_kind_is_not_main_only_leaves_the_commands_out() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    w.store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                plan: ItemPlan {
                    task_kind: Some("explore".to_owned()),
                    ..ItemPlan::default()
                },
                ..headwork_store::BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    let env = env_of!(w, Actor::User);
    w.store
        .set_item_allow_ask(id, &allow(&[COMMAND]), Actor::User)
        .unwrap();
    backlog::start_now(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        id,
    )
    .unwrap();
    let task = w.store.backlog_item(id).unwrap().task.unwrap();
    let stored = w.store.find_task(&task.name).unwrap().unwrap();
    let brief = std::fs::read_to_string(&stored.brief_path).unwrap();
    assert!(!brief.contains("## First action"), "{brief}");
    let events = w
        .store
        .events(EventFilter {
            task: Some(headwork_store::TaskId(stored.id.0)),
            limit: 50,
        })
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "item-allow-ask-skipped"),
        "{events:?}"
    );
}

#[test]
fn allowed_commands_on_an_item_whose_kind_is_not_main_only_are_refused_when_set() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::User);
    let edit = headwork_store::BacklogEdit {
        plan: ItemPlan {
            task_kind: Some("explore".to_owned()),
            ..ItemPlan::default()
        },
        ..headwork_store::BacklogEdit::default()
    };
    let error =
        backlog::edit_with_allow_ask(&mut w.store, &env, id, &edit, Some(&allow(&[COMMAND])))
            .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("`explore`") && text.contains("main-only"),
        "{text}"
    );
    assert_eq!(
        w.store.item_allow_ask(id).unwrap(),
        Vec::<String>::new(),
        "the allowed commands stay empty"
    );
    assert_eq!(
        w.store.backlog_plan(id).unwrap().task_kind.as_deref(),
        Some("code"),
        "the edit did not run"
    );
    w.store.edit_backlog_item(id, &edit, Actor::User).unwrap();
    let error = backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap_err();
    assert!(format!("{error:#}").contains("main-only"), "{error:#}");
    backlog::set_allow_ask(&mut w.store, &env, id, &[]).unwrap();
}

#[test]
fn a_refused_dashboard_edit_leaves_the_allowed_commands_unchanged() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::User);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap();
    let body =
        serde_json::json!({ "allow_ask": ["scripts/publish.sh --all"], "go": true }).to_string();
    let action = WriteAction::parse(
        WritePath::of(&format!("/api/items/{id}/edit")).unwrap(),
        body.as_bytes(),
    )
    .unwrap();
    let answer = dash_write::run(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &NoDetach,
        &action,
    );
    assert_ne!(answer.status, 200, "{}", answer.body);
    assert_eq!(w.store.item_allow_ask(id).unwrap(), allow(&[COMMAND]));
}

struct Machine {
    dir: tempfile::TempDir,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(dir.path().join("demo")).unwrap();
        std::fs::create_dir(dir.path().join("other")).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                concat!(
                    "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{}\"\n",
                    "user_only = [\"scripts/publish.sh\"]\nmain_only = [\"code\"]\n",
                    "\n[project.other]\nmain = \"{}\"\n",
                ),
                forward(&dir.path().join("demo")),
                forward(&dir.path().join("other"))
            ),
        )
        .unwrap();
        Self { dir }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn run(&self, role: Option<Role>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(self.dir.path())
            .args(args)
            .env("HEADWORK_HOME", self.home())
            .env("HEADWORK_CLAUDE_JSON", self.dir.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", self.dir.path().join(".claude"))
            .env_remove("HEADWORK_ROLE")
            .env_remove("HEADWORK_SESSION");
        if let Some(role) = role {
            let id = format!("session-{role}");
            self.record_session(&id, role);
            command
                .env("HEADWORK_ROLE", role.to_string())
                .env("HEADWORK_SESSION", id);
        }
        command.output_logged().unwrap()
    }

    fn record_session(&self, id: &str, role: Role) {
        let mut store = Store::open(&self.home().join("state.db")).unwrap();
        if store.hook_session(id).unwrap().is_some() {
            return;
        }
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role,
                    rc_name: id.to_owned(),
                    host: "fake".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
    }
}

#[test]
fn the_cli_sets_them_for_the_user_and_refuses_a_managed_session() {
    let m = Machine::new();
    let added = m.run(None, &["backlog", "add", "demo", "Publish the wheel video"]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    for role in [Role::Worker, Role::Worker] {
        let refused = m.run(
            Some(role),
            &["backlog", "edit", "1", "--allow-ask", COMMAND],
        );
        assert!(!refused.status.success(), "{role}");
        let text = String::from_utf8_lossy(&refused.stderr);
        assert!(text.contains(ALLOW_ASK_USER_ONLY), "{role}: {text}");
    }
    let set = m.run(None, &["backlog", "edit", "1", "--allow-ask", COMMAND]);
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let shown = m.run(None, &["backlog", "show", "1", "--json"]);
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(shown.contains(COMMAND), "{shown}");
    let text = String::from_utf8(m.run(None, &["backlog", "show", "1"]).stdout).unwrap();
    assert!(
        text.contains(&format!("allowed command: {COMMAND}")),
        "{text}"
    );
    let refused = m.run(
        Some(Role::Worker),
        &["backlog", "edit", "1", "--no-allow-ask"],
    );
    assert!(!refused.status.success());
    let cleared = m.run(None, &["backlog", "edit", "1", "--no-allow-ask"]);
    assert!(
        cleared.status.success(),
        "{}",
        String::from_utf8_lossy(&cleared.stderr)
    );
    let shown = String::from_utf8(m.run(None, &["backlog", "show", "1", "--json"]).stdout).unwrap();
    assert!(!shown.contains(COMMAND), "{shown}");
}

#[test]
fn a_refused_cli_edit_leaves_the_allowed_commands_unchanged() {
    let m = Machine::new();
    let added = m.run(None, &["backlog", "add", "demo", "Publish the wheel video"]);
    assert!(added.status.success());
    let set = m.run(None, &["backlog", "edit", "1", "--allow-ask", COMMAND]);
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let refused = m.run(
        None,
        &[
            "backlog",
            "edit",
            "1",
            "--allow-ask",
            "scripts/publish.sh --all",
            "--go",
            "on",
        ],
    );
    assert!(!refused.status.success());
    let shown = String::from_utf8(m.run(None, &["backlog", "show", "1", "--json"]).stdout).unwrap();
    assert!(
        shown.contains(COMMAND) && !shown.contains("--all"),
        "{shown}"
    );
}

fn spawn_for_item(
    w: &mut World,
    slug: &str,
    item: i64,
) -> (headwork_store::Task, Vec<headwork::ops::spawn::Pumped>) {
    use headwork_core::{CloseMode, MergeMode, PermissionMode, ProjectName, Slug, TaskRequest};
    let brief = w.home.root().join(format!("{slug}-brief.md"));
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    let request = headwork::ops::spawn::SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        base: None,
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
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
        allow_ask: &[],
        epic: None,
    };
    let env = env_of!(w, Actor::User);
    let spawned = backlog::spawn_linked(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &request,
        Some(item),
        headwork_core::backlog::MoveVia::Spawn,
    )
    .unwrap();
    (spawned.task, spawned.pumped)
}

#[test]
fn a_spawn_for_an_item_takes_its_planned_migration_and_allowed_commands() {
    let mut w = world();
    let first = add_planned(&mut w, "Add the first table", Some(true));
    let second = add_planned(&mut w, "Add the second table", Some(true));
    let env = env_of!(w, Actor::User);
    backlog::set_allow_ask(&mut w.store, &env, first, &allow(&[COMMAND])).unwrap();
    let (running, _) = spawn_for_item(&mut w, "first", first);
    assert_ne!(
        running.state,
        headwork_core::TaskState::Queued,
        "the first migration starts"
    );
    let brief = std::fs::read_to_string(w.home.brief_path(&running.name)).unwrap();
    assert!(brief.contains(&format!("run `{COMMAND}`?")), "{brief}");
    let (held, pumped) = spawn_for_item(&mut w, "second", second);
    assert_eq!(held.state, headwork_core::TaskState::Queued, "{pumped:?}");
    assert!(
        pumped.iter().any(|line| matches!(
            &line.outcome,
            headwork::ops::spawn::Outcome::Waiting { reason } if reason.contains("start-held")
        )),
        "{pumped:?}"
    );
}

fn kind_edit(kind: &str) -> headwork_store::BacklogEdit {
    headwork_store::BacklogEdit {
        plan: ItemPlan {
            task_kind: Some(kind.to_owned()),
            ..ItemPlan::default()
        },
        ..headwork_store::BacklogEdit::default()
    }
}

#[test]
fn a_later_kind_edit_is_refused_while_commands_are_stored_unless_it_clears_them() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::User);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap();
    let error = backlog::edit(&mut w.store, &env, id, &kind_edit("explore")).unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("#1")
            && text.contains("`explore`")
            && text.contains("demo")
            && text.contains("--no-allow-ask"),
        "{text}"
    );
    assert_eq!(
        w.store.backlog_plan(id).unwrap().task_kind.as_deref(),
        Some("code")
    );
    assert_eq!(w.store.item_allow_ask(id).unwrap(), allow(&[COMMAND]));
    backlog::edit(&mut w.store, &env, id, &kind_edit("code")).unwrap();
    backlog::edit_with_allow_ask(&mut w.store, &env, id, &kind_edit("explore"), Some(&[])).unwrap();
    assert_eq!(
        w.store.backlog_plan(id).unwrap().task_kind.as_deref(),
        Some("explore")
    );
    assert_eq!(
        w.store.item_allow_ask(id).unwrap(),
        allow(&[]),
        "no allowed commands remain"
    );
}

#[test]
fn a_later_dashboard_edit_of_the_kind_is_refused_while_commands_are_stored() {
    let mut w = world();
    let id = add_item(&mut w, "Publish the wheel video");
    let env = env_of!(w, Actor::User);
    backlog::set_allow_ask(&mut w.store, &env, id, &allow(&[COMMAND])).unwrap();
    let run = |w: &mut World, body: &str| {
        let env = env_of!(w, Actor::User);
        let action = WriteAction::parse(
            WritePath::of(&format!("/api/items/{id}/edit")).unwrap(),
            body.as_bytes(),
        )
        .unwrap();
        dash_write::run(
            &mut w.store,
            &env,
            &headwork_adapters::git::FakeGit::new(),
            &NoDetach,
            &action,
        )
    };
    let refused = run(&mut w, r#"{"task_kind":"explore"}"#);
    assert_ne!(refused.status, 200, "{}", refused.body);
    assert_eq!(w.store.item_allow_ask(id).unwrap(), allow(&[COMMAND]));
    let cleared = run(&mut w, r#"{"task_kind":"explore","allow_ask":[]}"#);
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(
        w.store.item_allow_ask(id).unwrap(),
        allow(&[]),
        "no allowed commands remain"
    );
}

#[test]
fn a_later_cli_project_edit_is_refused_while_commands_are_stored_unless_it_clears_them() {
    let m = Machine::new();
    assert!(
        m.run(None, &["backlog", "add", "demo", "Publish the wheel video"])
            .status
            .success()
    );
    assert!(
        m.run(None, &["backlog", "edit", "1", "--allow-ask", COMMAND])
            .status
            .success()
    );
    let refused = m.run(None, &["backlog", "edit", "1", "--project", "other"]);
    assert!(!refused.status.success());
    let text = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(text.contains("--no-allow-ask"), "{text}");
    let shown = String::from_utf8(m.run(None, &["backlog", "show", "1", "--json"]).stdout).unwrap();
    assert!(
        shown.contains(COMMAND) && shown.contains("\"demo\""),
        "{shown}"
    );
    let cleared = m.run(
        None,
        &[
            "backlog",
            "edit",
            "1",
            "--project",
            "other",
            "--no-allow-ask",
        ],
    );
    assert!(
        cleared.status.success(),
        "{}",
        String::from_utf8_lossy(&cleared.stderr)
    );
}
