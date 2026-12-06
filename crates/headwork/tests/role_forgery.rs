//! The role of an MCP or CLI caller comes from the store's session row, never from `HEADWORK_ROLE`: a session that sets
//! the variable to `orchestrator` gains no orchestrator tool and no backlog write, run against the real binary.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use headwork::ops::mcp::PROTOCOL_VERSION;
use headwork_core::{Actor, Role};
use headwork_store::{NewSession, Store};
use serde_json::{Value, json};

const WORKER_ID: &str = "0b6c1d2e-0000-4000-8000-0000000000a1";
const ORCHESTRATOR_ID: &str = "0b6c1d2e-0000-4000-8000-0000000000a2";

/// Records a session of `role` in the store at `home`, as the launcher does before `claude` starts.
fn record_session(home: &Path, id: &str, role: Role) {
    let mut store = Store::open(&home.join("state.db")).unwrap();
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

fn home_with_config(root: &Path) -> std::path::PathBuf {
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    std::fs::write(
        home.join("config.toml"),
        std::fs::read_to_string(fixture).unwrap(),
    )
    .unwrap();
    home
}

fn headwork(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_headwork"));
    command
        .env_remove("HEADWORK_SESSION")
        .env_remove("HEADWORK_ROLE")
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"));
    command
}

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
}

impl Server {
    fn start(home: &Path, session: &str, claimed_role: &str) -> Self {
        let mut child = headwork(home)
            .args(["mcp", "--serve"])
            .env("HEADWORK_SESSION", session)
            .env("HEADWORK_ROLE", claimed_role)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut server = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            next_id: 1,
        };
        server.request(
            "initialize",
            &json!({ "protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }),
        );
        server
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.input, "{message}").unwrap();
        self.input.flush().unwrap();
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).unwrap() > 0,
                "the server ended early"
            );
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == id {
                return reply;
            }
        }
    }

    fn tools(&mut self) -> Vec<String> {
        let reply = self.request("tools/list", &json!({}));
        reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn call(&mut self, name: &str) -> Value {
        self.request("tools/call", &json!({ "name": name, "arguments": {} }))
    }

    fn finish(mut self) {
        drop(self.input);
        self.child.wait().unwrap();
    }
}

fn is_error(reply: &Value) -> bool {
    reply.get("error").is_some() || reply["result"]["isError"] == true
}

fn text_of(reply: &Value) -> String {
    reply["result"]["content"][0]["text"]
        .as_str()
        .map_or_else(|| reply.to_string(), str::to_owned)
}

#[test]
fn a_worker_session_claiming_the_orchestrator_role_gets_the_workers_tools_only() {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    record_session(&home, WORKER_ID, Role::Worker);
    let mut server = Server::start(&home, WORKER_ID, "orchestrator");
    let tools = server.tools();
    assert!(tools.contains(&"report".to_owned()), "{tools:?}");
    for orchestrator_tool in [
        "spawn",
        "close",
        "update",
        "queue",
        "backlog_add",
        "item_read",
        "item_unread",
    ] {
        assert!(
            !tools.contains(&orchestrator_tool.to_owned()),
            "{orchestrator_tool} in {tools:?}"
        );
    }
    let reply = server.call("spawn");
    assert!(is_error(&reply), "{reply}");
    assert!(
        text_of(&reply).contains("is a tool of the orchestrator role"),
        "{reply}"
    );
    server.finish();
}

#[test]
fn an_unknown_session_claiming_the_orchestrator_role_sees_no_tools() {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    let mut server = Server::start(&home, "no-such-session", "orchestrator");
    assert_eq!(server.tools(), Vec::<String>::new());
    let reply = server.call("board");
    assert!(is_error(&reply), "{reply}");
    server.finish();
}

#[test]
fn an_orchestrator_session_keeps_its_tools_whatever_the_environment_claims() {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    record_session(&home, ORCHESTRATOR_ID, Role::Orchestrator);
    let mut server = Server::start(&home, ORCHESTRATOR_ID, "worker");
    let tools = server.tools();
    assert!(tools.contains(&"spawn".to_owned()), "{tools:?}");
    server.finish();
}

