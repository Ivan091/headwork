//! The backlog tools workers, leads and explorers call through the MCP server against a temporary home, the fake host and an
//! in-process store.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::TaskState;
use headwork_core::backlog::{BacklogOwner, BlockReason};
use headwork_core::lifecycle::{SessionFacts, Trigger};
use headwork_core::{Actor, Config, Role};
use headwork_store::NewSession;
use headwork_store::{BacklogFilter, Store};
use serde_json::{Value, json};

struct World {
    _dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    prs: FakeGit,
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?}");
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "master"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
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
    World {
        _dir: dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        prs: FakeGit::new(),
    }
}

impl World {
    fn worker_tool(&mut self, task: &str, name: &str, arguments: &Value) -> (bool, String) {
        let id = self.store.find_task(task).unwrap().unwrap().id;
        let session = format!("session-{task}");
        if self.store.session(&session).unwrap().is_none() {
            self.store
                .record_session(
                    &NewSession {
                        id: session.clone(),
                        task_id: Some(id),
                        role: Role::Worker,
                        rc_name: task.to_owned(),
                        host: "wmux".to_owned(),
                        host_workspace: None,
                        host_surface: None,
                    },
                    Actor::Hook,
                )
                .unwrap();
        }
        if self.store.task(id).unwrap().state == TaskState::Spawning {
            self.store
                .transition(
                    id,
                    &Trigger::SessionStarted(SessionFacts {
                        session_matches: true,
                        launcher_alive: true,
                    }),
                    Actor::Hook,
                )
                .unwrap();
        }
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::Worker,
        };
        let identity = Identity::recorded(session, Role::Worker);
        let message = json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        let reply = Server::new(&mut self.store, env, &self.prs, identity)
            .handle(&message)
            .unwrap();
        let result = reply["result"].clone();
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"].as_bool().unwrap(), text)
    }
}

#[test]
fn a_worker_without_a_linked_item_is_refused() {
    let mut w = world();
    w.store
        .create_task(
            &w.config,
            &headwork_store::NewTask {
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new("loose").unwrap(),
                    kind: "work".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Silent,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief_path: "briefs/demo-loose.md".to_owned(),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: headwork_core::TaskShape::Plain,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap();
    let (is_error, text) = w.worker_tool(
        "demo-loose",
        "item_output_add",
        &json!({ "kind": "note", "title": "Lost", "body": "text" }),
    );
    assert!(
        is_error && text.contains("linked to no backlog item"),
        "{text}"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_in_the_home_ideas_folder_is_refused() {
    let mut w = world();
    let id = w.add("beta", "Plan it");
    let dir = w.home.root().join("ideas");
    std::fs::create_dir_all(&dir).unwrap();
    let target = w.dir.path().join("secret.md");
    std::fs::write(&target, "secret").unwrap();
    let link = dir.join(format!("{id}-link.md"));
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let (is_error, text) = w.tool(
        "item_output_add",
        &json!({ "id": id, "kind": "plan", "title": "P", "path": link.display().to_string() }),
    );
    assert!(is_error, "{text}");
    assert!(
        w.store.item_outputs(id).unwrap().current.is_empty(),
        "nothing was stored"
    );
}

fn lead_task(
    w: &mut World,
    slug: &str,
    shape: headwork_core::TaskShape<headwork_store::TaskId>,
) -> headwork_store::Task {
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
                shape,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
}

fn worker_tool_names(w: &mut World, task: &str) -> Vec<String> {
    w.worker_tool(task, "backlog_list", &json!({}));
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Worker,
    };
    let identity = Identity::recorded(format!("session-{task}"), Role::Worker);
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let reply = Server::new(&mut w.store, env, &w.prs, identity)
        .handle(&message)
        .unwrap();
    reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn a_lead_sees_the_backlog_tools_and_a_part_and_a_plain_worker_do_not() {
    let mut w = world();
    let lead = lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    lead_task(
        &mut w,
        "lead-part",
        headwork_core::TaskShape::Part { parent: lead.id },
    );
    lead_task(&mut w, "plain", headwork_core::TaskShape::Plain);
    let names = worker_tool_names(&mut w, "demo-lead");
    assert!(names.contains(&"backlog_add".to_owned()), "{names:?}");
    assert!(names.contains(&"backlog_list".to_owned()), "{names:?}");
    assert!(!names.contains(&"backlog_depend".to_owned()), "{names:?}");
    for task in ["demo-lead-part", "demo-plain"] {
        let names = worker_tool_names(&mut w, task);
        assert!(
            !names.contains(&"backlog_add".to_owned()),
            "{task}: {names:?}"
        );
        assert!(
            !names.contains(&"backlog_list".to_owned()),
            "{task}: {names:?}"
        );
    }
    let (is_error, text) = w.worker_tool(
        "demo-lead-part",
        "backlog_add",
        &json!({ "project": "demo", "text": "x" }),
    );
    assert!(is_error && text.contains("or a lead"), "{text}");
    let (is_error, _) = w.worker_tool(
        "demo-plain",
        "backlog_add",
        &json!({ "project": "demo", "text": "x" }),
    );
    assert!(is_error);
}

#[test]
fn a_leads_add_is_a_blocked_proposal_that_names_the_lead_and_logs_item_proposed() {
    let mut w = world();
    lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    let (is_error, text) = w.worker_tool(
        "demo-lead",
        "backlog_add",
        &json!({ "project": "other-project", "text": "Do the follow-up in the other project" }),
    );
    assert!(!is_error, "{text}");
    let item = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(item.draft.owner, BacklogOwner::Agent);
    assert_eq!(item.draft.project, "other-project");
    let block = item.draft.status.block().unwrap().clone();
    assert_eq!(block.reason, BlockReason::Decision);
    let note = block.note.unwrap();
    assert!(
        note.contains("Proposed by lead demo-lead") && note.contains("waits for the user's go"),
        "{note}"
    );
    let lead = w.store.find_task("demo-lead").unwrap().unwrap();
    assert_eq!(
        w.store.task_event_count(lead.id, "item-proposed").unwrap(),
        1
    );
}

#[test]
fn a_proposal_is_a_plain_item_for_an_agent() {
    let mut w = world();
    lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    for arguments in [
        json!({ "project": "demo", "text": "x", "epic": true }),
        json!({ "project": "demo", "text": "x", "parent": 1 }),
        json!({ "project": "demo", "text": "x", "after": [1] }),
        json!({ "project": "demo", "text": "x", "owner": "user" }),
    ] {
        let (is_error, text) = w.worker_tool("demo-lead", "backlog_add", &arguments);
        assert!(is_error && text.contains("proposal"), "{arguments}: {text}");
    }
    let left = w.store.backlog_items(&BacklogFilter::default()).unwrap();
    assert_eq!(left.len(), 0, "{left:?}");
}

#[test]
fn the_sixth_proposal_of_a_task_is_refused_naming_the_cap() {
    let mut w = world();
    lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    for n in 0..headwork_core::backlog::PROPOSE_CAP {
        let (is_error, text) = w.worker_tool(
            "demo-lead",
            "backlog_add",
            &json!({ "project": "demo", "text": format!("Item {n}") }),
        );
        assert!(!is_error, "{text}");
    }
    let (is_error, text) = w.worker_tool(
        "demo-lead",
        "backlog_add",
        &json!({ "project": "demo", "text": "One too many" }),
    );
    assert!(is_error && text.contains("at most 5"), "{text}");
    assert_eq!(
        w.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .len(),
        5
    );
}
