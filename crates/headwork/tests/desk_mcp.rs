//! The desk's MCP tier against a temporary home, the fake host and an in-process store: it lists the console's tool set,
//! and its writes run the shared ops as the actor `desk`.
//! Its world sets `[dispatch] planned_start = "idea"` so an add with no `start` stays the plain idea these tests follow; the default `go`
//! is tested in `desk_add.rs`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::hook::{HookEnv, HookEvent, run_hook};
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork::ops::mcp_console::CONSOLE_TOOL_NAMES;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::{Actor, Config, Role};
use headwork_store::{EventFilter, NewSession, Store};
use serde_json::{Value, json};

mod common;

const DESK: &str = "desk-session";
const WORKER: &str = "worker-session";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    git: FakeGit,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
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
    for (id, role) in [(DESK, Role::Desk), (WORKER, Role::Worker)] {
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
        dir,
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

    fn proposals_hook(&mut self, event: HookEvent, question: &str, answer: Option<&str>) {
        let temp = self.dir.path().join("temp");
        let slots = headwork::ops::waiting::FakeSlots::hook_of_claude(false);
        let env = HookEnv {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            git: &headwork::ops::hook::Git,
            prs: &self.git,
            exe: Path::new("S:/bin/headwork.exe"),
            temp: &temp,
            slots: &slots,
        };
        let options: Vec<Value> = headwork_core::proposals::ask_options()
            .iter()
            .map(|label| json!({ "label": label }))
            .collect();
        let mut input = json!({
            "session_id": DESK,
            "tool_name": "AskUserQuestion",
            "tool_input": { "questions": [
                { "header": "Proposals", "question": question, "options": options, "multiSelect": false },
            ] },
        });
        if let Some(answer) = answer {
            let mut answers = serde_json::Map::new();
            answers.insert(question.to_owned(), json!(answer));
            input["tool_response"] = json!({ "answers": answers });
        }
        let reply = run_hook(&mut self.store, &env, event, DESK, &input).unwrap();
        assert_eq!(reply.exit, 0, "{reply:?}");
    }

    fn desk(&mut self, name: &str, arguments: &Value) -> (bool, String) {
        self.call(DESK, Role::Desk, name, arguments)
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
fn a_desk_session_lists_exactly_the_console_tool_set() {
    let mut w = world();
    let names = w.names(DESK, Role::Desk);
    let expected: Vec<String> = CONSOLE_TOOL_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .chain(["proposals".to_owned()])
        .collect();
    assert_eq!(names, expected);
    for wanted in [
        "board",
        "backlog_add",
        "task_close",
        "queue",
        "answer",
        "clean",
        "reap",
        "recap_show",
        "review_show",
        "config_show",
        "config_edit",
    ] {
        assert!(names.contains(&wanted.to_owned()), "{wanted}");
    }
    for banned in [
        "spawn",
        "park",
        "resume",
        "report",
        "done",
        "recap",
        "part_spawn",
    ] {
        assert!(!names.contains(&banned.to_owned()), "{banned}");
    }
}

#[test]
fn a_desk_session_is_refused_a_worker_tool() {
    let mut w = world();
    for name in [
        "report",
        "done",
        "recap",
        "part_spawn",
        "job_start",
        "spawn",
    ] {
        let (is_error, text) = w.desk(name, &json!({}));
        assert!(
            is_error && text.contains("not a console tool"),
            "{name}: {text}"
        );
    }
}

#[test]
fn the_read_tools_work_without_a_task_and_see_the_whole_machine() {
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
        let (is_error, text) = w.desk(name, &json!({}));
        assert!(!is_error, "{name}: {text}");
    }
}

#[test]
fn a_desk_add_then_cancel_logs_every_event_as_the_desk() {
    let mut w = world();
    let mark = w.last_event();
    let (is_error, text) = w.desk(
        "backlog_add",
        &json!({ "project": "demo", "text": "a change for a task" }),
    );
    assert!(!is_error, "{text}");
    let id = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()[0]
        .id;
    let (is_error, text) = w.desk(
        "backlog_cancel",
        &json!({ "ids": [id], "reason": "not needed" }),
    );
    assert!(!is_error, "{text}");
    let events = w.events_after(mark);
    assert!(events.len() >= 4, "{events:?}");
    assert!(
        events.iter().all(|event| event.actor == Actor::Desk),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| event.kind == "dash-write"),
        "{events:?}"
    );
}

