//! The backlog list: the CLI against a temporary `HEADWORK_HOME` and a temporary copy of the fixture, the export rules, and
//! a task spawned for an item against the fake host.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::backlog::{self, AddRequest};
use headwork::ops::close::close;
use headwork::ops::spawn::{SpawnRequest, spawn_shaped};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{BacklogDraft, BacklogStatus, LoopSpec, MoveVia};
use headwork_core::{
    Actor, Config, Model, PermissionMode, ProjectName, Role, Slug, TaskRequest, TaskState,
};
use headwork_store::{BacklogFilter, EventFilter, ItemShape, NewSession, Store};

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

struct Machine {
    dir: common::TestDir,
}

impl Machine {
    fn new() -> Self {
        let dir = common::tempdir();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[machine]
",
        )
        .unwrap();
        Self { dir }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(self.dir.path(), args)
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        self.run_as(cwd, None, args)
    }

    fn run_in_session(&self, role: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(self.dir.path())
            .args(args)
            .env("HEADWORK_HOME", self.home())
            .env("HEADWORK_CLAUDE_JSON", self.dir.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", self.dir.path().join(".claude"))
            .env("HEADWORK_SESSION", "some-session")
            .env_remove("HEADWORK_ROLE");
        if let Some(role) = role {
            command.env("HEADWORK_ROLE", role);
        }
        command.output_logged().unwrap()
    }

    fn run_as(&self, cwd: &Path, role: Option<&str>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
        command
            .current_dir(cwd)
            .args(args)
            .env("HEADWORK_HOME", self.home())
            .env("HEADWORK_CLAUDE_JSON", self.dir.path().join(".claude.json"))
            .env("HEADWORK_CLAUDE_DIR", self.dir.path().join(".claude"))
            .env_remove("HEADWORK_ROLE")
            .env_remove("HEADWORK_SESSION");
        if let Some(role) = role {
            command.env("HEADWORK_ROLE", role);
            let id = format!("session-{role}");
            let known = match role {
                "worker" | "orchestrator" => Some(Role::Worker),
                _ => None,
            };
            if let Some(known) = known {
                self.record_session(&id, known);
            }
            command.env("HEADWORK_SESSION", id);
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

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

fn id_of(line: &str) -> String {
    line.split_whitespace()
        .next()
        .unwrap()
        .trim_start_matches('#')
        .to_owned()
}

#[test]
fn an_item_that_cannot_be_written_is_refused_with_the_reason() {
    let m = Machine::new();
    for (args, reason) in [
        (["backlog", "add", "me-sim", "  "], "the text is empty"),
        (["backlog", "add", "me-sim", "a\nb"], "must be one line"),
    ] {
        let refused = m.run(&args);
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(reason),
            "{args:?}: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
    }
    let added = m.ok(&["backlog", "add", "me-sim", "Fine"]);
    let id = id_of(&added);
    let refused = m.run(&["backlog", "edit", &id, "--project", " "]);
    assert!(!refused.status.success());
    let refused = m.run(&["backlog", "edit", &id, "--text", " "]);
    assert!(!refused.status.success());
    let note = m.ok(&["backlog", "edit", &id, "--append", "  - a note "]);
    assert!(note.contains("Fine"), "{note}");
    assert!(m.ok(&["backlog", "list", "--json"]).contains("\"a note\""));
}

#[test]
fn the_owner_column_alone_decides_the_owner_of_an_edited_item() {
    let m = Machine::new();
    let added = m.ok(&["backlog", "add", "me-sim", "For you (audit): pay the bill"]);
    assert!(added.contains("pay the bill (user"), "{added}");
    let id = id_of(&added);
    let edited = m.ok(&["backlog", "edit", &id, "--owner", "agent"]);
    assert!(edited.contains("pay the bill (agent"), "{edited}");
    let again = m.ok(&["backlog", "edit", &id, "--text", "For you: pay it now"]);
    assert!(again.contains("pay it now (user"), "{again}");
}

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n[watch]\nexit_grace_s = 2\n",
        forward(&main)
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n").unwrap();
    World {
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        brief,
    }
}

macro_rules! env {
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

fn request<'a>(brief: &'a Path, slug: &str) -> SpawnRequest<'a> {
    SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "task".to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: false,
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

#[test]
fn a_task_spawned_for_an_item_blocks_it_when_the_user_closes_it_without_a_pull_request() {
    let mut w = world();
    let env = env!(w);
    let change = backlog::add(
        &mut w.store,
        &env,
        &AddRequest {
            project: "demo".to_owned(),
            text: "Build the thing".to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape::default(),
        },
    )
    .unwrap();
    assert!(!change.items.is_empty(), "{change:?}");
    let id = w.store.backlog_items(&BacklogFilter::default()).unwrap()[0].id;
    let refused = {
        let task = backlog::spawn_linked(
            &mut w.store,
            &env,
            &request(&w.brief, "sand"),
            Some(id),
            MoveVia::Spawn,
        )
        .unwrap()
        .task;
        assert_eq!(
            w.store.backlog_item(id).unwrap().task.map(|task| task.name),
            Some("demo-sand".to_owned())
        );
        let second = backlog::spawn_linked(
            &mut w.store,
            &env,
            &request(&w.brief, "other"),
            Some(id),
            MoveVia::Spawn,
        );
        assert!(second.is_err(), "a live task holds the item");
        assert!(
            w.store.find_task("demo-other").unwrap().is_none(),
            "no task is made for a refused link"
        );
        task
    };
    let report = close(&mut w.store, &env, refused.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.status,
        BacklogStatus::Blocked(headwork_core::backlog::Block {
            reason: headwork_core::backlog::BlockReason::TaskLost,
            note: Some("task demo-sand closed, no pull request".to_owned()),
            before: headwork_core::backlog::ReturnTo::InProgress,
        })
    );
    let kinds: Vec<String> = w
        .store
        .events(EventFilter {
            task: None,
            limit: 300,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(
        kinds.iter().any(|kind| kind == "backlog-moved"),
        "{kinds:?}"
    );
}

fn add_item(store: &mut Store, env: &Env<'_>, text: &str) -> i64 {
    let item = AddRequest {
        project: "demo".to_owned(),
        text: text.to_owned(),
        title: None,
        section: None,
        owner: None,
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape: ItemShape::default(),
    };
    backlog::add(store, env, &item).unwrap();
    store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id
}

#[test]
fn a_spawn_for_an_item_never_analyzed_links_it_while_a_bare_start_is_refused() {
    let mut w = world();
    let env = env!(w);
    let id = add_item(&mut w.store, &env, "Orchestrator's own task");
    let refused = backlog::start(&mut w.store, &env, id).unwrap_err();
    assert!(refused.to_string().contains("never analyzed"), "{refused}");
    let task = backlog::spawn_linked(
        &mut w.store,
        &env,
        &request(&w.brief, "own"),
        Some(id),
        MoveVia::Spawn,
    )
    .unwrap()
    .task;
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert_eq!(
        item.task.map(|linked| linked.name),
        Some(task.name.to_string())
    );
    assert!(
        !w.store.item_analyzed(id).unwrap(),
        "a spawned task is the item's work and needs no analysis block (decision 2026-11-29-idea-flow-f1)"
    );
}

#[test]
fn a_task_for_an_item_that_is_done_cancelled_or_unknown_is_refused_before_it_exists() {
    let mut w = world();
    let env = env!(w);
    let done = add_item(&mut w.store, &env, "Already done");
    backlog::finish(&mut w.store, &env, done, None).unwrap();
    let dropped = add_item(&mut w.store, &env, "Given up");
    backlog::cancel(&mut w.store, &env, dropped, None).unwrap();
    for (id, slug, words) in [
        (done, "late", "done"),
        (dropped, "gone", "cancelled"),
        (4242, "nobody", "no backlog item"),
    ] {
        let refused = backlog::spawn_linked(
            &mut w.store,
            &env,
            &request(&w.brief, slug),
            Some(id),
            MoveVia::Spawn,
        )
        .unwrap_err();
        assert!(refused.to_string().contains(words), "{refused}");
        assert!(
            w.store
                .find_task(&format!("demo-{slug}"))
                .unwrap()
                .is_none(),
            "no task is made for a refused link"
        );
    }
}

#[test]
fn the_status_commands_move_an_item_through_the_guard() {
    let m = Machine::new();
    let id = id_of(&m.ok(&["backlog", "add", "me-sim", "Move me"]));
    let refused = m.run(&["backlog", "start", &id]);
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("never analyzed"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let blocked = m.ok(&[
        "backlog",
        "block",
        &id,
        "--reason",
        "event",
        "--note",
        "the release",
    ]);
    assert!(
        blocked.contains("blocked (event: the release)"),
        "{blocked}"
    );
    let wrong = m.run(&[
        "backlog",
        "block",
        &id,
        "--reason",
        "task_lost",
        "--note",
        "x",
    ]);
    assert!(
        !wrong.status.success(),
        "a blocked item is not blocked again"
    );
    assert!(
        m.ok(&["backlog", "list", "--status", "blocked"])
            .contains("Move me"),
        "listed by status"
    );
    let unblocked = m.ok(&["backlog", "unblock", &id]);
    assert!(!unblocked.contains("blocked"), "{unblocked}");
    let as_worker = m.run_as(
        m.dir.path(),
        Some("worker"),
        &["backlog", "cancel", &id, "--reason", "x"],
    );
    assert!(
        String::from_utf8_lossy(&as_worker.stderr)
            .contains("only the item its own task is linked to"),
        "{}",
        String::from_utf8_lossy(&as_worker.stderr)
    );
    m.ok(&["backlog", "cancel", &id, "--reason", "not wanted"]);
    assert!(
        m.ok(&["backlog", "list", "--status", "cancelled"])
            .contains("Move me"),
        "cancelled"
    );
    assert!(
        !m.ok(&["backlog", "list"]).contains("Move me"),
        "the default lists open items"
    );
    let done_cancel = m.run(&["backlog", "cancel", &id]);
    assert!(!done_cancel.status.success(), "already cancelled");
    m.ok(&["backlog", "reopen", &id]);
    m.ok(&["backlog", "done", &id, "--note", "by hand"]);
    let cancel_done = m.run(&["backlog", "cancel", &id]);
    assert!(
        String::from_utf8_lossy(&cancel_done.stderr).contains("never cancelled"),
        "{}",
        String::from_utf8_lossy(&cancel_done.stderr)
    );
    let moves = m.ok(&["log"]);
    assert!(moves.contains("backlog-moved"), "{moves}");
}

#[test]
fn a_session_the_store_does_not_know_may_only_list_whatever_role_it_claims() {
    let m = Machine::new();
    let id = id_of(&m.ok(&["backlog", "add", "me-sim", "Guarded"]));
    for role in [None, Some("bogus"), Some("worker")] {
        for args in [
            vec!["backlog", "done", id.as_str()],
            vec!["backlog", "add", "me-sim", "Sneaky"],
        ] {
            let refused = m.run_in_session(role, &args);
            assert!(!refused.status.success(), "{role:?} {args:?}");
            assert!(
                String::from_utf8_lossy(&refused.stderr)
                    .contains("names a session headwork does not know"),
                "{role:?} {args:?}: {}",
                String::from_utf8_lossy(&refused.stderr)
            );
        }
        let listed = m.run_in_session(role, &["backlog", "list"]);
        assert!(listed.status.success(), "{role:?}: a listing still works");
    }
}

fn json_items(m: &Machine, extra: &[&str]) -> serde_json::Value {
    let mut args = vec!["backlog", "list", "--status", "all", "--json"];
    args.extend_from_slice(extra);
    serde_json::from_str(&m.ok(&args)).unwrap()
}

#[test]
fn the_cli_adds_epics_children_and_dependencies_and_lists_them() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "demo", "the epic", "--epic"]);
    m.ok(&["backlog", "add", "demo", "first", "--parent", "1"]);
    m.ok(&[
        "backlog", "add", "demo", "second", "--parent", "1", "--after", "2",
    ]);
    m.ok(&["backlog", "add", "demo", "outside"]);
    let all = json_items(&m, &[]);
    assert_eq!(all[0]["kind"], "epic");
    assert_eq!(all[1]["parent"], 1);
    assert_eq!(all[2]["deps"], serde_json::json!([2]));
    assert_eq!(all[2]["status"], "blocked");
    assert_eq!(all[2]["blocked_reason"], "depends");
    let children = json_items(&m, &["--epic", "1"]);
    assert_eq!(children.as_array().unwrap().len(), 2, "{children}");

    m.ok(&["backlog", "depend", "4", "--on", "2", "--on", "3"]);
    assert_eq!(json_items(&m, &[])[3]["deps"], serde_json::json!([2, 3]));
    let cycle = m.run(&["backlog", "depend", "2", "--on", "4"]);
    assert!(!cycle.status.success());
    assert!(
        String::from_utf8_lossy(&cycle.stderr).contains("cycle"),
        "{}",
        String::from_utf8_lossy(&cycle.stderr)
    );
    m.ok(&["backlog", "undepend", "4", "--on", "3"]);
    m.ok(&["backlog", "done", "2", "--note", "built"]);
    let all = json_items(&m, &[]);
    assert_eq!(all[2]["status"], "backlog", "freed when the first is done");
    assert_eq!(all[3]["status"], "backlog");
    let line = m.ok(&["backlog", "list"]);
    assert!(line.contains("after #2"), "{line}");

    let worker = m.run_as(
        m.dir.path(),
        Some("worker"),
        &["backlog", "depend", "4", "--on", "1"],
    );
    assert!(
        !worker.status.success(),
        "a worker does not order the backlog"
    );
}

fn analysis_world() -> World {
    let mut w = world();
    let notes = forward(&w.dir.path().join("notes"));
    let text = format!(
        "[machine]\n\n[hooks]\nbrief_writable = [\"{notes}\"]\n\n[project.demo]\nmain = \"{}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n",
        forward(&w.dir.path().join("demo"))
    );
    std::fs::write(w.dir.path().join("home").join("config.toml"), &text).unwrap();
    w.config = Config::parse_tuned(&text, "test").unwrap();
    w
}

fn cli(w: &World, args: &[&str]) -> Output {
    Command::new(std::env!("CARGO_BIN_EXE_headwork"))
        .current_dir(w.dir.path())
        .args(args)
        .env("HEADWORK_HOME", w.dir.path().join("home"))
        .env("HEADWORK_CLAUDE_JSON", w.dir.path().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", w.dir.path().join(".claude"))
        .env_remove("HEADWORK_ROLE")
        .env_remove("HEADWORK_SESSION")
        .output_logged()
        .unwrap()
}

fn cli_in_session(w: &World, session: &str, args: &[&str]) {
    let output = Command::new(std::env!("CARGO_BIN_EXE_headwork"))
        .current_dir(w.dir.path())
        .args(args)
        .env("HEADWORK_HOME", w.dir.path().join("home"))
        .env("HEADWORK_CLAUDE_JSON", w.dir.path().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", w.dir.path().join(".claude"))
        .env_remove("HEADWORK_ROLE")
        .env("HEADWORK_SESSION", session)
        .output_logged()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_reviewers_cli_output_leaves_the_implementers_output_current() {
    let mut w = analysis_world();
    let item = add_in(&mut w, "demo", "Reviewed work", None, false);
    let env = env!(w);
    let mut sessions = Vec::new();
    for (slug, kind) in [("work", "task"), ("look", "review")] {
        let mut spawned = request(&w.brief, slug);
        kind.clone_into(&mut spawned.request.kind);
        let (task, _) =
            spawn_shaped(&mut w.store, &env, &spawned, headwork_core::TaskShape::Lead).unwrap();
        sessions.push(w.store.session_of(task.id).unwrap().unwrap().id);
    }
    let id = item.to_string();
    for (session, body) in [
        (&sessions[0], "implementer"),
        (&sessions[1], "first"),
        (&sessions[1], "reviewer"),
    ] {
        cli_in_session(
            &w,
            session,
            &[
                "backlog", "output", "add", &id, "--kind", "report", "--title", "R", "--body", body,
            ],
        );
    }
    let mut bodies: Vec<String> = w
        .store
        .item_outputs(item)
        .unwrap()
        .current
        .into_iter()
        .map(|output| output.body)
        .collect();
    bodies.sort();
    assert_eq!(bodies, ["implementer", "reviewer"]);
}

fn cli_ok(w: &World, args: &[&str]) -> String {
    let output = cli(w, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn add_in(w: &mut World, project: &str, text: &str, parent: Option<i64>, epic: bool) -> i64 {
    let env = env!(w);
    backlog::add(
        &mut w.store,
        &env,
        &AddRequest {
            project: project.to_owned(),
            text: text.to_owned(),
            title: None,
            section: None,
            owner: None,
            not_before: None,
            due: None,
            notes: Vec::new(),
            shape: ItemShape {
                kind: epic.then_some(headwork_core::backlog::ItemKind::Epic),
                parent,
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

#[test]
fn the_cli_analyze_reports_each_item_in_text_and_json_and_later_parks_an_item_in_review() {
    let mut w = analysis_world();
    let epic = add_in(&mut w, "demo", "Holder", None, true);
    let child = add_in(&mut w, "demo", "A child", Some(epic), false);
    let mine = add_in(&mut w, "demo", "For you: mine", None, false);
    let elsewhere = add_in(&mut w, "nowhere", "Elsewhere", None, false);
    let idea = add_in(&mut w, "demo", "Weigh me", None, false);
    let env = env!(w);
    let spawned = backlog::analyze(&mut w.store, &env, &[idea], (None, false)).unwrap();
    let analyzer = spawned[0].spawned.as_ref().unwrap().task.clone();
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    w.store
        .transition(task.id, &headwork_core::Trigger::ForceClose, Actor::User)
        .unwrap();
    w.store
        .transition(
            task.id,
            &headwork_core::Trigger::Cleaned(headwork_core::lifecycle::CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: headwork_core::lifecycle::WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    let ids = [child, mine, elsewhere].map(|id| id.to_string());
    let text = cli_ok(&w, &["backlog", "analyze", &ids[0], &ids[1], &ids[2]]);
    assert!(
        text.contains(&format!(
            "#{child} not analyzed: #{child} belongs to epic #{epic}'s plan"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("#{mine} not analyzed")) && text.contains("For you"),
        "{text}"
    );
    assert!(
        text.contains(&format!("#{elsewhere} not analyzed"))
            && text.contains("not a project headwork runs"),
        "{text}"
    );
    let json: serde_json::Value = serde_json::from_str(&cli_ok(
        &w,
        &["backlog", "analyze", &ids[0], &ids[2], "--json"],
    ))
    .unwrap();
    assert_eq!(json.as_array().unwrap().len(), 2, "{json}");
    assert_eq!(json[0]["item"], serde_json::json!(child), "{json}");
    assert!(
        json[1]["refused"]
            .as_str()
            .unwrap()
            .contains("not a project"),
        "{json}"
    );
    let usage = cli(&w, &["backlog", "analyze"]);
    assert!(!usage.status.success(), "analyze needs an id");
    let parked = cli_ok(&w, &["backlog", "later", &idea.to_string()]);
    assert!(parked.contains("Weigh me"), "{parked}");
    assert_eq!(
        w.store.backlog_item(idea).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    let refused = cli(&w, &["backlog", "later", &idea.to_string(), "--json"]);
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("already backlog"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let retried = cli(&w, &["backlog", "retry", &idea.to_string()]);
    assert!(
        !retried.status.success()
            && String::from_utf8_lossy(&retried.stderr).contains(&format!("#{idea}")),
        "{}",
        String::from_utf8_lossy(&retried.stderr)
    );
    let mine_blocked = cli(&w, &["backlog", "later", &mine.to_string()]);
    assert!(
        !mine_blocked.status.success(),
        "an item in the backlog is not parked"
    );
}

#[test]
fn the_cli_sets_keeps_and_clears_an_items_scene() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "me-sim", "Scene me"]);
    let scene = || {
        Store::open(&m.dir.path().join("home").join("state.db"))
            .unwrap()
            .backlog_plan(1)
            .unwrap()
            .scene
    };
    m.ok(&["backlog", "edit", "1", "--scene", "sand"]);
    assert_eq!(scene().as_deref(), Some("sand"));
    m.ok(&["backlog", "edit", "1", "--text", "Scene me again"]);
    assert_eq!(
        scene().as_deref(),
        Some("sand"),
        "an edit without --scene keeps it"
    );
    m.ok(&["backlog", "edit", "1", "--scene", ""]);
    assert_eq!(scene(), None, "an empty --scene clears it");
    for bad in ["s".repeat(101), "a\u{7}b".to_owned()] {
        let output = m.run(&["backlog", "edit", "1", "--scene", &bad]);
        assert!(!output.status.success(), "{bad:?} is refused");
    }
    let output = m.run(&["spawn", "me-sim", "x", "brief", "--scene", &"s".repeat(101)]);
    assert!(
        !output.status.success(),
        "spawn refuses a 101-character scene"
    );
}

#[test]
fn the_cli_gives_an_item_the_go_and_lists_the_items_with_it() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "me-sim", "Stored go work"]);
    m.ok(&["backlog", "add", "me-sim", "Waiting work"]);
    let raw = m.run(&["backlog", "edit", "1", "--go", "on"]);
    assert!(!raw.status.success(), "an item never analyzed takes no go");
    let why = String::from_utf8_lossy(&raw.stderr);
    assert!(why.contains("backlog analyze"), "{why}");
    Store::open(&m.dir.path().join("home").join("state.db"))
        .unwrap()
        .append_event(
            Actor::Worker,
            None,
            None,
            "backlog-moved",
            &serde_json::json!({ "item": 1, "kind": "analysis" }),
        )
        .unwrap();
    let edited = m.ok(&["backlog", "edit", "1", "--go", "on"]);
    assert!(edited.contains("go"), "{edited}");
    let listed = m.ok(&["backlog", "list", "--go"]);
    assert!(
        listed.contains("Stored go work") && listed.contains("go"),
        "{listed}"
    );
    assert!(!listed.contains("Waiting work"), "{listed}");
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "list", "--json"])).unwrap();
    assert!(json[0]["go_at"].is_string(), "{json}");
    assert!(json[1]["go_at"].is_null(), "{json}");
    m.ok(&["backlog", "edit", "1", "--go", "off"]);
    assert!(
        m.ok(&["backlog", "list", "--go"]).contains("no matching"),
        "off clears it"
    );
    assert!(
        !m.run(&["backlog", "edit", "1", "--go", "maybe"])
            .status
            .success()
    );
    assert!(
        !m.run(&["night", "on"]).status.success(),
        "the night command is gone"
    );
}

#[test]
fn the_cli_relates_two_items_and_refuses_one_item_twice() {
    let m = Machine::new();
    let first = id_of(&m.ok(&["backlog", "add", "me-sim", "First"]));
    let second = id_of(&m.ok(&["backlog", "add", "me-sim", "Second"]));
    m.ok(&["backlog", "relate", &first, "--duplicate-of", &second]);
    let listed = m.ok(&["backlog", "list", "--json"]);
    assert!(
        listed.contains(&format!("Duplicate of #{second}")),
        "{listed}"
    );
    assert!(
        listed.contains(&format!("Duplicated by #{first}")),
        "{listed}"
    );
    assert!(
        !m.run(&["backlog", "relate", &first, "--see-also", &first])
            .status
            .success()
    );
    assert!(!m.run(&["backlog", "relate", &first]).status.success());
}

#[expect(
    clippy::too_many_lines,
    reason = "one scenario builds every kind of output"
)]
fn ticket_store(m: &Machine) -> (Store, i64) {
    use headwork_core::backlog::{BacklogActor, MoveVia, Target};
    use headwork_core::lifecycle::{CleanupFacts, WorktreeEnd};
    use headwork_core::review::{Instance, Level, NodeId};
    use headwork_core::{NodeState, Severity, Trigger};
    use headwork_store::{BacklogMove, NewFinding, NewTask, PrSeen};
    let path = Path::new(std::env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let config =
        Config::parse_tuned(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
    let mut store = Store::open(&m.home().join("state.db")).unwrap();
    store.sync_projects(&config).unwrap();
    let mut draft = BacklogDraft::from_line("me-sim", "Ticket under test");
    draft.status = BacklogStatus::Backlog;
    let id = store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id;
    let mut make = |slug: &str| {
        store
            .create_task(
                &config,
                &NewTask {
                    loop_spec: None,
                    request: TaskRequest {
                        project: ProjectName::new("me-sim").unwrap(),
                        slug: Slug::new(slug).unwrap(),
                        kind: "task".to_owned(),
                        model: None,
                        effort: None,
                        in_main: false,
                        keep: false,
                        close: headwork_core::CloseMode::Silent,
                        review: None,
                        decision: None,
                        merge: headwork_core::MergeMode::Ask,
                    },
                    brief_path: format!("briefs/me-sim-{slug}.md"),
                    depends_on: None,
                    permission_mode: PermissionMode::Auto,
                    shape: headwork_core::TaskShape::Plain,
                    holds: headwork_core::backlog::TaskHolds::default(),
                },
                Actor::User,
            )
            .unwrap()
    };
    let analyzer = make("weigh");
    let worker = make("work");
    let respawned = make("work-2");
    let reviewer = make("review-part");
    let start = |via, link| BacklogMove {
        link,
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true).with_via(via)
    };
    store.set_task_epic(analyzer.id, id, Actor::User).unwrap();
    store
        .move_backlog_item(id, &start(MoveVia::Analyze, Some(analyzer.id)))
        .unwrap();
    store
        .transition(analyzer.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    store
        .transition(
            analyzer.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    store
        .move_backlog_item(
            id,
            &BacklogMove::new(Target::Backlog, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    store
        .move_backlog_item(id, &start(MoveVia::Spawn, Some(worker.id)))
        .unwrap();
    store
        .count_respawn(id, Some(worker.id), respawned.id, Actor::User)
        .unwrap();
    store
        .record_pr(
            worker.id,
            &PrSeen {
                repo: "Ivan091/headwork",
                number: 7,
                url: "https://github.com/Ivan091/headwork/pull/7",
                state: "merged",
            },
            Actor::Tick,
        )
        .unwrap();
    let review = store
        .request_review(worker.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    store
        .set_review_target(review.id, Some(reviewer.id), "b", "h", Actor::Hook)
        .unwrap();
    store
        .finish_review_node(
            &review,
            &Instance {
                node: NodeId::new("correctness").unwrap(),
                item: 0,
            },
            NodeState::Done,
            &[NewFinding {
                file: None,
                line: None,
                severity: Severity::Nit,
                summary: "one",
                scenario: "x",
            }],
            &[],
            Actor::Worker,
        )
        .unwrap();
    (store, id)
}

#[test]
fn the_cli_shows_an_items_ticket_page_as_text_and_json() {
    let m = Machine::new();
    m.ok(&["backlog", "list"]);
    let (store, id) = ticket_store(&m);
    drop(store);
    let text = m.ok(&["backlog", "show", &id.to_string()]);
    for wanted in [
        "Ticket under test",
        "Fields",
        "Activity",
        "me-sim-weigh role=analyzer",
        "me-sim-work role=worker",
        "live",
        "me-sim-work-2 role=respawn",
        "me-sim-review-part role=reviewer",
        "Ivan091/headwork#7 merged",
        "findings: 1 open",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    for absent in [
        "none",
        "Dependencies",
        "Children",
        "Asks",
        "Recaps",
        "Reports",
        "Replaced outputs",
    ] {
        assert!(!text.contains(absent), "{absent}: {text}");
    }
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "show", &id.to_string(), "--json"])).unwrap();
    assert_eq!(json["id"], id);
    assert_eq!(json["tasks"].as_array().unwrap().len(), 4, "{json}");
    assert_eq!(json["prs"][0]["number"], 7);
    assert_eq!(json["reviews"][0]["findings_total"], 1);
    let missing = m.run(&["backlog", "show", "999"]);
    assert!(!missing.status.success());
    let why = String::from_utf8_lossy(&missing.stderr);
    assert!(why.contains("no backlog item with id 999"), "{why}");
}

#[test]
fn the_cli_stores_lists_and_shows_an_items_outputs() {
    let m = Machine::new();
    m.ok(&["backlog", "list"]);
    let (store, id) = ticket_store(&m);
    drop(store);
    let id = id.to_string();
    let stored = m.ok(&[
        "backlog",
        "output",
        "add",
        &id,
        "--kind",
        "note",
        "--title",
        "Remember",
        "--body",
        "The cache is cold.",
    ]);
    assert!(stored.contains("stored output 1 (note)"), "{stored}");
    let listed = m.ok(&["backlog", "output", "list", &id]);
    assert!(
        listed.contains("Reports") && listed.contains("Remember"),
        "{listed}"
    );
    let shown = m.ok(&["backlog", "show", &id]);
    assert!(
        shown.contains("Reports") && shown.contains("Remember"),
        "{shown}"
    );
    m.ok(&[
        "backlog",
        "output",
        "add",
        &id,
        "--kind",
        "note",
        "--title",
        "Remember",
        "--body",
        "Now warm.",
    ]);
    let json: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "output", "list", &id, "--json"])).unwrap();
    assert_eq!(json["current"][0]["body"], "Now warm.", "{json}");
    assert_eq!(json["history"][0]["body"], "The cache is cold.", "{json}");
    let refused = m.run(&[
        "backlog", "output", "add", "999", "--kind", "note", "--title", "x", "--body", "y",
    ]);
    assert!(!refused.status.success(), "an unknown item is refused");
}

fn titled_request(text: &str, title: Option<&str>) -> AddRequest {
    AddRequest {
        project: "demo".to_owned(),
        text: text.to_owned(),
        title: title.map(str::to_owned),
        section: None,
        owner: None,
        not_before: None,
        due: None,
        notes: Vec::new(),
        shape: ItemShape::default(),
    }
}

#[test]
fn an_added_item_takes_the_given_title_or_one_cut_from_its_text() {
    let mut w = world();
    let env = env!(w);
    backlog::add(
        &mut w.store,
        &env,
        &titled_request("Long text. With a second sentence", Some("Chosen title")),
    )
    .unwrap();
    backlog::add(
        &mut w.store,
        &env,
        &titled_request("Cut from here. Rest is the description", None),
    )
    .unwrap();
    let titles: Vec<String> = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .into_iter()
        .map(|item| item.title)
        .collect();
    assert_eq!(titles, ["Chosen title", "Cut from here"]);
}

#[test]
fn the_users_own_title_takes_up_to_seventy_characters() {
    let mut w = world();
    let env = env!(w);
    let title = "x".repeat(70);
    backlog::add(
        &mut w.store,
        &env,
        &titled_request("Mine. In full", Some(&title)),
    )
    .unwrap();
    let items = w.store.backlog_items(&BacklogFilter::default()).unwrap();
    assert_eq!(items[0].title, title);
}

#[test]
fn a_title_over_seventy_characters_adds_nothing() {
    let mut w = world();
    let env = env!(w);
    let refused = backlog::add(
        &mut w.store,
        &env,
        &titled_request("Text", Some(&"x".repeat(71))),
    );
    assert!(refused.is_err(), "a 71-character title is refused");
    assert!(
        w.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .is_empty(),
        "nothing was added"
    );
}

const TEXT_TOO_LONG: &str = "`text` is 9000 characters, at most 8000: put the detail in `brief` (up to 20000) or add it afterwards with \
                             item_output_add (kind plan)";

#[test]
fn the_cli_refuses_a_long_text_by_the_shared_rule_and_files_a_long_brief_in_one_call() {
    let m = Machine::new();
    let refused = m.run(&["backlog", "add", "me-sim", &"x".repeat(9000)]);
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(message.contains(TEXT_TOO_LONG), "{message}");
    let brief = "b".repeat(18000);
    let file = m.dir.path().join("brief.md");
    std::fs::write(&file, &brief).unwrap();
    let added = m.ok(&[
        "backlog",
        "add",
        "me-sim",
        "Short text",
        "--title",
        "A short title",
        "--brief-file",
        &forward(&file),
    ]);
    let id: i64 = id_of(&added).parse().unwrap();
    let store = Home::at(Some(m.home())).unwrap().open_store().unwrap();
    assert_eq!(store.backlog_plan(id).unwrap().brief, Some(brief));
    let over = "b".repeat(20001);
    let refused = m.run(&["backlog", "add", "me-sim", "Short text", "--brief", &over]);
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("`brief` is 20001 characters, at most 20000")
            && message.contains("item_output_add (kind plan)"),
        "{message}"
    );
}

#[test]
fn the_cli_edit_refuses_a_field_written_over_its_cap_by_the_shared_rule() {
    let m = Machine::new();
    let id = id_of(&m.ok(&["backlog", "add", "me-sim", "Fine"]));
    for (flag, length, cap) in [
        ("--text", 8001, 8000),
        ("--append", 2001, 2000),
        ("--section", 2001, 2000),
    ] {
        let refused = m.run(&["backlog", "edit", &id, flag, &"x".repeat(length)]);
        assert!(!refused.status.success(), "{flag}");
        let message = String::from_utf8_lossy(&refused.stderr);
        assert!(
            message.contains(&format!("is {length} characters, at most {cap}")),
            "{flag}: {message}"
        );
    }
}

#[test]
fn an_installed_dependency_is_allowed_only_on_an_item_of_the_headwork_project() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "demo", "other project"]);
    m.ok(&["backlog", "add", "headwork", "the binary"]);
    m.ok(&["backlog", "add", "demo", "waits"]);
    let refused = m.run(&["backlog", "depend", "3", "--on", "1", "--installed"]);
    assert!(!refused.status.success());
    let text = String::from_utf8_lossy(&refused.stderr);
    assert!(text.contains("installed") && text.contains("#1"), "{text}");
    m.ok(&["backlog", "depend", "3", "--on", "1"]);
    m.ok(&["backlog", "depend", "3", "--on", "2", "--installed"]);
    let all = json_items(&m, &[]);
    assert_eq!(all[2]["deps"], serde_json::json!([1, 2]));
}

#[test]
fn backlog_add_and_edit_take_keep_and_show_prints_it() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "demo", "Long work", "--keep"]);
    assert!(m.ok(&["backlog", "show", "1"]).contains("keep: yes"));
    m.ok(&["backlog", "edit", "1", "--keep", "off"]);
    assert!(!m.ok(&["backlog", "show", "1"]).contains("keep: yes"));
    m.ok(&["backlog", "edit", "1", "--keep", "on"]);
    assert!(
        m.ok(&["backlog", "show", "1", "--json"])
            .contains("\"keep\": true")
    );
}

