//! The backlog tools workers, leads and explorers call through the MCP server against a temporary home, the fake host and an
//! in-process store.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::TaskState;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, BlockReason, ItemKind, ItemStatus,
    MoveVia, OutputKind, Target,
};
use headwork_core::lifecycle::{SessionFacts, Trigger};
use headwork_core::{Actor, Config, Role};
use headwork_store::NewSession;
use headwork_store::{BacklogFilter, BacklogMove, ItemShape, NewOutput, Store};
use serde_json::{Value, json};

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    prs: FakeGit,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world() -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{main_text}\"\n\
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
        dir,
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
                        host: "zellij".to_owned(),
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
                loop_spec: None,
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

fn lead_task(
    w: &mut World,
    slug: &str,
    shape: headwork_core::TaskShape<headwork_store::TaskId>,
) -> headwork_store::Task {
    w.store
        .create_task(
            &w.config,
            &headwork_store::NewTask {
                loop_spec: None,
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
fn a_lead_and_a_part_may_add_to_the_backlog_and_every_worker_may_list_it() {
    let mut w = world();
    let lead = lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    lead_task(
        &mut w,
        "lead-part",
        headwork_core::TaskShape::Part { parent: lead.id },
    );
    lead_task(&mut w, "plain", headwork_core::TaskShape::Plain);
    for task in ["demo-lead", "demo-lead-part"] {
        let names = worker_tool_names(&mut w, task);
        assert!(
            names.contains(&"backlog_add".to_owned()),
            "{task}: {names:?}"
        );
        assert!(
            names.contains(&"backlog_list".to_owned()),
            "{task}: {names:?}"
        );
        assert!(
            !names.contains(&"backlog_depend".to_owned()),
            "{task}: {names:?}"
        );
    }
    let names = worker_tool_names(&mut w, "demo-plain");
    assert!(!names.contains(&"backlog_add".to_owned()), "{names:?}");
    assert!(names.contains(&"backlog_list".to_owned()), "{names:?}");
    let (is_error, text) = w.worker_tool(
        "demo-plain",
        "backlog_add",
        &json!({ "project": "demo", "text": "x" }),
    );
    assert!(is_error && text.contains("a lead or a part"), "{text}");
}

#[test]
fn a_leads_and_a_parts_add_land_in_the_backlog_and_log_item_proposed() {
    let mut w = world();
    let lead = lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    lead_task(
        &mut w,
        "lead-part",
        headwork_core::TaskShape::Part { parent: lead.id },
    );
    let own = w.add_item("demo", "The lead's own work");
    w.start_on(own, "demo-lead");
    for task in ["demo-lead", "demo-lead-part"] {
        let (is_error, text) = w.worker_tool(
            task,
            "backlog_add",
            &json!({ "project": "other-project", "text": format!("Follow-up of {task}") }),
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
        assert_eq!(item.draft.status, BacklogStatus::Backlog);
        assert_eq!(
            item.draft.notes,
            [format!("Proposed by {task} (item #{own})")]
        );
        let proposer = w.store.find_task(task).unwrap().unwrap();
        assert_eq!(
            w.store
                .task_event_count(proposer.id, "item-proposed")
                .unwrap(),
            1
        );
    }
}

#[test]
fn a_proposal_is_a_plain_item_for_an_agent() {
    let mut w = world();
    lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    for arguments in [
        json!({ "project": "demo", "text": "x", "epic": true }),
        json!({ "project": "demo", "text": "x", "parent": 1 }),
        json!({ "project": "demo", "text": "x", "owner": "user" }),
    ] {
        let (is_error, text) = w.worker_tool("demo-lead", "backlog_add", &arguments);
        assert!(is_error && text.contains("proposal"), "{arguments}: {text}");
    }
    let left = w.store.backlog_items(&BacklogFilter::default()).unwrap();
    assert_eq!(left.len(), 0, "{left:?}");
}

#[test]
fn a_lead_and_a_part_propose_items_that_wait_for_others_of_any_project() {
    let mut w = world();
    let lead = lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    lead_task(
        &mut w,
        "lead-part",
        headwork_core::TaskShape::Part { parent: lead.id },
    );
    let other = w.add_item("other-project", "First");
    let own = w.add_item("headwork", "Second");
    for (task, field, dep) in [
        ("demo-lead", "after", other),
        ("demo-lead-part", "after", own),
        ("demo-lead", "installed", own),
    ] {
        let mut arguments = json!({ "project": "demo", "text": format!("{task} {field}") });
        arguments[field] = json!([dep]);
        let (is_error, text) = w.worker_tool(task, "backlog_add", &arguments);
        assert!(!is_error, "{text}");
        let item = w
            .store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(item.deps, [dep], "{arguments}");
        assert_eq!(
            item.draft.status.block().map(|block| block.reason),
            Some(BlockReason::Depends),
            "{arguments}"
        );
    }
}

#[test]
fn a_proposal_naming_a_cancelled_or_uninstallable_dependency_says_what_to_do() {
    let mut w = world();
    lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    let gone = w.add_item("demo", "Gone");
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(gone, &cancel).unwrap();
    let elsewhere = w.add_item("demo", "Elsewhere");
    for (field, dep, want) in [
        ("after", gone, "name the open item that replaces it"),
        ("installed", elsewhere, "name it in `after` instead"),
    ] {
        let mut arguments = json!({ "project": "demo", "text": "Waits" });
        arguments[field] = json!([dep]);
        let (is_error, text) = w.worker_tool("demo-lead", "backlog_add", &arguments);
        assert!(is_error && text.contains(want), "{arguments}: {text}");
    }
    let left = w.store.backlog_items(&BacklogFilter::default()).unwrap();
    assert_eq!(left.len(), 2, "{left:?}");
}

fn draft(project: &str, text: &str) -> BacklogDraft {
    BacklogDraft {
        project: project.to_owned(),
        section: None,
        text: text.to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    }
}

impl World {
    fn add_item(&mut self, project: &str, text: &str) -> i64 {
        self.store
            .add_backlog_item_shaped(
                &draft(project, text),
                Actor::User,
                BacklogActor::User,
                None,
                &ItemShape::default(),
            )
            .unwrap()
            .id
    }

    fn add_shaped(&mut self, text: &str, shape: &ItemShape) -> i64 {
        self.store
            .add_backlog_item_shaped(
                &draft("demo", text),
                Actor::User,
                BacklogActor::User,
                None,
                shape,
            )
            .unwrap()
            .id
    }

    fn start_on(&mut self, id: i64, task: &str) {
        let task = self.store.find_task(task).unwrap().unwrap();
        let start = BacklogMove {
            link: Some(task.id),
            ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                .with_via(MoveVia::Spawn)
        };
        self.store.move_backlog_item(id, &start).unwrap();
    }

    fn plain_worker(&mut self, slug: &str, text: &str) -> i64 {
        lead_task(self, slug, headwork_core::TaskShape::Plain);
        let id = self.add_item("demo", text);
        self.start_on(id, &format!("demo-{slug}"));
        id
    }
}

fn ok(w: &mut World, task: &str, name: &str, arguments: &Value) -> Value {
    let (is_error, text) = w.worker_tool(task, name, arguments);
    assert!(!is_error, "{name}: {text}");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_worker_reads_any_item_with_item_show_and_the_tool_is_listed() {
    let mut w = world();
    w.plain_worker("own", "Own work");
    let id = w.add_item("beta", "Show me");
    let shown = ok(&mut w, "demo-own", "item_show", &json!({ "id": id }));
    assert_eq!(shown["text"], "Show me");
    assert_eq!(shown["project"], "beta");
    assert_eq!(shown["tasks"], json!([]));
    let (is_error, text) = w.worker_tool("demo-own", "item_show", &json!({ "id": 999 }));
    assert!(
        is_error && text.contains("no backlog item with id 999"),
        "{text}"
    );
    let (is_error, _) = w.worker_tool("demo-own", "item_show", &json!({}));
    assert!(is_error, "an id is required");
    let names = worker_tool_names(&mut w, "demo-own");
    for tool in [
        "item_show",
        "item_output_add",
        "item_output_show",
        "item_output_list",
        "item_block",
        "item_unblock",
    ] {
        assert!(names.iter().any(|name| name == tool), "{tool}: {names:?}");
    }
}

#[test]
fn a_worker_stores_and_lists_outputs_on_its_own_item_only() {
    let mut w = world();
    let own = w.plain_worker("own", "Keep a report");
    let other = w.plain_worker("other", "Another thing");
    let stored = ok(
        &mut w,
        "demo-own",
        "item_output_add",
        &json!({ "kind": "note", "title": "Mine", "body": "text" }),
    );
    assert_eq!(stored["output"]["kind"], "note", "{stored}");
    assert_eq!(stored["output"]["created_by"], "demo-own", "{stored}");
    let outputs = w.store.item_outputs(own).unwrap();
    assert_eq!(outputs.current.len(), 1, "stored on its own item");
    assert_eq!(outputs.current[0].task.as_deref(), Some("demo-own"));
    let listed = ok(
        &mut w,
        "demo-own",
        "item_output_list",
        &json!({ "id": own }),
    );
    assert_eq!(listed["current"][0]["title"], "Mine", "{listed}");
    assert_eq!(listed["current"][0]["body"], "text", "{listed}");
    ok(
        &mut w,
        "demo-own",
        "item_output_add",
        &json!({ "id": own, "kind": "note", "title": "Again", "body": "text" }),
    );
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "id": other, "kind": "note", "title": "Theirs", "body": "text" }),
    );
    assert!(is_error && text.contains("does not work on item"), "{text}");
    assert_eq!(
        w.store.item_outputs(other).unwrap().current.len(),
        0,
        "nothing stored"
    );
}

#[test]
fn item_show_trims_outputs_and_item_output_show_returns_one_body() {
    let mut w = world();
    let id = w.plain_worker("own", "Keep a note");
    ok(
        &mut w,
        "demo-own",
        "item_output_add",
        &json!({ "kind": "note", "title": "Long", "body": "é".repeat(500) }),
    );
    let stored = ok(
        &mut w,
        "demo-own",
        "item_output_add",
        &json!({ "kind": "note", "title": "Long", "body": "second" }),
    );
    assert!(stored["output"].get("body").is_none(), "{stored}");
    assert_eq!(stored["output"]["body_chars"], 6, "{stored}");
    let first = stored["replaced"].as_i64().unwrap();
    let compact = ok(&mut w, "demo-own", "item_show", &json!({ "id": id }));
    assert!(
        compact["outputs"]["current"][0].get("excerpt").is_none(),
        "{compact}"
    );
    assert_eq!(compact["outputs"]["history"], json!([]), "{compact}");
    assert_eq!(
        compact["omitted"],
        json!({ "excerpts": 1, "history": 1 }),
        "{compact}"
    );
    for key in ["recaps", "asks", "reviews", "comments"] {
        assert!(compact.get(key).is_none(), "{key}: {compact}");
    }
    for key in [
        "merge",
        "close",
        "effort",
        "migration",
        "scene",
        "position",
        "updated_at",
    ] {
        assert!(compact.get(key).is_some(), "{key}: {compact}");
    }
    let shown = ok(
        &mut w,
        "demo-own",
        "item_show",
        &json!({ "id": id, "include": ["all"] }),
    );
    assert!(shown.get("omitted").is_none(), "{shown}");
    assert_eq!(shown["asks"], json!([]), "{shown}");
    let current = &shown["outputs"]["current"][0];
    assert_eq!(current["excerpt"], "second", "{shown}");
    assert_eq!(current["body_chars"], 6, "{shown}");
    assert!(current.get("body").is_none(), "{shown}");
    let old = &shown["outputs"]["history"][0];
    assert_eq!(old["id"], first, "{shown}");
    assert_eq!(old["body_chars"], 500, "{shown}");
    let full = ok(
        &mut w,
        "demo-own",
        "item_output_show",
        &json!({ "id": first }),
    );
    assert_eq!(
        full["body"].as_str().unwrap().chars().count(),
        500,
        "{full}"
    );
    let (is_error, text) = w.worker_tool("demo-own", "item_output_show", &json!({ "id": 9999 }));
    assert!(is_error && text.contains("no output 9999"), "{text}");
}

#[test]
fn an_excerpt_is_cut_at_a_character_boundary() {
    let mut w = world();
    let id = w.plain_worker("own", "Keep a note");
    ok(
        &mut w,
        "demo-own",
        "item_output_add",
        &json!({ "kind": "note", "title": "Long", "body": "é".repeat(900) }),
    );
    let shown = ok(
        &mut w,
        "demo-own",
        "item_show",
        &json!({ "id": id, "include": ["excerpts"] }),
    );
    let current = &shown["outputs"]["current"][0];
    assert_eq!(current["excerpt"].as_str().unwrap().chars().count(), 400);
    assert_eq!(current["body_chars"], 900, "{shown}");
}

#[test]
fn a_worker_reads_any_output_in_full() {
    let mut w = world();
    w.plain_worker("own", "Keep a report");
    let other = w.plain_worker("other", "Elsewhere");
    let stored = ok(
        &mut w,
        "demo-other",
        "item_output_add",
        &json!({ "id": other, "kind": "note", "title": "Theirs", "body": "full text" }),
    );
    let id = stored["output"]["id"].as_i64().unwrap();
    let (is_error, text) = w.worker_tool("demo-own", "item_output_show", &json!({ "id": id }));
    assert!(!is_error && text.contains("full text"), "{text}");
}

#[test]
fn a_path_only_text_output_outside_brief_writable_is_refused() {
    let mut w = world();
    let id = w.plain_worker("own", "Keep a report");
    let file = w.dir.path().join("report.md");
    std::fs::write(&file, "text").unwrap();
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "kind": "report", "title": "R", "path": file.display().to_string().replace('\\', "/") }),
    );
    assert!(is_error && text.contains("brief_writable"), "{text}");
    assert_eq!(
        w.store.item_outputs(id).unwrap().current.len(),
        0,
        "nothing stored"
    );
}

