//! The console's MCP tier against a temporary home, the fake host and an in-process store: it lists only its own tools,
//! refuses a worker the console-only ones, and its writes run the dashboard's ops as the actor `console`.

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
use headwork_core::{Actor, Config, Role};
use headwork_store::{EventFilter, NewAsk, NewSession, Store};
use serde_json::{Value, json};

const CONSOLE: &str = "console-session";
const WORKER: &str = "worker-session";

struct World {
    _dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    git: FakeGit,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n"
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
                    host: "wmux".to_owned(),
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
        "update",
        "part_spawn",
        "part_drop",
        "report",
        "done",
        "recap",
        "job_start",
        "item_output_add",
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
        is_error && text.contains(headwork_store::ALLOW_ASK_USER_ONLY),
        "{text}"
    );
    let (is_error, text) = w.console("backlog_edit", &json!({ "id": id, "go": true }));
    assert!(is_error, "{text}");
    let (is_error, text) = w.console("backlog_edit", &json!({ "id": id, "append": "a note" }));
    assert!(!is_error, "{text}");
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

fn plain_task(w: &mut World, slug: &str) -> headwork_store::Task {
    w.store
        .create_task(
            &w.config,
            &headwork_store::NewTask {
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new(slug).unwrap(),
                    kind: "task".to_owned(),
                    model: Some(headwork_core::Model::Sonnet),
                    effort: None,
                    in_main: false,
                    keep: false,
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
fn backlog_edit_sets_an_epics_integration_branch_and_refuses_it_on_an_item() {
    let mut w = world();
    let mut draft = headwork_core::backlog::parse("## demo\n\n- [ ] an epic\n")
        .items
        .remove(0);
    draft.status = headwork_core::backlog::BacklogStatus::Backlog;
    let epic = w
        .store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            headwork_core::backlog::BacklogActor::User,
            None,
            &headwork_store::ItemShape {
                kind: Some(headwork_core::backlog::ItemKind::Epic),
                ..headwork_store::ItemShape::default()
            },
        )
        .unwrap()
        .id;
    w.console(
        "backlog_add",
        &json!({ "project": "demo", "text": "an item" }),
    );
    let plain = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .into_iter()
        .find(|item| item.id != epic)
        .unwrap()
        .id;
    assert!(!w.store.epic_integration(epic).unwrap(), "plain by default");
    let (is_error, text) = w.console("backlog_edit", &json!({ "id": epic, "integration": true }));
    assert!(!is_error, "{text}");
    assert!(w.store.epic_integration(epic).unwrap());
    let (is_error, text) = w.console("backlog_edit", &json!({ "id": plain, "integration": true }));
    assert!(is_error && text.contains("not an epic"), "{text}");
}