#[test]
fn backlog_start_keep_is_refused_for_a_silent_plan() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "demo", "Quiet work"]);
    m.ok(&["backlog", "edit", "1", "--close", "silent"]);
    let refused = m.run(&["backlog", "start", "1", "--keep"]);
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("keep is refused with close"), "{error}");
}

fn plan_of_item(w: &World, id: i64) -> headwork_store::ItemPlan {
    w.home.open_store().unwrap().backlog_plan(id).unwrap()
}

#[test]
fn a_loop_added_from_the_cli_starts_as_a_keep_task_with_its_goal() {
    let mut w = world();
    let added = cli(
        &w,
        &[
            "backlog",
            "add",
            "demo",
            "Fewer spawns",
            "--loop",
            "fewer spawns",
            "--loop-max-cycles",
            "3",
            "--loop-metric",
            "bash count.sh",
        ],
    );
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let spec = LoopSpec::new("fewer spawns", Some(3), Some("bash count.sh".to_owned())).unwrap();
    let plan = plan_of_item(&w, 1);
    assert_eq!(plan.keep, Some(true), "a loop sets keep");
    assert_eq!(plan.loop_spec.as_deref(), Some(&spec), "the stored loop");
    let env = env!(w);
    backlog::start_now(&mut w.store, &env, 1).unwrap();
    let linked = w.store.backlog_item(1).unwrap().task.unwrap();
    let task = w.store.task(headwork_store::TaskId(linked.id)).unwrap();
    assert!(task.keep, "a standing session");
    assert_eq!(task.loop_spec, Some(spec), "with its goal");
}