#[test]
fn a_path_only_plan_in_the_home_ideas_folder_is_stored_without_brief_writable() {
    let mut w = world();
    let id = w.plain_worker("own", "Plan it");
    let dir = w.home.root().join("ideas");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{id}-plan-it.md"));
    std::fs::write(&file, "the plan text").unwrap();
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "kind": "plan", "title": "P", "path": file.display().to_string().replace('\\', "/") }),
    );
    assert!(!is_error, "{text}");
    let outputs = w.store.item_outputs(id).unwrap().current;
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].body, "the plan text");
}

#[cfg(unix)]
#[test]
fn a_symlink_in_the_home_ideas_folder_is_refused() {
    let mut w = world();
    let id = w.plain_worker("own", "Plan it");
    let dir = w.home.root().join("ideas");
    std::fs::create_dir_all(&dir).unwrap();
    let target = w.dir.path().join("secret.md");
    std::fs::write(&target, "secret").unwrap();
    let link = dir.join(format!("{id}-link.md"));
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "kind": "plan", "title": "P", "path": link.display().to_string() }),
    );
    assert!(is_error, "{text}");
    assert_eq!(
        w.store.item_outputs(id).unwrap().current.len(),
        0,
        "nothing stored"
    );
}

#[test]
fn a_worker_with_several_items_names_one_or_stores_on_the_live_one() {
    let mut w = world();
    let live = w.plain_worker("multi", "Work on a");
    let past = w.add_item("demo", "Also b");
    let never = w.add_item("demo", "Never touched");
    let task = w.store.find_task("demo-multi").unwrap().unwrap();
    w.store
        .count_respawn(past, None, task.id, Actor::User)
        .unwrap();
    let items = w.store.task_items(task.id.0).unwrap();
    assert_eq!(items.live, vec![live]);
    assert_eq!(items.past, vec![past]);
    let store = |w: &mut World, args: Value| w.worker_tool("demo-multi", "item_output_add", &args);
    let (is_error, text) = store(
        &mut w,
        json!({ "kind": "note", "title": "Bare", "body": "x" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(w.store.item_outputs(live).unwrap().current.len(), 1);
    let (is_error, text) = store(
        &mut w,
        json!({ "id": past, "kind": "note", "title": "Past", "body": "x" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(w.store.item_outputs(past).unwrap().current.len(), 1);
    let (is_error, text) = store(
        &mut w,
        json!({ "id": never, "kind": "note", "title": "Never", "body": "x" }),
    );
    assert!(is_error && text.contains("does not work on item"), "{text}");
    assert_eq!(
        w.store.item_outputs(never).unwrap().current.len(),
        0,
        "nothing stored"
    );
}

#[test]
fn a_worker_with_two_live_items_must_name_one() {
    let mut w = world();
    let first = w.plain_worker("pair", "Work on a");
    let second = w.add_item("demo", "Second");
    w.start_on(second, "demo-pair");
    let (is_error, text) = w.worker_tool(
        "demo-pair",
        "item_output_add",
        &json!({ "kind": "note", "title": "Bare", "body": "x" }),
    );
    assert!(is_error && text.contains("pass `id`"), "{text}");
    for item in [first, second] {
        let (is_error, text) = w.worker_tool(
            "demo-pair",
            "item_output_add",
            &json!({ "id": item, "kind": "note", "title": "Named", "body": "x" }),
        );
        assert!(!is_error, "{text}");
        assert_eq!(w.store.item_outputs(item).unwrap().current.len(), 1);
    }
}

#[test]
fn a_null_meta_is_treated_as_absent() {
    let mut w = world();
    let id = w.plain_worker("own", "Keep a note");
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "kind": "note", "title": "N", "body": "b", "meta": null }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(w.store.item_outputs(id).unwrap().current[0].meta, json!({}));
}

#[test]
fn a_worker_blocks_and_unblocks_its_own_item_and_nobody_elses() {
    let mut w = world();
    let own = w.plain_worker("own", "Wait for the release");
    let other = w.plain_worker("other", "Another thing");
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_block",
        &json!({ "reason": "event", "note": "the release is out Friday" }),
    );
    assert!(!is_error, "{text}");
    let status = w.store.backlog_item(own).unwrap().draft.status;
    assert_eq!(status.kind(), ItemStatus::Blocked, "{status:?}");
    assert_eq!(status.block().unwrap().reason, BlockReason::Event);
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_block",
        &json!({ "id": other, "reason": "event", "note": "x" }),
    );
    assert!(is_error && text.contains("its own task"), "{text}");
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_block",
        &json!({ "reason": "task_lost", "note": "x" }),
    );
    assert!(is_error, "{text}");
    let (is_error, text) = w.worker_tool("demo-own", "item_unblock", &json!({}));
    assert!(!is_error, "{text}");
    assert_eq!(
        w.store.backlog_item(own).unwrap().draft.status,
        BacklogStatus::InProgress
    );
}

#[test]
fn a_workers_body_only_report_gets_no_default_path_and_no_file() {
    let mut w = world();
    w.plain_worker("own", "Weigh the cache");
    let stored = ok(
        &mut w,
        "demo-own",
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": "# Findings\n" }),
    );
    assert!(stored["output"]["path"].is_null(), "{stored}");
    assert!(!w.home.root().join("reports").exists());
}

#[test]
fn a_leads_add_takes_a_long_brief_in_one_call_and_refuses_a_long_text_by_the_shared_rule() {
    let mut w = world();
    lead_task(&mut w, "lead", headwork_core::TaskShape::Lead);
    let (is_error, text) = w.worker_tool(
        "demo-lead",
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
    let (is_error, text) = w.worker_tool(
        "demo-lead",
        "backlog_add",
        &json!({ "project": "demo", "text": "Short text", "title": "A short title", "brief": brief }),
    );
    assert!(!is_error, "{text}");
    let item = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(item.title, "A short title");
    assert_eq!(w.store.backlog_plan(item.id).unwrap().brief, Some(brief));
    let (is_error, text) = w.worker_tool(
        "demo-lead",
        "backlog_add",
        &json!({ "project": "demo", "text": "x", "brief": "b".repeat(20001) }),
    );
    assert!(
        is_error && text.contains("`brief` is 20001 characters, at most 20000"),
        "{text}"
    );
}

#[test]
fn item_show_refuses_an_unknown_section_and_names_them() {
    let mut w = world();
    let id = w.plain_worker("own", "Keep a note");
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_show",
        &json!({ "id": id, "include": ["logs"] }),
    );
    assert!(
        is_error && text.contains("recaps, asks, reviews") && text.contains("`logs`"),
        "{text}"
    );
}

#[test]
fn backlog_list_finds_items_by_id_and_text_and_says_how_many_it_left_out() {
    let mut w = world();
    let own = w.plain_worker("own", "Alpha work");
    let done = w.add_item("demo", "Beta crash in the renderer");
    w.store
        .move_backlog_item(
            done,
            &BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    let open = w.add_item("demo", "Gamma crash in the store");
    let found = ok(&mut w, "demo-own", "backlog_list", &json!({ "q": "CRASH" }));
    assert_eq!(found["items"].as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found["left_out"], 0, "{found}");
    let found = ok(
        &mut w,
        "demo-own",
        "backlog_list",
        &json!({ "ids": [own, done] }),
    );
    let lines = found["items"].as_array().unwrap();
    assert_eq!(lines.len(), 2, "{found}");
    assert!(
        lines[1].as_str().unwrap().starts_with(&format!("#{done} ")),
        "{found}"
    );
    let found = ok(&mut w, "demo-own", "backlog_list", &json!({ "limit": "1" }));
    assert_eq!(found["items"].as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found["left_out"], 1, "{found}");
    assert!(!found.to_string().contains(&format!("#{open} ")), "{found}");
    let (is_error, text) = w.worker_tool("demo-own", "backlog_list", &json!({ "limit": 0 }));
    assert!(is_error && text.contains("at least 1"), "{text}");
}

#[test]
fn item_tool_calls_are_counted_for_headwork_numbers() {
    let mut w = world();
    let id = w.plain_worker("own", "Count me");
    ok(&mut w, "demo-own", "item_show", &json!({ "id": id }));
    let (is_error, _) = w.worker_tool("demo-own", "item_show", &json!({ "id": 999 }));
    assert!(is_error);
    w.worker_tool("demo-own", "inbox", &json!({}));
    let counts = w
        .store
        .tool_counts("2000-01-01T00:00:00Z", None, 20_000)
        .unwrap();
    assert_eq!((counts.calls, counts.failed, counts.shows), (2, 1, 1));
}

/// An epic, and `demo-child` working on a child of it, with a sibling child and an unrelated item: `(epic, child,
/// sibling, unrelated)`.
fn child_world(w: &mut World) -> (i64, i64, i64, i64) {
    let epic = w.add_shaped(
        "Epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let under = ItemShape {
        parent: Some(epic),
        ..ItemShape::default()
    };
    let child = w.add_shaped("Child", &under);
    let sibling = w.add_shaped("Sibling", &under);
    let unrelated = w.add_item("demo", "Unrelated");
    lead_task(w, "child", headwork_core::TaskShape::Plain);
    w.start_on(child, "demo-child");
    (epic, child, sibling, unrelated)
}

#[test]
fn a_childs_task_stores_only_a_note_with_a_body_on_its_epic() {
    let mut w = world();
    let (epic, child, sibling, unrelated) = child_world(&mut w);
    let stored = ok(
        &mut w,
        "demo-child",
        "item_output_add",
        &json!({ "id": epic, "kind": "note", "title": "Answer", "body": "yes" }),
    );
    assert_eq!(stored["output"]["created_by"], "demo-child", "{stored}");
    let outputs = w.store.item_outputs(epic).unwrap();
    assert_eq!(outputs.current.len(), 1, "stored on the epic");
    assert_eq!(outputs.current[0].task.as_deref(), Some("demo-child"));
    for arguments in [
        json!({ "id": epic, "kind": "report", "title": "R", "body": "x" }),
        json!({ "id": epic, "kind": "plan", "title": "P", "body": "x" }),
        json!({ "id": epic, "kind": "decision", "title": "D", "body": "x" }),
        json!({ "id": epic, "kind": "note", "title": "N", "body": "x", "path": "n.md" }),
        json!({ "id": epic, "kind": "note", "title": "N", "path": "n.md" }),
    ] {
        let (is_error, text) = w.worker_tool("demo-child", "item_output_add", &arguments);
        assert!(
            is_error && text.contains("only a `note` with a `body` and no `path`"),
            "{arguments}: {text}"
        );
        assert!(text.contains(&format!("#{child}")), "{text}");
    }
    for other in [sibling, unrelated] {
        let (is_error, text) = w.worker_tool(
            "demo-child",
            "item_output_add",
            &json!({ "id": other, "kind": "note", "title": "N", "body": "x" }),
        );
        assert!(
            is_error
                && text.contains("your task does not work on item")
                && text.contains(&format!("a `note` with a `body` on epic #{epic}")),
            "{text}"
        );
        assert_eq!(w.store.item_outputs(other).unwrap().current.len(), 0);
    }
    assert_eq!(w.store.item_outputs(epic).unwrap().current.len(), 1);
    ok(
        &mut w,
        "demo-child",
        "item_output_add",
        &json!({ "kind": "note", "title": "Bare", "body": "x" }),
    );
    let own = w.store.item_outputs(child).unwrap().current;
    assert!(
        own.iter().any(|output| output.title == "Bare"),
        "without `id` it stays on the task's own item: {own:?}"
    );
}

#[test]
fn a_past_link_to_a_child_does_not_open_its_epic() {
    let mut w = world();
    let epic = w.add_shaped(
        "Epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = w.add_shaped(
        "Child",
        &ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    w.plain_worker("moved", "Current work");
    let task = w.store.find_task("demo-moved").unwrap().unwrap();
    w.store
        .count_respawn(child, None, task.id, Actor::User)
        .unwrap();
    assert_eq!(w.store.task_items(task.id.0).unwrap().past, vec![child]);
    let (is_error, text) = w.worker_tool(
        "demo-moved",
        "item_output_add",
        &json!({ "id": epic, "kind": "note", "title": "N", "body": "x" }),
    );
    assert!(
        is_error && text.contains("your task does not work on item") && !text.contains("on epic"),
        "{text}"
    );
    assert_eq!(w.store.item_outputs(epic).unwrap().current.len(), 0);
}

#[test]
fn a_childs_note_on_its_epic_replaces_only_its_own() {
    let mut w = world();
    let (epic, ..) = child_world(&mut w);
    w.store
        .add_output(
            &NewOutput {
                item_id: epic,
                task_id: None,
                kind: OutputKind::Note,
                title: "Rules",
                body: "desk",
                url: None,
                path: None,
                meta: None,
                created_by: "desk",
            },
            Actor::User,
        )
        .unwrap();
    let note = |body: &str| json!({ "id": epic, "kind": "note", "title": "Rules", "body": body });
    for body in ["first", "second"] {
        ok(&mut w, "demo-child", "item_output_add", &note(body));
    }
    let mut bodies: Vec<String> = w
        .store
        .item_outputs(epic)
        .unwrap()
        .current
        .into_iter()
        .map(|output| output.body)
        .collect();
    bodies.sort();
    assert_eq!(bodies, ["desk", "second"]);
}
