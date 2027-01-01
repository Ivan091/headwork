//! The console's MCP tier against a temporary home, the fake host and an in-process store: it lists only its own tools,
//! refuses a worker the console-only ones, and its writes run the shared ops as the actor `console`.
//! Its world sets `[dispatch] planned_start = "idea"` so an add with no `start` stays the plain idea these tests follow; the default `go`
//! is tested in `desk_add.rs`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork::ops::mcp_console::CONSOLE_TOOL_NAMES;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::AskKind;
use headwork_core::backlog::{BacklogActor, OutputKind, Target};
use headwork_core::{Actor, Config, Role};
use headwork_store::{BacklogMove, EventFilter, NewAsk, NewOutput, NewSession, Store};
use serde_json::{Value, json};

mod common;

const CONSOLE: &str = "console-session";
const WORKER: &str = "worker-session";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    git: FakeGit,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n\n\
         [dispatch]\nplanned_start = \"idea\"\n"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    for (id, role) in [(CONSOLE, Role::Console), (WORKER, Role::Worker)] {
        store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role,
                    rc_name: id.to_owned(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::Hook,
            )
            .unwrap();
    }
    World {
        _dir: dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        git: FakeGit::new(),
    }
}

impl World {
    fn request(&mut self, session: &str, role: Role, method: &str, params: &Value) -> Value {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        Server::new(
            &mut self.store,
            env,
            &self.git,
            Identity::recorded(session, role),
        )
        .handle(&message)
        .unwrap()["result"]
            .clone()
    }