#[test]
fn a_loop_is_replaced_or_ended_by_an_edit_and_loop_off_takes_keep_back() {
    let w = world();
    let run = |args: &[&str]| {
        let output = cli(&w, args);
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let ok = |args: &[&str]| {
        let (success, error) = run(args);
        assert!(success, "{args:?}: {error}");
    };
    ok(&["backlog", "add", "demo", "Loop work"]);
    ok(&[
        "backlog",
        "edit",
        "1",
        "--loop",
        "faster",
        "--loop-max-cycles",
        "2",
    ]);
    assert_eq!(plan_of_item(&w, 1).keep, Some(true));
    ok(&["backlog", "edit", "1", "--loop", "smaller"]);
    assert_eq!(
        plan_of_item(&w, 1).loop_spec.as_deref(),
        Some(&LoopSpec::new("smaller", None, None).unwrap())
    );
    for (args, words) in [
        (
            vec!["backlog", "edit", "1", "--keep", "off"],
            "`loop off` ends both",
        ),
        (
            vec![
                "backlog",
                "edit",
                "1",
                "--loop",
                "off",
                "--loop-metric",
                "m",
            ],
            "go only with a loop goal",
        ),
        (
            vec!["backlog", "edit", "1", "--loop-max-cycles", "2"],
            "--loop <GOAL>",
        ),
        (
            vec!["backlog", "add", "demo", "Never", "--loop", "off"],
            "a new item takes none",
        ),
        (
            vec!["backlog", "add", "demo", "Never", "--loop", "Off"],
            "a new item takes none",
        ),
        (
            vec!["backlog", "add", "demo", "Never", "--loop", "  "],
            "the loop goal is empty",
        ),
    ] {
        let (success, error) = run(&args);
        assert!(!success && error.contains(words), "{args:?}: {error}");
    }
    ok(&["backlog", "edit", "1", "--loop", "off"]);
    let plan = plan_of_item(&w, 1);
    assert_eq!((plan.loop_spec, plan.keep), (None, None), "both ended");
    ok(&["backlog", "edit", "1", "--loop", "faster"]);
    ok(&["backlog", "edit", "1", "--loop", " OFF ", "--keep", "on"]);
    let plan = plan_of_item(&w, 1);
    assert_eq!(
        (plan.loop_spec, plan.keep),
        (None, Some(true)),
        "keep stays"
    );
    ok(&["backlog", "edit", "1", "--loop", "off"]);
    assert_eq!(
        plan_of_item(&w, 1).keep,
        Some(true),
        "with no loop, `off` leaves keep alone"
    );
}

#[test]
fn a_stored_goal_off_of_an_older_build_is_ended_by_loop_off() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "demo", "Loop work"]);
    m.ok(&["backlog", "edit", "1", "--loop", "faster"]);
    let changed = rusqlite::Connection::open(m.home().join("state.db"))
        .unwrap()
        .execute(
            "UPDATE backlog_items SET loop_goal = 'Off' WHERE id = 1",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1, "the goal an older build could write");
    m.ok(&["backlog", "edit", "1", "--loop", "off"]);
    let store = Store::open(&m.home().join("state.db")).unwrap();
    assert_eq!(store.backlog_plan(1).unwrap().loop_spec, None, "ended");
}