#[test]
fn config_edit_logs_as_the_desk() {
    let mut w = world();
    std::fs::write(
        w.home.config_path(),
        "[machine]\n\n[desk]\nmodel = \"opus\"\n",
    )
    .unwrap();
    let mark = w.last_event();
    let (is_error, text) = w.desk(
        "config_edit",
        &json!({ "old_text": "model = \"opus\"", "new_text": "model = \"sonnet\"" }),
    );
    assert!(!is_error, "{text}");
    let events = w.events_after(mark);
    let edit = events
        .iter()
        .find(|event| event.kind == "config-edit")
        .unwrap();
    assert_eq!(edit.actor, Actor::Desk);
}

#[test]
fn the_desk_puts_a_round_of_proposals_without_a_task() {
    let mut w = world();
    let two = json!({ "problem": "Runs go on.", "proposals": [
        { "problem": "Broken.", "statement": "One", "background": "Because." },
        { "problem": "Broken.", "statement": "Two", "background": "Because.", "alternatives": ["Else", "Other", "Third"] },
    ] });
    let thin = json!({ "problem": "Runs go on.", "proposals": [
        { "problem": "Broken.", "statement": "One", "background": "Because." },
        { "problem": "Broken.", "statement": "Two", "background": "Because.", "alternatives": ["Else", "Other"] },
    ] });
    let (is_error, text) = w.desk("proposals", &thin);
    assert!(
        is_error && text.contains("at least 3 alternatives"),
        "{text}"
    );
    let plain = json!({ "problem": "Runs go on.", "proposals": [
        { "problem": "Broken.", "statement": "One", "background": "Because." },
        { "problem": "Broken.", "statement": "Two", "background": "Because." },
    ] });
    let (is_error, text) = w.desk("proposals", &plain);
    assert!(
        is_error && text.contains("round 1 must offer the variants"),
        "{text}"
    );
    let (is_error, text) = w.desk("proposals", &two);
    assert!(!is_error, "{text}");
    let round: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(round["round"], json!(1));
    assert!(
        std::fs::read_to_string(round["path"].as_str().unwrap())
            .unwrap()
            .contains("Else")
    );
    let (is_error, text) = w.desk("proposals", &two);
    assert!(is_error && text.contains("still unanswered"), "{text}");
    let question = round["ask_question"].as_str().unwrap().to_owned();
    w.proposals_hook(
        HookEvent::PostToolUse,
        &question,
        Some("Accept all and implement"),
    );
    let (is_error, text) = w.desk("proposals", &two);
    assert!(!is_error, "the answered round is settled: {text}");
}

#[test]
fn desk_open_and_console_open_start_new_sessions_and_refuse_when_the_host_is_down_or_the_project_unknown()
 {
    let mut w = world();
    let main = w
        .dir
        .path()
        .join("demo")
        .display()
        .to_string()
        .replace('\\', "/");
    std::fs::write(
        w.home.config_path(),
        format!(
            "[machine]\n\n[project.demo]\nmain = \"{main}\"\n\
             worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
             deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\n"
        ),
    )
    .unwrap();
    let (error, text) = w.desk("desk_open", &json!({}));
    assert!(!error, "{text}");
    assert_eq!(text, "opened desk");
    let (error, text) = w.desk("console_open", &json!({}));
    assert!(!error, "{text}");
    assert_eq!(text, "opened console");
    let (error, text) = w.desk("desk_open", &json!({ "project": "nope" }));
    assert!(error, "{text}");
    assert!(text.contains("demo"), "names the known projects: {text}");
    w.host.set_down(true);
    let (error, text) = w.desk("desk_open", &json!({}));
    assert!(error, "{text}");
    assert!(text.contains("not running"), "{text}");
    let events = w
        .store
        .events(EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap();
    let opened = events
        .iter()
        .filter(|event| event.kind == "session-open")
        .count();
    assert_eq!(opened, 2, "one event per start");
}

#[test]
fn restart_and_close_tools_are_listed_and_refuse_an_unknown_name_listing_the_live_ones() {
    let mut w = world();
    let names = w.names(DESK, Role::Desk);
    for tool in [
        "desk_restart",
        "console_restart",
        "desk_close",
        "console_close",
        "control_restart",
    ] {
        assert!(names.contains(&tool.to_owned()), "{tool} is listed");
    }
    for tool in ["desk_restart", "desk_close"] {
        let (error, text) = w.desk(tool, &json!({ "name": "desk-9" }));
        assert!(error, "{text}");
        assert!(
            text.contains("no desk runs") || text.contains("live:"),
            "{text}"
        );
    }
    let (error, text) = w.desk("console_close", &json!({}));
    assert!(error && text.contains("no console runs"), "{text}");
}