    fn call(&mut self, session: &str, role: Role, name: &str, arguments: &Value) -> (bool, String) {
        let result = self.request(
            session,
            role,
            "tools/call",
            &json!({ "name": name, "arguments": arguments }),
        );
        (
            result["isError"].as_bool().unwrap(),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn console(&mut self, name: &str, arguments: &Value) -> (bool, String) {
        self.call(CONSOLE, Role::Console, name, arguments)
    }

    fn names(&mut self, session: &str, role: Role) -> Vec<String> {
        self.request(session, role, "tools/list", &json!({}))["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn last_event(&self) -> i64 {
        self.store
            .events(EventFilter {
                task: None,
                limit: 1000,
            })
            .unwrap()
            .last()
            .map_or(0, |event| event.id)
    }

    fn events_after(&self, mark: i64) -> Vec<headwork_store::EventRecord> {
        self.store
            .events(EventFilter {
                task: None,
                limit: 1000,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.id > mark)
            .collect()
    }
}

#[test]
fn a_console_session_lists_exactly_the_console_tools() {
    let mut w = world();
    let names = w.names(CONSOLE, Role::Console);
    let expected: Vec<String> = CONSOLE_TOOL_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    assert_eq!(names, expected);
    for banned in [
        "spawn",
        "park",
        "resume",
        "part_spawn",
        "part_drop",
        "report",
        "done",
        "recap",
        "job_start",
    ] {
        assert!(!names.contains(&banned.to_owned()), "{banned}");
    }
}

#[test]
fn a_worker_neither_lists_nor_runs_a_console_only_tool() {
    let mut w = world();
    let worker = w.names(WORKER, Role::Worker);
    for name in [
        "backlog_edit",
        "task_close",
        "queue",
        "answer",
        "clean",
        "reap",
        "log",
        "usage",
        "digest",
        "status",
    ] {
        assert!(!worker.contains(&name.to_owned()), "{name}");
        let (is_error, text) = w.call(WORKER, Role::Worker, name, &json!({ "dry_run": true }));
        assert!(is_error && text.contains("console"), "{name}: {text}");
    }
}

#[test]
fn a_console_session_is_refused_a_worker_tool() {
    let mut w = world();
    for name in [
        "report",
        "done",
        "recap",
        "part_spawn",
        "job_start",
        "spawn",
    ] {
        let (is_error, text) = w.console(name, &json!({}));
        assert!(
            is_error && text.contains("not a console tool"),
            "{name}: {text}"
        );
    }
}

#[test]
fn the_read_tools_work_without_a_task() {
    let mut w = world();
    for name in [
        "board",
        "inbox",
        "status",
        "backlog_list",
        "job_status",
        "log",
        "usage",
        "digest",
    ] {
        let (is_error, text) = w.console(name, &json!({}));
        assert!(!is_error, "{name}: {text}");
    }
}

#[test]
fn the_log_tool_leaves_out_item_tool_calls() {
    let mut w = world();
    w.store
        .append_event(
            Actor::Hook,
            None,
            Some(WORKER),
            headwork_store::EVENT_ITEM_TOOL_CALL,
            &json!({ "tool": "item_show", "ok": true, "chars": 1 }),
        )
        .unwrap();
    let (is_error, text) = w.console("log", &json!({ "limit": 1 }));
    assert!(!is_error, "{text}");
    assert!(
        text.contains("projects-synced") || text.contains("session"),
        "the limit counts only what is shown: {text}"
    );
    assert!(
        !text.contains(headwork_store::EVENT_ITEM_TOOL_CALL),
        "{text}"
    );
}

#[test]
fn a_console_add_then_cancel_logs_every_event_as_the_console() {
    let mut w = world();
    let mark = w.last_event();
    let (is_error, text) = w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": "try the console" }),
    );
    assert!(!is_error, "{text}");
    let id = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()[0]
        .id;
    let (is_error, text) = w.console(
        "backlog_cancel",
        &json!({ "ids": [id], "reason": "not needed" }),
    );
    assert!(!is_error, "{text}");
    let events = w.events_after(mark);
    assert!(events.len() >= 4, "{events:?}");
    assert!(
        events.iter().all(|event| event.actor == Actor::Console),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| event.kind == "dash-write"),
        "{events:?}"
    );
}

#[test]
fn backlog_edit_never_takes_allowed_commands_or_go() {
    let mut w = world();
    w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": "edit me" }),
    );
    let id = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()[0]
        .id;
    let (is_error, text) = w.console(
        "backlog_edit",
        &json!({ "id": id, "allow_ask": ["rm -rf x"] }),
    );
    assert!(
        is_error && text.contains("unknown field `allow_ask`"),
        "{text}"
    );
    let (is_error, text) = w.console("backlog_edit", &json!({ "id": id, "go": true }));
    assert!(is_error, "{text}");
    let (is_error, text) = w.console("backlog_edit", &json!({ "id": id, "append": "a note" }));
    assert!(!is_error, "{text}");
}

fn unread_explored_item(w: &mut World, slug: &str) -> i64 {
    let explorer = explore_task(w, slug);
    w.console("backlog_add", &json!({ "project": "demo", "text": slug }));
    let id = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .into_iter()
        .find(|item| item.draft.text == slug)
        .unwrap()
        .id;
    w.store
        .move_backlog_item(
            id,
            &BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    w.store
        .add_output(
            &NewOutput {
                item_id: id,
                task_id: Some(explorer.id.0),
                kind: OutputKind::Report,
                title: "findings",
                body: "body",
                url: None,
                path: None,
                meta: None,
                created_by: "explorer",
            },
            Actor::User,
        )
        .unwrap();
    id
}

#[test]
fn backlog_read_all_marks_every_unread_result_as_the_console() {
    let mut w = world();
    let first = unread_explored_item(&mut w, "first");
    let second = unread_explored_item(&mut w, "second");
    assert_eq!(w.store.unread_results().unwrap().len(), 2, "unread");
    let (is_error, text) = w.console("backlog_read", &json!({ "id": first, "all": true }));
    assert!(is_error && text.contains("not both"), "{text}");
    let (is_error, text) = w.console("backlog_read", &json!({}));
    assert!(is_error && text.contains("`all: true`"), "{text}");
    assert_eq!(
        w.store.unread_results().unwrap().len(),
        2,
        "refusals mark nothing"
    );
    let mark = w.last_event();
    let (is_error, text) = w.console("backlog_read", &json!({ "all": true }));
    assert!(!is_error, "{text}");
    assert!(w.store.unread_results().unwrap().is_empty(), "all read");
    let reads: Vec<_> = w
        .events_after(mark)
        .into_iter()
        .filter(|event| event.kind == headwork_store::EVENT_ITEM_READ)
        .collect();
    let mut items: Vec<i64> = reads
        .iter()
        .map(|event| event.data["item"].as_i64().unwrap())
        .collect();
    items.sort_unstable();
    assert_eq!(items, vec![first, second], "one item-read each");
    assert!(
        reads.iter().all(|event| event.actor == Actor::Console),
        "{reads:?}"
    );
}

#[test]
fn clean_and_reap_need_dry_run_named() {
    let mut w = world();
    let (is_error, text) = w.console("clean", &json!({}));
    assert!(is_error && text.contains("dry_run"), "{text}");
    let (is_error, text) = w.console("clean", &json!({ "dry_run": true }));
    assert!(!is_error, "{text}");
    let (is_error, text) = w.console("reap", &json!({ "dry_run": true }));
    assert!(!is_error, "{text}");
}

#[test]
fn answer_goes_through_the_ops_answer_as_the_console() {
    let mut w = world();
    let (is_error, text) = w.console("answer", &json!({ "ask": 99, "choice": "1" }));
    assert!(is_error && text.contains("no ask"), "{text}");
    let ask = w
        .store
        .open_ask(
            &NewAsk {
                task_id: None,
                session_id: None,
                kind: AskKind::Question,
                question: "Keep the worktree?".to_owned(),
                options: vec!["Keep".to_owned(), "Delete".to_owned()],
                header: None,
            },
            Actor::Tick,
        )
        .unwrap();
    let mark = w.last_event();
    let (is_error, text) = w.console("answer", &json!({ "ask": ask.0, "choice": "2" }));
    assert!(!is_error, "{text}");
    assert!(text.contains("Delete"), "{text}");
    let events = w.events_after(mark);
    assert!(
        events.iter().all(|event| event.actor == Actor::Console),
        "{events:?}"
    );
}

fn explore_task(w: &mut World, slug: &str) -> headwork_store::Task {
    task_of_kind(w, slug, "explore")
}

fn plain_task(w: &mut World, slug: &str) -> headwork_store::Task {
    task_of_kind(w, slug, "task")
}

fn task_of_kind(w: &mut World, slug: &str, kind: &str) -> headwork_store::Task {
    task_kept(w, slug, kind, false)
}

fn task_kept(w: &mut World, slug: &str, kind: &str, keep: bool) -> headwork_store::Task {
    w.store
        .create_task(
            &w.config,
            &headwork_store::NewTask {
                loop_spec: None,
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new(slug).unwrap(),
                    kind: kind.to_owned(),
                    model: Some(headwork_core::Model::Sonnet),
                    effort: None,
                    in_main: false,
                    keep,
                    close: headwork_core::CloseMode::Silent,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: format!("briefs/demo-{slug}.md"),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
}

#[test]
fn task_keep_makes_a_task_standing_as_the_console_and_task_close_releases_it() {
    let mut w = world();
    let task = plain_task(&mut w, "workshop");
    let (is_error, text) = w.console("task_keep", &json!({ "task": task.id.0 }));
    assert!(
        is_error && text.contains("silent"),
        "a silent task is refused: {text}"
    );
    w.store
        .set_task_close(
            task.id,
            headwork_core::CloseMode::Confirm,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let mark = w.last_event();
    let (is_error, text) = w.console("task_keep", &json!({ "task": task.id.0 }));
    assert!(!is_error, "{text}");
    assert!(w.store.task(task.id).unwrap().keep, "keep is set");
    let events = w.events_after(mark);
    let set = events
        .iter()
        .find(|event| event.kind == headwork_store::EVENT_KEEP_SET)
        .unwrap();
    assert_eq!(set.actor, Actor::Console, "{set:?}");
    assert_eq!(set.data["via"], "console", "{set:?}");
    let (is_error, text) = w.console("task_close", &json!({ "task": task.id.0 }));
    assert!(!is_error, "{text}");
    assert!(
        !w.store.task(task.id).unwrap().keep,
        "release still clears it"
    );
}

#[test]
fn task_keep_refuses_a_dropped_task_and_an_unknown_one() {
    let mut w = world();
    let task = plain_task(&mut w, "gone");
    w.store
        .set_task_close(
            task.id,
            headwork_core::CloseMode::Confirm,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let (is_error, text) = w.console("task_drop", &json!({ "task": task.id.0, "reason": "x" }));
    assert!(!is_error, "{text}");
    let (is_error, text) = w.console("task_keep", &json!({ "task": task.id.0 }));
    assert!(is_error, "{text}");
    assert!(!w.store.task(task.id).unwrap().keep, "not standing");
    let (is_error, text) = w.console("task_keep", &json!({ "task": 999 }));
    assert!(is_error, "{text}");
}

#[test]
fn task_close_of_a_queued_standing_session_releases_and_closes_it() {
    let mut w = world();
    let task = task_kept(&mut w, "workshop", "task", true);
    let mark = w.last_event();
    let (is_error, text) = w.console("task_close", &json!({ "task": task.id.0 }));
    assert!(
        !is_error,
        "a queued standing session has no session to finish it: {text}"
    );
    let after = w.store.task(task.id).unwrap();
    assert!(!after.keep, "keep is cleared");
    assert!(
        matches!(
            after.state,
            headwork_core::TaskState::Closing | headwork_core::TaskState::Closed
        ),
        "{:?}",
        after.state
    );
    let events = w.events_after(mark);
    let cleared = events
        .iter()
        .find(|event| event.kind == headwork_store::EVENT_KEEP_CLEARED)
        .unwrap();
    assert_eq!(cleared.actor, Actor::Console, "{cleared:?}");
    assert_eq!(cleared.data["via"], "console", "{cleared:?}");
}

#[test]
fn task_close_and_drop_reach_the_ops_as_the_console() {
    let mut w = world();
    let (is_error, text) = w.console("task_close", &json!({ "task": 999 }));
    assert!(is_error, "{text}");
    let task = plain_task(&mut w, "closing");
    let mark = w.last_event();
    let (is_error, text) = w.console(
        "task_drop",
        &json!({ "task": task.id.0, "reason": "the user said so" }),
    );
    assert!(!is_error, "{text}");
    let events = w.events_after(mark);
    assert!(
        events.iter().any(|event| event.kind == "dash-write"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| event.actor == Actor::Console || event.actor == Actor::Tick),
        "{events:?}"
    );
}

#[test]
fn the_console_lists_the_config_and_read_tools() {
    let mut w = world();
    let names = w.names(CONSOLE, Role::Console);
    for name in ["recap_show", "review_show", "config_show", "config_edit"] {
        assert!(names.contains(&name.to_owned()), "{name}");
    }
    let worker = w.names(WORKER, Role::Worker);
    for name in ["recap_show", "review_show", "config_show", "config_edit"] {
        assert!(!worker.contains(&name.to_owned()), "{name}");
        let (is_error, text) = w.call(WORKER, Role::Worker, name, &json!({}));
        assert!(is_error && text.contains("console"), "{name}: {text}");
    }
}

fn snapshot_files(w: &World) -> Vec<std::path::PathBuf> {
    let folder = w.home.root().join("snapshots");
    std::fs::read_dir(folder)
        .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
        .unwrap_or_default()
}

#[test]
fn the_console_lists_snapshot_and_a_worker_cannot_call_it() {
    let mut w = world();
    assert!(
        w.names(CONSOLE, Role::Console)
            .contains(&"snapshot".to_owned())
    );
    assert!(
        !w.names(WORKER, Role::Worker)
            .contains(&"snapshot".to_owned())
    );
    let (is_error, text) = w.call(WORKER, Role::Worker, "snapshot", &json!({}));
    assert!(is_error && text.contains("console"), "{text}");
}

#[test]
fn the_update_tool_is_for_the_desk_and_the_console_and_logs_who_asked() {
    let mut w = world();
    for (session, role) in [(CONSOLE, Role::Console), ("desk-session", Role::Desk)] {
        assert!(
            w.names(session, role).contains(&"update".to_owned()),
            "{role:?} lists update"
        );
    }
    assert!(!w.names(WORKER, Role::Worker).contains(&"update".to_owned()));
    let (is_error, text) = w.call(WORKER, Role::Worker, "update", &json!({}));
    assert!(is_error && text.contains("console"), "{text}");
    let mark = w.last_event();
    for (session, role, by) in [
        (CONSOLE, Role::Console, "console"),
        ("desk-session", Role::Desk, "desk"),
    ] {
        w.call(session, role, "update", &json!({}));
        let triggers: Vec<_> = w
            .events_after(mark)
            .into_iter()
            .filter(|event| event.kind == "update-triggered" && event.data["by"] == by)
            .collect();
        assert_eq!(triggers.len(), 1, "{by}: one update-triggered");
        assert_eq!(
            triggers[0].data["args"],
            json!(["update"]),
            "{by}: a plain update"
        );
    }
}

#[test]
fn snapshot_writes_one_file_returns_its_path_and_text_and_logs_nothing() {
    let mut w = world();
    let mark = w.last_event();
    let (is_error, text) = w.console("snapshot", &json!({}));
    assert!(!is_error, "{text}");
    let files = snapshot_files(&w);
    assert_eq!(files.len(), 1, "{files:?}");
    let written = std::fs::read_to_string(&files[0]).unwrap();
    assert!(
        text.starts_with(&format!("{} (", headwork::link::autolink(&files[0]))),
        "{text}"
    );
    assert!(!text.contains('\x1b'), "{text}");
    assert!(
        text.contains(&format!("({} bytes)", written.len())),
        "{text}"
    );
    assert!(text.ends_with(&written), "{text}");
    assert_eq!(w.last_event(), mark, "no event");
}

#[test]
fn snapshot_with_all_works() {
    let mut w = world();
    let (is_error, text) = w.console("snapshot", &json!({ "all": true }));
    assert!(!is_error, "{text}");
    assert_eq!(snapshot_files(&w).len(), 1);
}

const CONFIG: &str = "[machine]\n\n[console]\nmodel = \"haiku\"\n";

fn write_config(w: &World) {
    std::fs::write(w.home.config_path(), CONFIG).unwrap();
}

#[test]
fn config_show_gives_the_text_and_the_check() {
    let mut w = world();
    write_config(&w);
    let (is_error, text) = w.console("config_show", &json!({}));
    assert!(!is_error, "{text}");
    assert!(text.contains("model = \"haiku\""), "{text}");
    assert!(text.contains("config.toml is valid"), "{text}");
}

#[test]
fn config_edit_replaces_once_keeps_a_backup_and_logs_as_the_console() {
    let mut w = world();
    write_config(&w);
    let mark = w.last_event();
    let (is_error, text) = w.console(
        "config_edit",
        &json!({ "old_text": "model = \"haiku\"", "new_text": "model = \"sonnet\"" }),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("valid"), "{text}");
    let now = std::fs::read_to_string(w.home.config_path()).unwrap();
    assert!(now.contains("model = \"sonnet\""), "{now}");
    let backup = w
        .home
        .config_path()
        .with_file_name(headwork::ops::hook::CONSOLE_CONFIG_BACKUP);
    assert_eq!(std::fs::read_to_string(backup).unwrap(), CONFIG);
    let events = w.events_after(mark);
    let edit = events
        .iter()
        .find(|event| event.kind == "config-edit")
        .unwrap();
    assert_eq!(edit.actor, Actor::Console);
}

#[test]
fn config_edit_that_fails_the_check_is_put_back() {
    let mut w = world();
    write_config(&w);
    let (is_error, text) = w.console(
        "config_edit",
        &json!({ "old_text": "model = \"haiku\"", "new_text": "model = \"gpt\"" }),
    );
    assert!(is_error, "{text}");
    assert!(
        text.contains("put back") && text.contains("problem"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(w.home.config_path()).unwrap(),
        CONFIG
    );
}

#[test]
fn config_edit_refuses_text_that_is_missing_or_occurs_twice() {
    let mut w = world();
    let doubled = format!("{CONFIG}\n[tick]\nevery_s = 60\n# model = \"haiku\"\n");
    std::fs::write(w.home.config_path(), &doubled).unwrap();
    let (is_error, text) = w.console(
        "config_edit",
        &json!({ "old_text": "nowhere", "new_text": "x" }),
    );
    assert!(is_error && text.contains("not in config.toml"), "{text}");
    let (is_error, text) = w.console(
        "config_edit",
        &json!({ "old_text": "model = \"haiku\"", "new_text": "x" }),
    );
    assert!(is_error && text.contains("2 times"), "{text}");
    assert_eq!(
        std::fs::read_to_string(w.home.config_path()).unwrap(),
        doubled
    );
}

#[test]
fn recap_show_reads_a_tasks_newest_recap_and_review_show_a_review() {
    let mut w = world();
    let task = plain_task(&mut w, "talk");
    let (is_error, text) = w.console("recap_show", &json!({ "task": task.name.to_string() }));
    assert!(!is_error && text.contains("has no recap"), "{text}");
    w.store
        .add_recap(
            &headwork_store::NewRecap {
                task_id: Some(task.id),
                session_id: None,
                kind: headwork_core::RecapKind::Session,
                body: "next: ship it",
            },
            Actor::Worker,
        )
        .unwrap();
    let (is_error, text) = w.console("recap_show", &json!({ "task": task.name.to_string() }));
    assert!(!is_error && text.contains("next: ship it"), "{text}");
    let (is_error, text) = w.console("recap_show", &json!({ "task": "demo-nothing" }));
    assert!(is_error && text.contains("no task named"), "{text}");
    let review = w
        .store
        .request_review(
            task.id,
            "code",
            headwork_core::review::Level::Standard,
            "",
            Actor::User,
        )
        .unwrap();
    let (is_error, text) = w.console("review_show", &json!({ "review": review.id }));
    assert!(!is_error, "{text}");
    let shown: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(shown["review"], review.id, "{text}");
    let (is_error, text) = w.console("review_show", &json!({ "review": 9999 }));
    assert!(is_error && text.contains("no review"), "{text}");
}

#[test]
fn the_console_has_no_proposals_tool() {
    let mut w = world();
    assert!(
        !w.names(CONSOLE, Role::Console)
            .contains(&"proposals".to_owned())
    );
    let (is_error, text) = w.console(
        "proposals",
        &json!({ "proposals": [{ "statement": "A", "background": "B" }] }),
    );
    assert!(is_error && text.contains("not a console tool"), "{text}");
}

#[test]
fn a_console_add_takes_a_title_and_a_long_brief_and_refuses_a_long_text_by_the_shared_rule() {
    let mut w = world();
    let (is_error, text) = w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": "x".repeat(9000) }),
    );
    assert!(
        is_error
            && text.contains(
                "`text` is 9000 characters, at most 8000: put the detail in `brief` (up to 20000) or add it afterwards with \
                 item_output_add (kind plan)"
            ),
        "{text}"
    );
    let brief = "b".repeat(18000);
    let (is_error, text) = w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": "Short text", "title": "A short title", "brief": brief }),
    );
    assert!(!is_error, "{text}");
    let item = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(item.title, "A short title");
    assert_eq!(w.store.backlog_plan(item.id).unwrap().brief, Some(brief));
    let (is_error, text) = w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": "x", "brief": "b".repeat(20001) }),
    );
    assert!(
        is_error && text.contains("`brief` is 20001 characters, at most 20000"),
        "{text}"
    );
}

#[test]
fn an_edit_of_the_due_date_succeeds_on_an_item_stored_over_the_text_cap() {
    let mut w = world();
    let draft = headwork_core::backlog::BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: "x".repeat(9000),
        notes: Vec::new(),
        status: headwork_core::backlog::BacklogStatus::Backlog,
        owner: headwork_core::backlog::BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let id = w
        .store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            BacklogActor::User,
            None,
            &headwork_store::ItemShape::default(),
        )
        .unwrap()
        .id;
    let (is_error, text) = w.console("backlog_edit", &json!({ "id": id, "due": "2027-01-15" }));
    assert!(!is_error, "{text}");
    let (is_error, text) = w.console(
        "backlog_edit",
        &json!({ "id": id, "text": "y".repeat(8001) }),
    );
    assert!(
        is_error && text.contains("`text` is 8001 characters"),
        "{text}"
    );
}

#[test]
fn a_console_stores_an_output_on_the_item_it_names() {
    let mut w = world();
    w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": "Weigh it", "start": "idea" }),
    );
    let id = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()[0]
        .id;
    let (is_error, text) = w.console(
        "item_output_add",
        &json!({ "kind": "note", "title": "N", "body": "x" }),
    );
    assert!(is_error && text.contains("`id` is required"), "{text}");
    let (is_error, text) = w.console(
        "item_output_add",
        &json!({ "id": id, "kind": "note", "title": "N", "body": "x" }),
    );
    assert!(!is_error, "{text}");
    let stored = w.store.item_outputs(id).unwrap().current;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].created_by, "console");
    assert_eq!(stored[0].task_id, None);
}