#[test]
fn the_backlog_cli_refuses_an_unknown_session_claiming_the_orchestrator_role() {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    let output = headwork(&home)
        .args(["backlog", "add", "me-sim", "x"])
        .env("HEADWORK_SESSION", "no-such-session")
        .env("HEADWORK_ROLE", "orchestrator")
        .output()
        .unwrap();
    assert!(!output.status.success(), "the write is refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("names a session headwork does not know"),
        "{stderr}"
    );
}

fn user_run(home: &Path, args: &[&str]) -> std::process::Output {
    headwork(home).args(args).output().unwrap()
}

fn worker_claiming_orchestrator(home: &Path, args: &[&str]) -> std::process::Output {
    headwork(home)
        .args(args)
        .env("HEADWORK_SESSION", "s-mine")
        .env("HEADWORK_ROLE", "orchestrator")
        .output()
        .unwrap()
}

fn new_task(store: &mut Store, config: &headwork_core::Config, slug: &str) -> headwork_store::Task {
    use headwork_core::{
        CloseMode, MergeMode, Model, PermissionMode, ProjectName, Slug, TaskRequest, TaskShape,
    };
    store
        .create_task(
            config,
            &headwork_store::NewTask {
                request: TaskRequest {
                    project: ProjectName::new("me-sim").unwrap(),
                    slug: Slug::new(slug).unwrap(),
                    kind: "task".to_owned(),
                    model: Some(Model::Haiku),
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: MergeMode::Ask,
                },
                brief_path: format!("{slug}.md"),
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                shape: TaskShape::Lead,
            },
            Actor::User,
        )
        .unwrap()
}