#[test]
fn a_loop_shows_on_the_ticket_and_takes_no_keep_off_in_the_same_edit() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "demo", "Loop work"]);
    let refused = m.run(&["backlog", "edit", "1", "--loop", "x", "--keep", "off"]);
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && error.contains("`loop off` ends both"),
        "{error}"
    );
    assert!(
        !m.ok(&["backlog", "show", "1"]).contains("loop goal"),
        "none"
    );
    m.ok(&[
        "backlog",
        "edit",
        "1",
        "--loop",
        "faster",
        "--loop-max-cycles",
        "2",
        "--loop-metric",
        "bash size.sh",
    ]);
    let shown = m.ok(&["backlog", "show", "1"]);
    for line in [
        "loop goal: faster",
        "loop cycle limit: 2",
        "loop metric: bash size.sh",
    ] {
        assert!(shown.contains(line), "{line}: {shown}");
    }
    let shown: serde_json::Value =
        serde_json::from_str(&m.ok(&["backlog", "show", "1", "--json"])).unwrap();
    assert_eq!(
        (
            &shown["loop_goal"],
            &shown["loop_max_cycles"],
            &shown["loop_metric"]
        ),
        (&"faster".into(), &2.into(), &"bash size.sh".into()),
        "{shown}"
    );
}

#[test]
fn a_worker_can_neither_set_nor_end_a_loop_from_the_cli() {
    let m = Machine::new();
    m.ok(&["backlog", "add", "demo", "Loop work", "--loop", "faster"]);
    m.ok(&["backlog", "add", "demo", "Plain work"]);
    for args in [
        vec!["backlog", "add", "demo", "Sneaky", "--loop", "more loops"],
        vec!["backlog", "edit", "2", "--loop", "more loops"],
        vec!["backlog", "edit", "1", "--loop", "off"],
    ] {
        let refused = m.run_as(m.dir.path(), Some("worker"), &args);
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            error.contains("only the user or the console sets or ends an improvement loop"),
            "{args:?}: {error}"
        );
    }
    let items = json_items(&m, &[]);
    assert_eq!(items.as_array().unwrap().len(), 2, "nothing added");
    let store = Store::open(&m.home().join("state.db")).unwrap();
    assert!(store.backlog_plan(1).unwrap().loop_spec.is_some(), "kept");
    assert!(
        store.backlog_plan(2).unwrap().loop_spec.is_none(),
        "not set"
    );
}