fn added_idea(w: &mut World, text: &str) -> i64 {
    w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": text, "start": "idea" }),
    );
    w.store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id
}

#[test]
fn a_numeric_string_and_a_single_value_are_accepted() {
    let mut w = world();
    let id = added_idea(&mut w, "Weigh it");
    let (is_error, text) = w.console(
        "item_show",
        &json!({ "id": id.to_string(), "include": "asks" }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.console(
        "backlog_cancel",
        &json!({ "ids": id.to_string(), "reason": "no" }),
    );
    assert!(!is_error, "{text}");
}

#[test]
fn blocking_a_blocked_item_replaces_the_note_and_a_refused_start_names_the_next_step() {
    let mut w = world();
    let id = added_idea(&mut w, "Weigh it");
    let (is_error, text) = w.console("backlog_start", &json!({ "id": id }));
    assert!(
        is_error
            && text.contains("never analyzed")
            && text.contains("backlog_analyze")
            && text.contains("`now`"),
        "{text}"
    );
    for (reason, note) in [("decision", "first"), ("event", "second")] {
        let (is_error, text) = w.console(
            "backlog_block",
            &json!({ "id": id, "reason": reason, "note": note }),
        );
        assert!(!is_error, "{text}");
    }
    let (_, shown) = w.console("item_show", &json!({ "id": id }));
    assert!(
        shown.contains("\"second\"") && !shown.contains("\"first\""),
        "{shown}"
    );
    let (is_error, text) = w.console("backlog_unblock", &json!({ "id": id }));
    assert!(!is_error, "{text}");
    let (_, shown) = w.console("item_show", &json!({ "id": id }));
    assert!(shown.contains("\"status\": \"backlog\""), "{shown}");
}

#[test]
fn task_keep_refuses_a_review_task_and_a_start_past_the_standing_cap() {
    let mut w = world();
    let review = task_of_kind(&mut w, "reviewer", "review");
    let first = task_kept(&mut w, "one", "task", true);
    task_kept(&mut w, "two", "task", true);
    task_kept(&mut w, "three", "task", true);
    let over = plain_task(&mut w, "four");
    for task in [&review, &first, &over] {
        w.store
            .set_task_close(
                task.id,
                headwork_core::CloseMode::Confirm,
                headwork_core::DecidedBy::User,
                Actor::User,
            )
            .unwrap();
    }
    let (is_error, text) = w.console("task_keep", &json!({ "task": review.id.0 }));
    assert!(is_error && text.contains("review task"), "{text}");
    let (is_error, text) = w.console("task_keep", &json!({ "task": over.id.0 }));
    assert!(
        is_error && text.contains("capped at `[standing] max` = 3") && text.contains("demo-one"),
        "{text}"
    );
    assert!(!w.store.task(over.id).unwrap().keep, "not standing");
    let (is_error, text) = w.console("task_keep", &json!({ "task": first.id.0 }));
    assert!(!is_error, "a standing session stays one at the cap: {text}");
}

#[test]
fn task_keep_refuses_a_part() {
    let mut w = world();
    let request = |slug: &str| headwork_core::TaskRequest {
        project: headwork_core::ProjectName::new("demo").unwrap(),
        slug: headwork_core::Slug::new(slug).unwrap(),
        kind: "task".to_owned(),
        model: Some(headwork_core::Model::Sonnet),
        effort: None,
        in_main: false,
        keep: false,
        close: headwork_core::CloseMode::Confirm,
        review: None,
        decision: None,
        merge: headwork_core::MergeMode::Ask,
    };
    let mut create = |slug: &str, shape| {
        w.store
            .create_task(
                &w.config,
                &headwork_store::NewTask {
                    loop_spec: None,
                    request: request(slug),
                    brief_path: format!("briefs/demo-{slug}.md"),
                    depends_on: None,
                    permission_mode: headwork_core::PermissionMode::Auto,
                    shape,
                    holds: headwork_core::backlog::TaskHolds::default(),
                },
                Actor::User,
            )
            .unwrap()
    };
    let lead = create("lead", headwork_core::TaskShape::Lead);
    let part = create(
        "lead-piece",
        headwork_core::TaskShape::Part { parent: lead.id },
    );
    let (is_error, text) = w.console("task_keep", &json!({ "task": part.id.0 }));
    assert!(is_error && text.contains("is a part"), "{text}");
    assert!(!w.store.task(part.id).unwrap().keep, "not standing");
}