#[test]
fn a_real_worker_claiming_the_orchestrator_role_changes_nothing_of_another_task_or_the_backlog() {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    let config = headwork_core::Config::parse_tuned(
        &std::fs::read_to_string(home.join("config.toml")).unwrap(),
        "test",
    )
    .unwrap();
    let added = user_run(&home, &["backlog", "add", "me-sim", "an item of the user"]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let (other_id, other_name, other_state) = {
        let mut store = Store::open(&home.join("state.db")).unwrap();
        let mine = new_task(&mut store, &config, "mine");
        let other = new_task(&mut store, &config, "other");
        store
            .record_session(
                &NewSession {
                    id: "s-mine".to_owned(),
                    task_id: Some(mine.id),
                    role: Role::Worker,
                    rc_name: "mine".to_owned(),
                    host: "fake".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        (
            other.id,
            other.name.to_string(),
            store.task(other.id).unwrap().state,
        )
    };

    let closed = worker_claiming_orchestrator(&home, &["close", &other_name]);
    assert!(!closed.status.success(), "the close is refused");
    let stderr = String::from_utf8_lossy(&closed.stderr);
    assert!(stderr.contains("a worker does not force-close"), "{stderr}");

    let done = worker_claiming_orchestrator(&home, &["backlog", "done", "1"]);
    assert!(!done.status.success(), "the backlog write is refused");

    let night = worker_claiming_orchestrator(&home, &["night", "on"]);
    assert!(!night.status.success(), "the night switch is refused");
    let stderr = String::from_utf8_lossy(&night.stderr);
    assert!(
        stderr.contains("night is switched by the orchestrator or the user"),
        "{stderr}"
    );

    let store = Store::open(&home.join("state.db")).unwrap();
    assert_eq!(
        store.task(other_id).unwrap().state,
        other_state,
        "the other task is untouched"
    );
    assert_ne!(
        store.backlog_item(1).unwrap().draft.status,
        headwork_core::backlog::BacklogStatus::Done,
        "the item is not done"
    );
    let events = store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap();
    assert!(
        events.iter().all(|event| event.kind != "night-switch"),
        "no night switch is logged"
    );
}

fn record_worker_s_mine(home: &Path) {
    let mut store = Store::open(&home.join("state.db")).unwrap();
    store
        .record_session(
            &NewSession {
                id: "s-mine".to_owned(),
                task_id: None,
                role: Role::Worker,
                rc_name: "mine".to_owned(),
                host: "fake".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
}

#[test]
fn a_real_worker_claiming_the_orchestrator_role_cannot_answer_an_ask() {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    record_worker_s_mine(&home);
    let ask = {
        let mut store = Store::open(&home.join("state.db")).unwrap();
        store
            .open_ask(
                &headwork_store::NewAsk {
                    task_id: None,
                    session_id: None,
                    kind: headwork_core::AskKind::Question,
                    batched: false,
                    question: "Which colour?".to_owned(),
                    options: vec!["Red".to_owned(), "Blue".to_owned()],
                    header: None,
                },
                Actor::Hook,
            )
            .unwrap()
    };
    let answered = worker_claiming_orchestrator(&home, &["answer", &ask.0.to_string(), "1"]);
    assert!(!answered.status.success(), "the answer is refused");
    let stderr = String::from_utf8_lossy(&answered.stderr);
    assert!(stderr.contains("a worker does not answer"), "{stderr}");
    let store = Store::open(&home.join("state.db")).unwrap();
    assert!(
        store.ask(ask).unwrap().unwrap().state.is_waiting(),
        "the ask still waits"
    );
}

#[test]
fn a_real_worker_claiming_the_orchestrator_role_rolls_the_config_back_as_the_worker() {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    record_worker_s_mine(&home);
    std::fs::write(home.join("sources.toml"), "").unwrap();
    std::fs::copy(home.join("config.toml"), home.join("config.toml.prev")).unwrap();
    let rolled = worker_claiming_orchestrator(&home, &["config", "rollback"]);
    assert!(
        rolled.status.success(),
        "{}",
        String::from_utf8_lossy(&rolled.stderr)
    );
    let store = Store::open(&home.join("state.db")).unwrap();
    let events = store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap();
    let logged = events
        .iter()
        .find(|event| event.kind == "config-rolled-back")
        .unwrap();
    assert_eq!(
        logged.actor,
        Actor::Worker,
        "the rollback is logged as the worker's"
    );
}

/// Makes the store at `home` one migration behind: the newest migration (`0050_item_results_read.sql`) adds one column
/// to `backlog_items`, so dropping it and lowering `user_version` by one leaves a schema the migration applies to again.
/// `Store::open_read_only` refuses it as behind; `Store::open` migrates it.
fn put_store_one_migration_behind(home: &Path) {
    let path = home.join("state.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    let known = i64::try_from(headwork_store::MIGRATIONS.len()).unwrap();
    conn.execute_batch("ALTER TABLE backlog_items DROP COLUMN results_read_at")
        .unwrap();
    conn.pragma_update(None, "user_version", known - 1).unwrap();
    drop(conn);
    assert!(
        matches!(
            Store::open_read_only(&path),
            Err(headwork_store::StoreError::SchemaBehind { .. })
        ),
        "the read only open refuses the store as behind"
    );
}

#[test]
fn an_orchestrator_session_on_a_store_behind_a_migration_rolls_the_config_back_as_the_orchestrator_whatever_the_role_claims()
 {
    let root = tempfile::tempdir().unwrap();
    let home = home_with_config(root.path());
    record_session(&home, ORCHESTRATOR_ID, Role::Orchestrator);
    put_store_one_migration_behind(&home);
    std::fs::write(home.join("sources.toml"), "").unwrap();
    std::fs::copy(home.join("config.toml"), home.join("config.toml.prev")).unwrap();
    let rolled = headwork(&home)
        .args(["config", "rollback"])
        .env("HEADWORK_SESSION", ORCHESTRATOR_ID)
        .env("HEADWORK_ROLE", "worker")
        .output()
        .unwrap();
    assert!(
        rolled.status.success(),
        "{}",
        String::from_utf8_lossy(&rolled.stderr)
    );
    let store = Store::open(&home.join("state.db")).unwrap();
    let events = store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 100,
        })
        .unwrap();
    let logged = events
        .iter()
        .find(|event| event.kind == "config-rolled-back")
        .unwrap();
    assert_eq!(
        logged.actor,
        Actor::Orchestrator,
        "the rollback is logged as the orchestrator's, from the store the command migrated"
    );
}
