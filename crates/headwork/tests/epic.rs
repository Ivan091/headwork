//! The epic explorer (`docs/backlog.md`, section 12) and the analyzer (section 15): an analysis spawns the analyzer, the
//! `plan_*` tools only an epic's analyzer sees, the review and the start after it, called through the MCP server against
//! a temporary home, the fake host and an in-process store.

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
use headwork::ops::rules::{
    ANALYZER_HEADING, Card, EPIC_EXPLORER_HEADING, EXPLORER_REPORT_HEADING, RuleFiles,
};
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{BacklogStatus, BlockReason, ItemStatus};
use headwork_core::backlog::{GrillPick, OutputKind};
use headwork_core::lifecycle::{SessionFacts, Trigger};
use headwork_core::{Actor, CloseMode, Config, Model, Role, TaskShape, TaskState};
use headwork_store::{GoAnswer, NewSession, Store, Task};
use serde_json::{Value, json};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    prs: FakeGit,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world_with(writable: bool) -> World {
    let dir = common::tempdir();
    let dir_text = dir.path().display().to_string().replace('\\', "/");
    let main = dir.path().join("demo");
    common::new_repo(&main);
    common::new_repo(&dir.path().join("demo-headwork"));
    let main_text = main.display().to_string().replace('\\', "/");
    let hooks = if writable {
        format!("[hooks]\nbrief_writable = [\"{dir_text}/notes\", \"{dir_text}/other\"]\n\n")
    } else {
        "[hooks]\n\n".to_owned()
    };
    let text = format!(
        "[machine]\n\n{hooks}[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/demo\"]\nmain_only = [\"release\"]\n\
         user_only = [\"scripts/release.sh\"]\n\n\
         [project.beta]\nmain = \"{main_text}-beta\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/beta\"]\n\n\
         [project.headwork]\nmain = \"{main_text}-headwork\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"acme/headwork\"]\n"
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

fn world() -> World {
    world_with(true)
}

impl World {
    fn home_dir(&self) -> String {
        self.dir
            .path()
            .join("home")
            .display()
            .to_string()
            .replace('\\', "/")
    }

    fn notes(&self) -> String {
        self.dir
            .path()
            .join("notes")
            .display()
            .to_string()
            .replace('\\', "/")
    }

    fn call(
        &mut self,
        identity: Identity,
        actor: Actor,
        name: &str,
        arguments: &Value,
    ) -> (bool, String) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor,
        };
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

    fn tool(&mut self, name: &str, arguments: &Value) -> (bool, String) {
        match self.user_operation(name, arguments) {
            Some(Ok(text)) => (false, text),
            Some(Err(error)) => (true, error.to_string()),
            None => {
                let identity = Identity::recorded("root-session", Role::Worker);
                self.call(identity, Actor::User, name, arguments)
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one arm for each backlog move the harness makes as the user"
    )]
    fn user_operation(&mut self, name: &str, args: &Value) -> Option<anyhow::Result<String>> {
        use headwork::ops::backlog as ops;
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        let id = |key: &str| args.get(key).and_then(Value::as_i64);
        let missing = || anyhow::anyhow!("an item id is missing");
        let result: anyhow::Result<String> = match name {
            "backlog_analyze" => {
                let ids: Vec<i64> = args["ids"]
                    .as_array()
                    .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                let note = args.get("note").and_then(Value::as_str);
                ops::analyze(
                    &mut self.store,
                    &env,
                    &ids,
                    (
                        note,
                        args.get("park").and_then(Value::as_bool).unwrap_or(false),
                    ),
                )
                .and_then(|done| Ok(serde_json::to_string_pretty(&done)?))
            }
            "backlog_start" => id("id").ok_or_else(missing).and_then(|id| {
                Ok(serde_json::to_string_pretty(&ops::start(
                    &mut self.store,
                    &env,
                    id,
                )?)?)
            }),
            "backlog_unblock" => id("id").ok_or_else(missing).and_then(|id| {
                Ok(serde_json::to_string_pretty(&ops::unblock(
                    &mut self.store,
                    &env,
                    id,
                )?)?)
            }),
            "backlog_later" => id("id").ok_or_else(missing).and_then(|id| {
                Ok(serde_json::to_string_pretty(&ops::later(
                    &mut self.store,
                    &env,
                    id,
                )?)?)
            }),
            "backlog_done" => id("id").ok_or_else(missing).and_then(|id| {
                let note = args.get("note").and_then(Value::as_str);
                Ok(serde_json::to_string_pretty(&ops::finish(
                    &mut self.store,
                    &env,
                    id,
                    note,
                )?)?)
            }),
            "backlog_edit" => id("id").ok_or_else(missing).and_then(|item| {
                let mut edit = headwork_store::BacklogEdit {
                    append: args
                        .get("append")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    ..headwork_store::BacklogEdit::default()
                };
                if let Some(parent) = id("parent") {
                    edit.parent = Some((parent != 0).then_some(parent));
                }
                Ok(serde_json::to_string_pretty(&ops::edit(
                    &mut self.store,
                    &env,
                    item,
                    &edit,
                )?)?)
            }),
            "backlog_add" => {
                let optional = |key: &str| args.get(key).and_then(Value::as_str);
                let request = headwork::ops::backlog::AddRequest {
                    project: optional("project").unwrap_or_default().to_owned(),
                    text: optional("text").unwrap_or_default().to_owned(),
                    title: optional("title").map(str::to_owned),
                    section: optional("section").map(str::to_owned),
                    owner: optional("owner").map(|owner| owner.parse().unwrap()),
                    not_before: None,
                    due: None,
                    notes: Vec::new(),
                    shape: headwork_store::ItemShape {
                        kind: args
                            .get("epic")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                            .then_some(headwork_core::backlog::ItemKind::Epic),
                        parent: id("parent"),
                        after: args
                            .get("after")
                            .and_then(Value::as_array)
                            .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
                            .unwrap_or_default(),
                        installed: Vec::new(),
                        plan: headwork_store::ItemPlan::default(),
                    },
                };
                ops::add(&mut self.store, &env, &request)
                    .and_then(|change| Ok(serde_json::to_string_pretty(&change)?))
            }
            "spawn" => spawn_as_user(&mut self.store, &env, args),
            _ => return None,
        };
        Some(result)
    }

    fn ok(&mut self, name: &str, arguments: &Value) -> Value {
        let (is_error, text) = self.tool(name, arguments);
        assert!(!is_error, "{name}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn last_item(&self) -> i64 {
        self.store
            .backlog_items(&headwork_store::BacklogFilter::default())
            .unwrap()
            .last()
            .unwrap()
            .id
    }

    fn add_epic(&mut self, text: &str) -> i64 {
        self.ok(
            "backlog_add",
            &json!({ "project": "demo", "text": text, "epic": true, "section": "Plans" }),
        );
        self.last_item()
    }

    fn worker_identity(&mut self, task: &str) -> Identity {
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
        Identity::recorded(session, Role::Worker)
    }

    fn worker(&mut self, task: &str, name: &str, arguments: &Value) -> (bool, String) {
        let identity = self.worker_identity(task);
        self.call(identity, Actor::Worker, name, arguments)
    }

    fn worker_ok(&mut self, task: &str, name: &str, arguments: &Value) -> Value {
        let (is_error, text) = self.worker(task, name, arguments);
        assert!(!is_error, "{name}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn tool_names(&mut self, task: &str) -> Vec<String> {
        let identity = self.worker_identity(task);
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::Worker,
        };
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let reply = Server::new(&mut self.store, env, &self.prs, identity)
            .handle(&message)
            .unwrap();
        reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn status(&self, id: i64) -> BacklogStatus {
        self.store.backlog_item(id).unwrap().draft.status
    }

    fn explorer_of(&self, epic: i64) -> Task {
        let id = self.store.backlog_item(epic).unwrap().task.unwrap().id;
        self.store.task(headwork_store::TaskId(id)).unwrap()
    }

    fn spin_up(&mut self, text: &str) -> (i64, String) {
        let epic = self.add_epic(text);
        let started = self.ok("backlog_analyze", &json!({ "ids": [epic] }));
        let task = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
        self.make_plain(&task);
        (epic, task)
    }
}

const PLAN: &[&str] = &[
    "plan_list",
    "plan_add",
    "plan_edit",
    "plan_depend",
    "plan_undepend",
    "plan_cancel",
    "plan_finish",
];

#[test]
fn analyzing_an_epic_spawns_its_explorer_linked_to_it_with_the_plan_file_on_its_writes_line() {
    let mut w = world();
    let epic = w.add_epic("Backlog workflow v2");
    w.ok(
        "backlog_edit",
        &json!({ "id": epic, "append": "keep the store pure" }),
    );
    let started = w.ok(
        "backlog_analyze",
        &json!({ "ids": [epic], "note": "split the store part out" }),
    );
    let name = format!("demo-a{epic}-backlog-workflow-v2");
    let plan = format!("{}/ideas/{epic}-backlog-workflow-v2.md", w.home_dir());
    let spawned = &started[0]["spawned"];
    assert_eq!(started[0]["item"], json!(epic), "{started}");
    assert_eq!(spawned["task"], json!(name), "{started}");
    assert_eq!(spawned["item"], json!(epic));
    assert_eq!(spawned["plan"], json!(plan));
    let task = w.store.find_task(&name).unwrap().unwrap();
    assert_eq!(task.kind, "explore");
    assert_eq!(task.model, Model::Opus, "the kind's default model");
    assert_eq!(task.close, CloseMode::Silent, "the kind's default close");
    let item = w.store.backlog_item(epic).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert_eq!(item.task.map(|task| task.name), Some(name));
    assert_eq!(
        item.draft.notes,
        ["keep the store pure", "split the store part out"],
        "the user's words are a note line"
    );
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(
        brief.starts_with(&format!(
            "Goal: Analyze backlog item #{epic} (demo): Backlog workflow v2"
        )),
        "{brief}"
    );
    for part in [
        format!("Writes: {plan}"),
        "- keep the store pure".to_owned(),
        "> split the store part out".to_owned(),
        "plan_add".to_owned(),
        "Project: demo".to_owned(),
    ] {
        assert!(brief.contains(&part), "{part} in {brief}");
    }
    assert_eq!(task.epic, Some(epic), "the role is recorded on the task");
    assert_eq!(headwork::ops::epic::epic_of(&task), Some(epic));
    assert!(w.store.is_analyzer(epic, task.id).unwrap());
}

#[test]
fn analyze_refuses_each_item_on_its_own_and_a_bare_start_of_an_idea_is_refused() {
    let mut w = world();
    let epic = w.add_epic("Holder");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Child", "parent": epic }),
    );
    let child = w.last_item();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "For you: mine" }),
    );
    let mine = w.last_item();
    w.ok(
        "backlog_add",
        &json!({ "project": "alpha", "text": "Elsewhere" }),
    );
    let elsewhere = w.last_item();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Good idea" }),
    );
    let good = w.last_item();
    let (is_error, text) = w.tool("backlog_start", &json!({ "id": good }));
    assert!(is_error && text.contains("never analyzed"), "{text}");
    let results = w.ok(
        "backlog_analyze",
        &json!({ "ids": [child, mine, elsewhere, good] }),
    );
    let refused = |index: usize| {
        results[index]["refused"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert!(
        refused(0).contains(&format!("epic #{epic}'s plan")),
        "{results}"
    );
    assert!(refused(1).contains("For you"), "{results}");
    assert!(
        refused(2).contains("not a project headwork runs"),
        "{results}"
    );
    assert_eq!(
        results[3]["spawned"]["task"],
        json!(format!("demo-a{good}-good")),
        "{results}"
    );
    let (is_error, text) = w.tool(
        "backlog_analyze",
        &json!({ "ids": [good], "note": "once more" }),
    );
    assert!(
        w.store.backlog_item(good).unwrap().draft.notes.is_empty(),
        "a refused analysis adds no note"
    );
    assert!(
        !is_error && text.contains(&format!("task demo-a{good}-good already works on it")),
        "a live analyzer refuses a second one: {text}"
    );
    w.ok("backlog_start", &json!({ "id": mine }));
    assert_eq!(
        w.status(mine),
        BacklogStatus::InProgress,
        "a For you item only moves"
    );
}

#[test]
fn an_analysis_without_a_brief_writable_folder_keeps_its_file_in_the_home_and_stores_the_fields_in_meta()
 {
    let mut w = world_with(false);
    let (id, analyzer) = w.analyze_plain("Nowhere to write");
    let expected = format!(
        "{}/ideas/{id}-nowhere-write.md",
        w.home.root().display().to_string().replace('\\', "/")
    );
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(brief.contains(&format!("Writes: {expected}")), "{brief}");
    assert!(
        brief.contains("is never committed: send the finished plan file"),
        "{brief}"
    );
    std::fs::create_dir_all(Path::new(&expected).parent().unwrap()).unwrap();
    std::fs::write(&expected, "# Nowhere\n\n## Risks\n\nnone\n").unwrap();
    w.grill(&analyzer, GrillPick::Park);
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "reject", "estimate": "S",
                 "questions": ["Still wanted?"] }),
    );
    assert_eq!(finished["plan_file"], json!(expected));
    assert!(
        finished["next"].as_str().unwrap().contains("push nothing"),
        "{finished}"
    );
    assert!(
        std::fs::read_to_string(&expected)
            .unwrap()
            .contains("## Risks")
    );
    let outputs = w.store.item_outputs(id).unwrap();
    let plan = outputs.newest(OutputKind::Plan).unwrap();
    assert_eq!(plan.path, None, "a home-local file is not exported");
    assert!(plan.body.contains("## Summary\n\nSmall."), "{}", plan.body);
    assert_eq!(plan.meta["summary"], json!("Small."));
    assert_eq!(plan.meta["verdict"], json!("reject"));
    assert_eq!(plan.meta["estimate"], json!("S"));
    assert_eq!(plan.meta["questions"], json!(["Still wanted?"]));
    assert_eq!(plan.meta["pick"], json!("park"));
    assert_eq!(plan.meta["children"], json!([]));
    assert!(
        !Path::new(&w.notes()).exists(),
        "nothing under a notes root"
    );

    std::fs::remove_file(&expected).unwrap();
    let again = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let second = again[0]["spawned"]["task"].as_str().unwrap().to_owned();
    let task = w.store.find_task(&second).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(
        brief.contains("## Summary\n\nSmall.") && brief.contains("1. Still wanted?"),
        "the digest comes from the stored meta when the file is gone: {brief}"
    );
}

#[test]
fn an_analysis_with_a_root_stays_in_the_home_and_stores_meta_too() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Rooted idea");
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(!brief.contains("Commit and push the plan file"), "{brief}");
    assert!(!brief.contains(&w.notes()), "{brief}");
    w.grill(&analyzer, GrillPick::Park);
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "reject", "estimate": "S" }),
    );
    let path = format!("{}/ideas/{id}-rooted.md", w.home_dir());
    assert_eq!(finished["plan_file"], json!(path));
    assert!(Path::new(&path).is_file());
    let outputs = w.store.item_outputs(id).unwrap();
    let plan = outputs.newest(OutputKind::Plan).unwrap();
    assert_eq!(plan.path, None, "a home file is not exported");
    assert_eq!(plan.meta["summary"], json!("Small."));
    assert!(
        !finished["next"]
            .as_str()
            .unwrap()
            .contains("commit and push"),
        "{finished}"
    );
    assert!(
        !Path::new(&w.notes()).exists(),
        "nothing under the brief_writable root"
    );
}

#[test]
fn a_go_without_a_brief_writable_folder_spawns_a_task_that_names_the_stored_plan_output() {
    let mut w = world_with(false);
    let (id, analyzer) = w.analyze_plain("Home plan");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do the home plan\n" }),
    );
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "single", "estimate": "S" }),
    );
    assert!(finished.get("spawn_failed").is_none(), "{finished}");
    let output = w
        .store
        .item_outputs(id)
        .unwrap()
        .newest(OutputKind::Plan)
        .unwrap()
        .id;
    let spawned = w.store.backlog_item(id).unwrap().task.unwrap().name;
    let task = w.store.find_task(&spawned).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(
        brief.contains(&format!("`plan` output #{output}")) && !brief.contains("/ideas/"),
        "{brief}"
    );
}

#[test]
fn an_epic_s_analysis_works_without_a_brief_writable_folder() {
    let mut w = world_with(false);
    let epic = w.add_epic("Nowhere to write");
    let results = w.ok("backlog_analyze", &json!({ "ids": [epic] }));
    assert!(results[0].get("refused").is_none(), "{results}");
    assert_eq!(w.status(epic), BacklogStatus::InProgress);
}

fn close_task(w: &mut World, name: &str) {
    let task = w.store.find_task(name).unwrap().unwrap();
    w.store
        .transition(task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    w.store
        .transition(
            task.id,
            &Trigger::Cleaned(headwork_core::lifecycle::CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: headwork_core::lifecycle::WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
}

#[test]
fn a_plain_item_s_analyzer_gets_no_plan_tools_and_its_close_puts_the_item_in_review() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Plain idea" }),
    );
    let id = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    let names = w.tool_names(&analyzer);
    for tool in PLAN {
        assert!(!names.contains(&(*tool).to_owned()), "{tool} in {names:?}");
    }
    let (is_error, text) = w.worker(&analyzer, "plan_finish", &json!({}));
    assert!(is_error && text.contains("not one"), "{text}");
    assert_eq!(
        w.status(id),
        BacklogStatus::InProgress,
        "plan_finish never finishes a plain item"
    );
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    assert_eq!(
        headwork::ops::epic::explored_epic(&w.store, &task).unwrap(),
        None
    );
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(
        brief.contains("`analysis_brief`") && brief.contains("`analysis_split`"),
        "{brief}"
    );
    close_task(&mut w, &analyzer);
    assert_eq!(
        w.status(id),
        BacklogStatus::Blocked(headwork_core::backlog::Block {
            reason: BlockReason::Decision,
            note: Some(format!("analysis ready: task {analyzer} ended")),
            before: headwork_core::backlog::ReturnTo::InProgress,
        })
    );
    let later = w.ok("backlog_later", &json!({ "id": id }));
    assert!(
        later["items"][0].as_str().unwrap().contains("Plain idea"),
        "{later}"
    );
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    let (is_error, text) = w.tool("backlog_later", &json!({ "id": id }));
    assert!(is_error && text.contains("already backlog"), "{text}");
}

#[test]
fn a_start_spawns_an_epic_child_the_runner_skipped_and_refuses_one_it_would_start() {
    let mut w = world();
    let epic = w.add_epic("Holder");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Skipped kind", "parent": epic }),
    );
    let skipped = w.last_item();
    w.store
        .edit_backlog_item(
            skipped,
            &headwork_store::BacklogEdit {
                plan: headwork_store::ItemPlan {
                    task_kind: Some("scene".to_owned()),
                    ..headwork_store::ItemPlan::default()
                },
                ..headwork_store::BacklogEdit::default()
            },
            Actor::User,
        )
        .unwrap();
    let (is_error, text) = w.tool("backlog_start", &json!({ "id": skipped }));
    assert!(!is_error, "{text}");
    assert_eq!(w.status(skipped).kind(), ItemStatus::InProgress);
    assert!(
        w.store.backlog_item(skipped).unwrap().task.is_some(),
        "linked to the task the start spawned"
    );
}

#[test]
fn a_start_refuses_an_epic_s_child_and_a_stored_brief_never_writes_the_analysis() {
    let mut w = world();
    let epic = w.add_epic("Holder");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Child", "parent": epic }),
    );
    let child = w.last_item();
    let (is_error, text) = w.tool("backlog_start", &json!({ "id": child }));
    assert!(
        is_error && text.contains(&format!("#{child} belongs to epic #{epic}")),
        "{text}"
    );
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Planned idea" }),
    );
    let id = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                plan: headwork_store::ItemPlan {
                    brief: Some(
                        "Goal: do the planned work

Writes: S:/elsewhere/x.md
"
                        .to_owned(),
                    ),
                    task_kind: Some("code".to_owned()),
                    ..headwork_store::ItemPlan::default()
                },
                ..headwork_store::BacklogEdit::default()
            },
            Actor::Worker,
        )
        .unwrap();
    close_task(&mut w, &analyzer);
    let change = w.ok("backlog_unblock", &json!({ "id": id }));
    let task = w
        .store
        .find_task(change["spawned"]["task"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    let analysis = format!("{}/ideas/{id}-planned-idea.md", w.home_dir());
    assert!(brief.starts_with("Goal: do the planned work"), "{brief}");
    assert!(!brief.contains(&analysis), "{brief}");
    assert!(
        !brief.contains("Writes: S:/elsewhere") && !brief.contains(&format!("Writes: {analysis}")),
        "{brief}"
    );
}

#[test]
fn a_spawn_that_fails_after_the_start_from_review_is_reported_and_the_item_is_blocked_task_lost() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Bad plan" }),
    );
    let id = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                plan: headwork_store::ItemPlan {
                    model: Some("no-such-model".to_owned()),
                    ..headwork_store::ItemPlan::default()
                },
                ..headwork_store::BacklogEdit::default()
            },
            Actor::Worker,
        )
        .unwrap();
    close_task(&mut w, &analyzer);
    let change = w.ok("backlog_unblock", &json!({ "id": id }));
    assert!(
        change["spawn_failed"]
            .as_str()
            .unwrap_or_default()
            .contains("planned model"),
        "{change}"
    );
    assert!(change.get("spawned").is_none(), "{change}");
    let item = w.store.backlog_item(id).unwrap();
    let block = item.draft.status.block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost);
    assert!(block.note.unwrap().contains("planned model"));
    assert!(item.task.is_none(), "{:?}", item.task);
}

#[test]
fn the_start_after_review_spawns_a_plain_item_s_task_from_its_plan() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Ship it" }),
    );
    let id = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    close_task(&mut w, &analyzer);
    let change = w.ok("backlog_unblock", &json!({ "id": id }));
    let task = format!("demo-i{id}-ship");
    assert_eq!(change["spawned"]["task"], json!(task), "{change}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert_eq!(item.task.map(|linked| linked.name), Some(task.clone()));
    let spawned = w.store.find_task(&task).unwrap().unwrap();
    assert_eq!(spawned.kind, "code", "the default kind of a plan");
    let brief = std::fs::read_to_string(&spawned.brief_path).unwrap();
    let analysis = format!("{}/ideas/{id}-ship.md", w.home_dir());
    assert!(brief.starts_with("Goal: Ship it"), "{brief}");
    assert!(!brief.contains(&format!("Writes: {analysis}")), "{brief}");
    assert!(!brief.contains(&w.notes()), "{brief}");
    assert!(!w.store.is_analyzer(id, spawned.id).unwrap());
}

#[test]
fn the_flag_table_plans_no_review_for_a_main_only_kind_and_level_one_for_code() {
    let mut w = world();
    let start = |w: &mut World, text: &str, kind: &str| {
        let (id, analyzer) = w.analyze_plain(text);
        w.worker_ok(
            &analyzer,
            "analysis_brief",
            &json!({ "brief": format!("Goal: {text}
"), "kind": kind }),
        );
        close_task(w, &analyzer);
        let change = w.ok("backlog_unblock", &json!({ "id": id }));
        let name = change["spawned"]["task"].as_str().unwrap().to_owned();
        w.store.find_task(&name).unwrap().unwrap()
    };
    let release = start(&mut w, "Cut the release", "release");
    assert!(
        release.in_main,
        "a main-only kind runs in the main checkout"
    );
    assert_eq!(
        (release.review_plan, release.merge),
        (None, headwork_core::MergeMode::Auto),
        "a main-only kind: no review, auto"
    );
    let code = start(&mut w, "Fix the bug", "code");
    assert_eq!(
        (code.review_plan, code.merge),
        (
            Some(headwork_core::review::Level::Light),
            headwork_core::MergeMode::Auto
        ),
        "code: the table's level 1 and auto"
    );
}

#[test]
fn the_start_after_review_of_an_epic_lets_the_runner_start_its_children() {
    let mut w = world();
    let (epic, analyzer) = w.spin_up("Runner epic");
    w.worker_ok(
        &analyzer,
        "plan_add",
        &json!({ "text": "First piece", "brief": "Goal: first piece\n" }),
    );
    let child = w.last_item();
    close_task(&mut w, &analyzer);
    assert_eq!(
        w.status(epic).block().map(|block| block.reason),
        Some(BlockReason::Decision),
        "an analyzed epic waits for the user's start"
    );
    assert_eq!(
        w.status(child),
        BacklogStatus::Backlog,
        "nothing ran before the start"
    );
    let change = w.ok("backlog_unblock", &json!({ "id": epic }));
    assert_eq!(w.status(epic), BacklogStatus::InProgress, "{change}");
    assert_eq!(w.status(child), BacklogStatus::InProgress, "{change}");
    let linked = w.store.backlog_item(child).unwrap().task.unwrap();
    assert!(
        linked.name.starts_with(&format!("demo-e{epic}-{child}")),
        "{linked:?}"
    );
}

#[test]
fn only_an_epic_explorer_sees_and_calls_the_plan_tools() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Visible plan");
    let names = w.tool_names(&explorer);
    for tool in PLAN {
        assert!(names.contains(&(*tool).to_owned()), "{tool} in {names:?}");
    }
    let notes = w.notes();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "look", "kind": "explore", "brief": format!("Look.\nWrites: {notes}/look.md") }),
    );
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "work", "brief": "# Goal: Work\n" }),
    );
    for task in ["demo-look", "demo-work"] {
        let names = w.tool_names(task);
        assert!(
            !names.iter().any(|name| name.starts_with("plan_")),
            "{task}: {names:?}"
        );
        let (is_error, text) = w.worker(task, "plan_list", &json!({}));
        assert!(is_error && text.contains("epic explorer"), "{task}: {text}");
    }
}

#[test]
fn an_explorers_report_on_a_child_is_not_written_to_the_file_of_its_brief() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Report target");
    let added = w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Child piece", "brief": "Goal: a piece" }),
    );
    let child = w.last_item();
    w.worker_ok(
        &explorer,
        "item_output_add",
        &json!({ "id": child, "kind": "report", "title": "Child report", "body": "text" }),
    );
    let outputs = w.store.item_outputs(child).unwrap().current;
    let path = outputs[0].path.clone().unwrap();
    assert!(path.contains("/reports/"), "{added} {path}");
}

#[test]
#[expect(clippy::too_many_lines, reason = "one plan walked through every tool")]
fn an_epic_explorer_plans_children_orders_them_and_finishes_the_epic_when_none_is_open() {
    let mut w = world();
    let (epic, explorer) = w.spin_up("Full plan");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Outside item" }),
    );
    let outside = w.last_item();
    let first = w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Store piece", "brief": "Goal: add the store piece\n\nDone when tests pass.", "model": "sonnet", "review": 2 }),
    );
    assert!(
        first["items"][0]
            .as_str()
            .unwrap()
            .contains(&format!("in epic #{epic}")),
        "{first}"
    );
    let first = w.last_item();
    let child = w.store.backlog_item(first).unwrap();
    assert_eq!(
        (
            child.parent,
            child.draft.project.as_str(),
            child.draft.section.as_deref()
        ),
        (Some(epic), "demo", Some("Plans")),
        "project and section come from the epic"
    );
    let plan = w.store.backlog_plan(first).unwrap();
    assert_eq!(
        (
            plan.task_kind.as_deref(),
            plan.model.as_deref(),
            plan.review
        ),
        (Some("code"), Some("sonnet"), Some(2))
    );
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Core piece", "brief": "Goal: core", "kind": "explore", "after": [first, outside] }),
    );
    let second = w.last_item();
    assert_eq!(
        w.status(second).kind(),
        ItemStatus::Blocked,
        "a child with an open dependency starts blocked"
    );
    assert_eq!(
        w.status(second).block().map(|block| block.reason),
        Some(BlockReason::Depends)
    );
    let listed = w.worker_ok(&explorer, "plan_list", &json!({}));
    assert_eq!(listed["epic"]["id"], json!(epic));
    assert_eq!(listed["epic"]["status"], json!("in_progress"));
    let children = listed["children"].as_array().unwrap();
    assert_eq!(children.len(), 2, "{listed}");
    assert_eq!(children[0]["has_brief"], json!(true));
    assert_eq!(children[0]["review"], json!(2));
    assert_eq!(children[1]["task_kind"], json!("explore"));
    assert_eq!(children[1]["keep"], json!(false), "no plan tool sets keep");
    assert_eq!(
        children[1]["deps"],
        json!([outside, first]),
        "ascending ids"
    );
    assert_eq!(children[1]["blocked_reason"], json!("depends"));
    w.worker_ok(
        &explorer,
        "plan_edit",
        &json!({ "id": second, "text": "Core piece, smaller", "model": "haiku", "review": 1, "keep": true }),
    );
    let edited = w.store.backlog_plan(second).unwrap();
    assert_eq!(edited.keep, None, "a worker's plan_edit has no keep field");
    assert_eq!(
        (
            edited.model.as_deref(),
            edited.review,
            edited.brief.as_deref()
        ),
        (Some("haiku"), Some(1), Some("Goal: core"))
    );
    assert_eq!(
        w.store.backlog_item(second).unwrap().draft.text,
        "Core piece, smaller"
    );
    w.worker_ok(
        &explorer,
        "plan_edit",
        &json!({ "id": second, "scene": "sand" }),
    );
    w.worker_ok(
        &explorer,
        "plan_edit",
        &json!({ "id": second, "review": 2 }),
    );
    assert_eq!(
        w.store.backlog_plan(second).unwrap().scene.as_deref(),
        Some("sand"),
        "an edit that names no scene keeps it"
    );
    w.worker_ok(
        &explorer,
        "plan_edit",
        &json!({ "id": second, "scene": "  " }),
    );
    assert_eq!(
        w.store.backlog_plan(second).unwrap().scene,
        None,
        "a blank scene clears it"
    );
    w.worker_ok(
        &explorer,
        "plan_undepend",
        &json!({ "id": second, "on": outside }),
    );
    assert_eq!(w.store.backlog_item(second).unwrap().deps, [first]);
    w.worker_ok(
        &explorer,
        "plan_depend",
        &json!({ "id": first, "on": [outside] }),
    );
    assert_eq!(w.store.backlog_item(first).unwrap().deps, [outside]);
    let (is_error, text) = w.worker(&explorer, "plan_finish", &json!({}));
    assert!(
        is_error && text.contains("an analyzer never finishes the plan"),
        "{text}"
    );
    w.worker_ok(
        &explorer,
        "plan_cancel",
        &json!({ "id": second, "reason": "folded into the store piece" }),
    );
    w.worker_ok(&explorer, "plan_cancel", &json!({ "id": first }));
    assert_eq!(w.status(first), BacklogStatus::Cancelled);
    let (is_error, text) = w.worker(
        &explorer,
        "analysis_finish",
        &json!({
            "summary": "Nothing left once both pieces were folded away.",
            "verdict": "epic",
            "estimate": "none",
        }),
    );
    assert!(
        is_error && text.contains("add children with `plan_add`"),
        "{text}"
    );
    w.grill(&explorer, GrillPick::Park);
    let done = w.worker_ok(
        &explorer,
        "analysis_finish",
        &json!({
            "summary": "Nothing left once both pieces were folded away.",
            "verdict": "reject",
            "estimate": "none",
        }),
    );
    assert_eq!(done["status"], json!("backlog"), "{done}");
    let item = w.store.backlog_item(epic).unwrap();
    assert_eq!(item.draft.status.kind(), ItemStatus::Backlog);
    assert_eq!(item.task, None, "the analysis block ends the link");
    let task = w.store.find_task(&explorer).unwrap().unwrap();
    let logged = w
        .store
        .events(headwork_store::EventFilter {
            task: Some(task.id),
            limit: 500,
        })
        .unwrap();
    for kind in [
        "backlog-added",
        "backlog-moved",
        "backlog-edited",
        "backlog-depended",
        "backlog-undepended",
    ] {
        assert!(
            logged.iter().any(|event| event.kind == kind),
            "{kind} is logged with the explorer's task"
        );
    }
}

#[test]
fn the_plan_tools_refuse_items_outside_the_epic_started_children_and_bad_fields() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Guarded plan");
    let (other, _) = w.spin_up("Other plan");
    let (is_error, text) = w.worker(&explorer, "plan_add", &json!({ "text": "No brief" }));
    assert!(is_error && text.contains("brief"), "{text}");
    for (field, value) in [
        ("review", json!(5)),
        ("model", json!("gpt")),
        ("kind", json!("Not A Kind")),
    ] {
        let mut args = json!({ "text": "Bad", "brief": "Goal: x" });
        args[field] = value;
        let (is_error, text) = w.worker(&explorer, "plan_add", &args);
        assert!(is_error, "{field}: {text}");
    }
    let (is_error, text) = w.worker(
        &explorer,
        "plan_add",
        &json!({ "text": "Empty", "brief": "  " }),
    );
    assert!(is_error && text.contains("empty"), "{text}");
    let other_explorer = w.explorer_of(other).name.to_string();
    w.worker_ok(
        &other_explorer,
        "plan_add",
        &json!({ "text": "Theirs", "brief": "Goal: theirs" }),
    );
    let theirs = w.last_item();
    for (tool, args) in [
        ("plan_edit", json!({ "id": theirs, "text": "Mine now" })),
        ("plan_cancel", json!({ "id": theirs })),
        ("plan_depend", json!({ "id": theirs, "on": [other] })),
        ("plan_undepend", json!({ "id": theirs, "on": other })),
    ] {
        let (is_error, text) = w.worker(&explorer, tool, &args);
        assert!(
            is_error && text.contains("not a child of epic"),
            "{tool}: {text}"
        );
    }
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Started child", "brief": "# Goal: started\n" }),
    );
    let started = w.last_item();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "started", "brief": "# Goal: started\n", "backlog": started }),
    );
    assert_eq!(w.status(started), BacklogStatus::InProgress);
    let (is_error, text) = w.worker(
        &explorer,
        "plan_edit",
        &json!({ "id": started, "brief": "Goal: other" }),
    );
    assert!(is_error && text.contains("in_progress"), "{text}");
    let (is_error, text) = w.worker(&explorer, "plan_cancel", &json!({ "id": started }));
    assert!(is_error && text.contains("may not move"), "{text}");
    assert_eq!(
        w.status(started),
        BacklogStatus::InProgress,
        "a started child is never cancelled by the explorer"
    );
    let (is_error, text) = w.worker(&explorer, "plan_finish", &json!({}));
    assert!(
        is_error && text.contains("an analyzer never finishes the plan"),
        "{text}"
    );
}

#[test]
fn the_end_of_the_explorer_s_task_leaves_its_epic_in_progress_for_a_later_explorer() {
    let mut w = world();
    let (epic, explorer) = w.spin_up("Long epic");
    let task = w.store.find_task(&explorer).unwrap().unwrap();
    let blocked = w
        .store
        .record_partial_outcome(&task, "session", Some("planned"), Actor::Worker)
        .unwrap();
    assert!(blocked.is_empty(), "{blocked:?}");
    assert_eq!(
        w.status(epic),
        BacklogStatus::InProgress,
        "an epic is never blocked partial by its explorer"
    );
    w.store.drop_task(task.id, Actor::User).unwrap();
    assert_eq!(
        w.status(epic).block().map(|block| block.reason),
        Some(BlockReason::TaskLost),
        "a dropped explorer blocks its epic as task_lost"
    );
}

#[test]
fn an_epic_explorer_s_rules_give_the_epic_section_instead_of_the_report_one() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Ruled epic");
    let task = w.store.find_task(&explorer).unwrap().unwrap();
    let files = RuleFiles::load(&w.home, &w.config).unwrap();
    let dir = w.dir.path().join("demo");
    let render = |epic| {
        files.render(
            Role::Worker,
            &w.config,
            Path::new(EXE),
            Some(&Card {
                task: &task,
                dir: &dir,
                parent: None,
                epic,
                analyzer: false,
            }),
        )
    };
    let epic_rules = render(true);
    assert!(epic_rules.contains(EPIC_EXPLORER_HEADING), "{epic_rules}");
    assert!(
        !epic_rules.contains(EXPLORER_REPORT_HEADING),
        "{epic_rules}"
    );
    assert!(epic_rules.contains("plan_finish"), "{epic_rules}");
    let plain_rules = render(false);
    assert!(
        plain_rules.contains(EXPLORER_REPORT_HEADING),
        "{plain_rules}"
    );
    assert!(
        !plain_rules.contains(EPIC_EXPLORER_HEADING),
        "{plain_rules}"
    );
}

#[test]
fn a_re_analysis_after_a_lost_analyzer_gets_a_task_name_of_its_own() {
    let mut w = world();
    let (epic, first) = w.spin_up("Lost once");
    let task = w.store.find_task(&first).unwrap().unwrap();
    w.store.drop_task(task.id, Actor::User).unwrap();
    assert_eq!(
        w.status(epic).block().map(|block| block.reason),
        Some(BlockReason::TaskLost)
    );
    let again = w.ok("backlog_analyze", &json!({ "ids": [epic] }));
    let second = again[0]["spawned"]["task"].as_str().unwrap().to_owned();
    assert_eq!(second, format!("{first}-2"), "{again}");
    assert_eq!(w.status(epic), BacklogStatus::InProgress);
    assert_eq!(w.explorer_of(epic).name.to_string(), second);
    assert_eq!(w.explorer_of(epic).epic, Some(epic));
}

#[test]
fn the_role_survives_the_analysis_and_the_changing_tools_need_the_epic_in_progress() {
    let mut w = world();
    let (epic, explorer) = w.spin_up("Short epic");
    w.grill(&explorer, GrillPick::Park);
    w.worker_ok(
        &explorer,
        "analysis_finish",
        &json!({ "summary": "Nothing to do.", "verdict": "reject", "estimate": "none" }),
    );
    assert_eq!(w.status(epic).kind(), ItemStatus::Backlog);
    let names = w.tool_names(&explorer);
    assert!(names.contains(&"plan_list".to_owned()), "{names:?}");
    let listed = w.worker_ok(&explorer, "plan_list", &json!({}));
    assert_eq!(listed["epic"]["status"], json!("backlog"));
    for (tool, args) in [
        ("plan_add", json!({ "text": "Late", "brief": "Goal: late" })),
        ("plan_edit", json!({ "id": epic, "text": "x" })),
        ("plan_depend", json!({ "id": epic, "on": [epic] })),
        ("plan_undepend", json!({ "id": epic, "on": epic })),
        ("plan_cancel", json!({ "id": epic })),
        ("plan_finish", json!({})),
    ] {
        let (is_error, text) = w.worker(&explorer, tool, &args);
        assert!(
            is_error && text.contains("not in progress"),
            "{tool}: {text}"
        );
    }
}

#[test]
fn plan_edit_refuses_done_cancelled_and_blocked_children_a_live_task_works_on() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Edit guard");
    let child = |w: &mut World, text: &str| {
        w.worker_ok(
            &explorer,
            "plan_add",
            &json!({ "text": text, "brief": format!("# Goal: {text}\n") }),
        );
        w.last_item()
    };
    let done = child(&mut w, "Done child");
    let cancelled = child(&mut w, "Cancelled child");
    let held = child(&mut w, "Held child");
    w.ok("backlog_done", &json!({ "id": done, "note": "by hand" }));
    w.worker_ok(&explorer, "plan_cancel", &json!({ "id": cancelled }));
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "held", "brief": "# Goal: held\n", "backlog": held }),
    );
    w.worker_ok(
        "demo-held",
        "item_block",
        &json!({ "reason": "decision", "note": "which way" }),
    );
    assert_eq!(w.status(held).kind(), ItemStatus::Blocked);
    for (id, word) in [(done, "done"), (cancelled, "cancelled")] {
        let (is_error, text) = w.worker(&explorer, "plan_edit", &json!({ "id": id, "text": "x" }));
        assert!(is_error && text.contains(word), "{word}: {text}");
    }
    let (is_error, text) = w.worker(&explorer, "plan_edit", &json!({ "id": held, "text": "x" }));
    assert!(
        is_error && text.contains("live task") && text.contains("demo-held"),
        "{text}"
    );
    assert_eq!(w.store.backlog_item(held).unwrap().draft.text, "Held child");
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one explorer walked through every plan_add refusal"
)]
fn plan_add_refuses_bad_dependencies_other_projects_and_kinds_and_takes_section_and_owner_overrides()
 {
    let mut w = world();
    let (epic, explorer) = w.spin_up("Add guard");
    w.ok("backlog_add", &json!({ "project": "demo", "text": "Gone" }));
    let gone = w.last_item();
    {
        let env = Env {
            home: &w.home,
            config: &w.config,
            host: &w.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        headwork::ops::backlog::cancel(&mut w.store, &env, gone, Some("the user said no")).unwrap();
    }
    let count = |w: &World| {
        w.store
            .backlog_items(&headwork_store::BacklogFilter {
                epic: Some(epic),
                ..headwork_store::BacklogFilter::default()
            })
            .unwrap()
            .len()
    };
    for (after, why) in [
        (json!([gone]), "cancelled"),
        (json!([9999]), "9999"),
        (json!([epic]), "its own epic"),
    ] {
        let (is_error, text) = w.worker(
            &explorer,
            "plan_add",
            &json!({ "text": "Waits", "brief": "Goal: w", "after": after }),
        );
        assert!(is_error && text.contains(why), "{why}: {text}");
        assert_eq!(count(&w), 0, "nothing added for {why}");
    }
    let (is_error, text) = w.worker(
        &explorer,
        "plan_add",
        &json!({ "text": "Elsewhere", "brief": "Goal: e", "project": "alpha" }),
    );
    assert!(
        is_error && text.contains("not a project headwork runs"),
        "{text}"
    );
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Beta", "brief": "Goal: beta", "project": "beta" }),
    );
    let beta = w.last_item();
    assert_eq!(
        w.store.backlog_item(beta).unwrap().draft.project,
        "beta",
        "a child of another project headwork runs is planned"
    );
    w.worker_ok(&explorer, "plan_cancel", &json!({ "id": beta }));
    for (kind, why) in [
        ("review", "never started by the epic runner"),
        ("scene", "[epics] kinds"),
    ] {
        let (is_error, text) = w.worker(
            &explorer,
            "plan_add",
            &json!({ "text": "Kind", "brief": "Goal: kind", "kind": kind }),
        );
        assert!(
            is_error && text.contains(why),
            "{kind}: the runner's own reason, {text}"
        );
    }
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "First", "brief": "Goal: first", "project": "demo", "section": "Custom", "owner": "user" }),
    );
    let first = w.last_item();
    let item = w.store.backlog_item(first).unwrap();
    assert_eq!(
        (
            item.draft.project.as_str(),
            item.draft.section.as_deref(),
            item.draft.owner.as_str()
        ),
        ("demo", Some("Custom"), "user")
    );
    let (is_error, text) = w.worker(
        &explorer,
        "plan_edit",
        &json!({ "id": first, "kind": "silent" }),
    );
    assert!(
        is_error && text.contains("never started by the epic runner"),
        "{text}"
    );
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Second", "brief": "Goal: second", "after": [first] }),
    );
    let second = w.last_item();
    let (is_error, text) = w.worker(
        &explorer,
        "plan_depend",
        &json!({ "id": first, "on": [second] }),
    );
    assert!(is_error && text.contains("cycle"), "{text}");
    let (is_error, text) = w.worker(
        &explorer,
        "plan_depend",
        &json!({ "id": first, "on": [epic] }),
    );
    assert!(is_error && text.contains("its own epic"), "{text}");
    assert_eq!(
        w.store.backlog_item(first).unwrap().deps,
        Vec::<i64>::new(),
        "nothing added"
    );
}

#[test]
fn an_explore_part_or_an_explorer_only_linked_to_a_child_gets_no_plan_tools() {
    let mut w = world();
    let (epic, explorer) = w.spin_up("Scoped epic");
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Child", "brief": "# Goal: child\n" }),
    );
    let child = w.last_item();
    let notes = w.notes();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "replan", "kind": "explore", "backlog": child,
                 "brief": format!("Look again.\nWrites: {notes}/replan.md") }),
    );
    w.make_plain("demo-replan");
    let linked = w.store.find_task("demo-replan").unwrap().unwrap();
    assert_eq!(linked.epic, None);
    assert_eq!(headwork::ops::epic::epic_of(&linked), None);
    let names = w.tool_names("demo-replan");
    assert!(
        !names.iter().any(|name| name.starts_with("plan_")),
        "{names:?}"
    );
    let lead = w
        .store
        .create_task(
            &w.config,
            &new_task("lead", "task", TaskShape::Lead),
            Actor::User,
        )
        .unwrap();
    let part = w
        .store
        .create_task(
            &w.config,
            &new_task("lead-part", "explore", TaskShape::Part { parent: lead.id }),
            Actor::User,
        )
        .unwrap();
    w.store.set_task_epic(part.id, epic, Actor::User).unwrap();
    let part = w.store.task(part.id).unwrap();
    assert_eq!(
        headwork::ops::epic::epic_of(&part),
        None,
        "a part is no explorer"
    );
    let names = w.tool_names("demo-lead-part");
    assert!(
        !names.iter().any(|name| name.starts_with("plan_")),
        "{names:?}"
    );
    let files = RuleFiles::load(&w.home, &w.config).unwrap();
    let dir = w.dir.path().join("demo");
    let rules = files.render(
        Role::Worker,
        &w.config,
        Path::new(EXE),
        Some(&Card {
            task: &linked,
            dir: &dir,
            parent: None,
            epic: headwork::ops::epic::epic_of(&linked).is_some(),
            analyzer: false,
        }),
    );
    assert!(rules.contains(EXPLORER_REPORT_HEADING), "{rules}");
    assert!(!rules.contains(EPIC_EXPLORER_HEADING), "{rules}");
}

fn new_task(
    slug: &str,
    kind: &str,
    shape: TaskShape<headwork_store::TaskId>,
) -> headwork_store::NewTask {
    headwork_store::NewTask {
        loop_spec: None,
        request: headwork_core::TaskRequest {
            project: headwork_core::ProjectName::new("demo").unwrap(),
            slug: headwork_core::Slug::new(slug).unwrap(),
            kind: kind.to_owned(),
            model: Some(Model::Sonnet),
            effort: None,
            in_main: false,
            keep: false,
            close: CloseMode::Silent,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: format!("briefs/demo-{slug}.md"),
        depends_on: None,
        permission_mode: headwork_core::PermissionMode::Auto,
        shape,
        holds: headwork_core::backlog::TaskHolds::default(),
    }
}

#[test]
fn plan_add_and_plan_edit_refuse_a_brief_holding_a_writes_line() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Granted epic");
    let notes = w.notes();
    let (is_error, text) = w.worker(
        &explorer,
        "plan_add",
        &json!({ "text": "Grabby", "brief": format!("Goal: grab\n- writes: {notes}/night.md") }),
    );
    assert!(is_error && text.contains("`Writes:` line"), "{text}");
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Fine", "brief": "Goal: fine" }),
    );
    let fine = w.last_item();
    let (is_error, text) = w.worker(
        &explorer,
        "plan_edit",
        &json!({ "id": fine, "brief": format!("Goal: fine\nWrites: {notes}/x.md") }),
    );
    assert!(is_error && text.contains("`Writes:` line"), "{text}");
}

const ANALYSIS: &[&str] = &["analysis_brief", "analysis_split", "analysis_finish"];

impl World {
    fn make_plain(&self, task: &str) {
        let conn = rusqlite::Connection::open(self.home.root().join("state.db")).unwrap();
        conn.execute(
            "UPDATE tasks SET lead = 0 WHERE project || '-' || slug = ?1",
            [task],
        )
        .unwrap();
    }

    fn analyze_plain(&mut self, text: &str) -> (i64, String) {
        self.ok("backlog_add", &json!({ "project": "demo", "text": text }));
        let id = self.last_item();
        let started = self.ok("backlog_analyze", &json!({ "ids": [id] }));
        let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
        self.make_plain(&analyzer);
        (id, analyzer)
    }

    fn reported(&self, task: &str) {
        let id = self.store.find_task(task).unwrap().unwrap().id;
        self.store
            .append_event(
                Actor::Hook,
                Some(id),
                None,
                "report",
                &json!({ "status": "done" }),
            )
            .unwrap();
    }
}

#[test]
fn only_an_analyzer_lists_and_calls_the_analysis_tools() {
    let mut w = world();
    let (_, analyzer) = w.analyze_plain("Weigh the idea");
    let names = w.tool_names(&analyzer);
    for tool in ANALYSIS {
        assert!(names.contains(&(*tool).to_owned()), "{tool} in {names:?}");
    }
    let notes = w.notes();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "look", "kind": "explore",
                 "brief": format!("Look around.\nWrites: {notes}/look.md") }),
    );
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Plain work" }),
    );
    let plain = w.last_item();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "work", "kind": "code", "backlog": plain,
                 "brief": "Goal: plain work\n" }),
    );
    for task in ["demo-look", "demo-work"] {
        let names = w.tool_names(task);
        for tool in ANALYSIS {
            assert!(
                !names.contains(&(*tool).to_owned()),
                "{task}: {tool} in {names:?}"
            );
            let (is_error, text) = w.worker(task, tool, &json!({}));
            assert!(
                is_error && text.contains("an analyzer's tool"),
                "{task} {tool}: {text}"
            );
        }
    }
    let (is_error, text) = w.worker(
        "demo-work",
        "item_block",
        &json!({ "reason": "event", "note": "waits" }),
    );
    assert!(!is_error, "a plain worker still blocks its item: {text}");
}

#[test]
fn analysis_brief_stores_a_plain_item_s_plan_and_refuses_a_writes_line_and_an_epic() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Small fix");
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: fix\nWrites: /tmp/x.md" }),
    );
    assert!(is_error && text.contains("`Writes:` line"), "{text}");
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: fix", "review": 7 }),
    );
    assert!(is_error && text.contains("`review`"), "{text}");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: fix it\n", "model": "haiku", "review": 1 }),
    );
    let plan = w.store.backlog_plan(id).unwrap();
    assert_eq!(plan.brief.as_deref(), Some("Goal: fix it"));
    assert_eq!(plan.task_kind.as_deref(), Some("code"), "the default kind");
    assert_eq!(plan.model.as_deref(), Some("haiku"));
    assert_eq!(plan.review, Some(1));
    let (epic, epic_analyzer) = w.spin_up("Big plan");
    let (is_error, text) = w.worker(
        &epic_analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: all of it" }),
    );
    assert!(is_error && text.contains("is an epic"), "{text}");
    assert_eq!(w.store.backlog_plan(epic).unwrap().brief, None);
}

#[test]
fn a_brief_naming_a_user_only_command_is_refused_at_plan_time() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Quoting plan");
    let quoting = "Goal: fix\n\nThe user runs `scripts/release.sh` later.";
    let (is_error, text) = w.worker(
        &explorer,
        "plan_add",
        &json!({ "text": "Quoter", "brief": quoting }),
    );
    assert!(
        is_error
            && text.contains("`scripts/release.sh`")
            && text.contains("never run")
            && !text.contains("--kind"),
        "{text}"
    );
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Forbidder", "brief": "Goal: fix\n\nNever run `scripts/release.sh`." }),
    );
    let child = w.last_item();
    let (is_error, text) = w.worker(
        &explorer,
        "plan_edit",
        &json!({ "id": child, "brief": quoting }),
    );
    assert!(
        is_error && text.contains("`scripts/release.sh`") && text.contains("never run"),
        "{text}"
    );
    assert_eq!(
        w.store.backlog_plan(child).unwrap().brief.as_deref(),
        Some("Goal: fix\n\nNever run `scripts/release.sh`."),
        "the stored brief stands"
    );
}

#[test]
fn a_brief_naming_only_a_free_form_of_a_user_only_command_is_planned() {
    let mut w = world();
    let demo = headwork_core::ProjectName::new("demo").unwrap();
    w.config
        .projects
        .get_mut(&demo)
        .unwrap()
        .user_only_except
        .push("scripts/release.sh status".to_owned());
    let (_, explorer) = w.spin_up("Reading plan");
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Reader", "brief": "Goal: fix\n\nRun `scripts/release.sh status` first." }),
    );
}

#[test]
fn analysis_brief_refuses_a_user_only_command_its_kind_may_not_name() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Quoting item");
    let quoting = "Goal: read\n\nThe user runs `scripts/release.sh` later.";
    let (is_error, text) = w.worker(&analyzer, "analysis_brief", &json!({ "brief": quoting }));
    assert!(
        is_error && text.contains("`scripts/release.sh`") && text.contains("not main-only"),
        "{text}"
    );
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": quoting, "kind": "explore" }),
    );
    assert_eq!(
        w.store.backlog_plan(id).unwrap().brief.as_deref(),
        Some(quoting.trim_end())
    );
}

#[test]
fn analysis_split_makes_the_item_an_epic_and_the_plan_tools_reach_it() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Large change");
    let names = w.tool_names(&analyzer);
    assert!(!names.contains(&"plan_add".to_owned()), "{names:?}");
    let split = w.worker_ok(&analyzer, "analysis_split", &json!({}));
    assert!(
        split["next"].as_str().unwrap().contains("plan_add"),
        "{split}"
    );
    assert_eq!(
        w.store.backlog_item(id).unwrap().kind,
        headwork_core::backlog::ItemKind::Epic
    );
    let names = w.tool_names(&analyzer);
    for tool in PLAN.iter().chain(ANALYSIS) {
        assert!(names.contains(&(*tool).to_owned()), "{tool} in {names:?}");
    }
    w.worker_ok(
        &analyzer,
        "plan_add",
        &json!({ "text": "First piece", "brief": "Goal: first\n" }),
    );
    let (is_error, text) = w.worker(&analyzer, "analysis_split", &json!({}));
    assert!(is_error && text.contains("epic already"), "{text}");
    let (is_error, text) = w.worker(&analyzer, "plan_finish", &json!({}));
    assert!(
        is_error && text.contains("an analyzer never finishes the plan"),
        "{text}"
    );
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn analysis_finish_checks_the_verdict_writes_the_fixed_headings_and_starts_the_item_after_a_go() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Voice ideas");
    let report = |verdict: &str| {
        json!({
            "summary": "The orchestrator already receives voice text.",
            "verdict": verdict,
            "estimate": "M, 2-4M tokens",
            "questions": ["Should a voice idea name its project?"],
        })
    };
    for (verdict, why) in [
        ("single", "`analysis_brief` first"),
        ("epic", "`analysis_split` first"),
        ("partial", "`verdict` must be"),
    ] {
        let (is_error, text) = w.worker(&analyzer, "analysis_finish", &report(verdict));
        assert!(is_error && text.contains(why), "{verdict}: {text}");
    }
    w.reported(&analyzer);
    let (is_error, text) = w.worker(&analyzer, "done", &json!({ "summary": "analyzed" }));
    assert!(is_error && text.contains("analysis-unfinished"), "{text}");
    assert_eq!(
        w.status(id),
        BacklogStatus::InProgress,
        "a refused done moves nothing"
    );
    let path = format!("{}/ideas/{id}-voice-ideas.md", w.home_dir());
    std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "# Voice ideas\n\n## What and why\n\nThe phone dictates.\n\n## Summary\n\nstale\n",
    )
    .unwrap();
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: add `headwork idea <text>`\n" }),
    );
    w.answered(
        &analyzer,
        &[
            ("Project", "Which project gets it?", &["headwork", "me-sim"]),
            ("Voice", "Keep the voice text?", &["Yes", "No"]),
        ],
        &json!({ "Which project gets it?": "headwork", "Keep the voice text?": "only the first line" }),
    );
    let finished = w.worker_ok(&analyzer, "analysis_finish", &report("single"));
    assert_eq!(finished["item"], json!(id));
    assert_eq!(finished["pick"], json!("go"));
    assert_eq!(finished["verdict"], json!("single"));
    assert_eq!(finished["plan_file"], json!(path));
    assert_eq!(finished["status"], json!("in_progress"));
    assert!(finished.get("spawn_failed").is_none(), "{finished}");
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("the item is started"),
        "{finished}"
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        "# Voice ideas\n\n## Summary\n\nThe orchestrator already receives voice text.\n\n## Verdict\n\nsingle\n\n\
         ## Estimate\n\nM, 2-4M tokens\n\n## Questions\n\n1. Should a voice idea name its project?\n\n\
         ## Answers\n\n1. Which project gets it? \u{2014} headwork\n2. Keep the voice text? \u{2014} only the first line\n\n\
         Pick: go (default)\n\n## What and why\n\nThe phone dictates.\n"
    );
    assert_one_answers_output(&w, id);
    let spawned = assert_started(&w, id, &finished, &analyzer);
    assert_eq!(
        w.store.find_task(&analyzer).unwrap().unwrap().state,
        TaskState::Working,
        "the Go leaves the analyzer working"
    );
    let spawned_state = w.store.find_task(&spawned).unwrap().unwrap().state;
    assert!(
        matches!(
            spawned_state,
            TaskState::Spawning | TaskState::Working | TaskState::Queued
        ),
        "the spawned task is {spawned_state}"
    );
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &report("single"));
    assert!(is_error && text.contains("not under analysis"), "{text}");
    let (is_error, text) = w.worker(&analyzer, "done", &json!({ "summary": "analyzed" }));
    assert!(!is_error, "done passes after analysis_finish: {text}");
    assert_eq!(
        w.store.backlog_item(id).unwrap().task.unwrap().name,
        spawned,
        "the analyzer's end leaves the started item alone"
    );
}

/// Item `id` was started by the Go `finished` reports: in progress, analyzed, out of Review, linked to the task spawned
/// from its stored brief, which is not `analyzer`, through an unblock right after the analysis block. Returns the task.
fn assert_started(w: &World, id: i64, finished: &Value, analyzer: &str) -> String {
    assert_eq!(w.status(id), BacklogStatus::InProgress, "started");
    assert!(
        !w.store.analysis_blocked(id).unwrap(),
        "the Go took it out of Review"
    );
    assert!(
        w.store.item_analyzed(id).unwrap(),
        "the analysis block is still logged"
    );
    let spawned = finished["spawned"]["task"].as_str().unwrap().to_owned();
    assert_ne!(spawned, analyzer, "a new task, not the analyzer");
    let linked = w.store.backlog_item(id).unwrap().task.unwrap();
    assert_eq!(linked.name, spawned, "the spawned task works on it");
    let task = w.store.find_task(&spawned).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(
        brief.starts_with("Goal: add `headwork idea <text>`"),
        "{brief}"
    );
    let kinds = moves_of(w, id);
    let tail: Vec<&str> = kinds
        .iter()
        .rev()
        .take(3)
        .rev()
        .map(String::as_str)
        .collect();
    assert!(
        matches!(tail.as_slice(), ["analysis", "unblock", "start" | "relink"]),
        "{kinds:?}"
    );
    spawned
}

/// The kinds of every `backlog-moved` event of item `id`, oldest first.
fn moves_of(w: &World, id: i64) -> Vec<String> {
    let events = w
        .store
        .events(headwork_store::EventFilter {
            task: None,
            limit: 5000,
        })
        .unwrap();
    events
        .into_iter()
        .filter(|event| {
            event.kind == headwork_store::EVENT_BACKLOG_MOVED && event.data["item"] == json!(id)
        })
        .map(|event| event.data["kind"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn assert_one_answers_output(w: &World, id: i64) {
    let outputs = w.store.item_outputs(id).unwrap();
    let answers = outputs
        .current
        .iter()
        .find(|output| output.title == headwork::ops::analysis::ANSWERS_OUTPUT_TITLE)
        .unwrap();
    assert_eq!(answers.kind, "decision", "the answers are a decision");
    assert_eq!(
        answers.body,
        "1. Which project gets it? \u{2014} headwork\n2. Keep the voice text? \u{2014} only the first line",
        "the plan's answers"
    );
    assert_eq!(
        outputs
            .current
            .iter()
            .filter(|output| output.title == headwork::ops::analysis::ANSWERS_OUTPUT_TITLE)
            .count(),
        1,
        "each ask rewrites the one answers output"
    );
}

#[test]
fn analysis_finish_refuses_more_than_five_questions() {
    let mut w = world();
    let (_, analyzer) = w.analyze_plain("Many questions");
    let six: Vec<String> = (1..=6).map(|n| format!("q{n}?")).collect();
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "s", "verdict": "reject", "estimate": "e", "questions": six }),
    );
    assert!(is_error && text.contains("at most 5"), "{text}");
}

#[test]
fn an_analyzer_s_item_block_is_refused_and_an_epic_verdict_needs_children() {
    let mut w = world();
    let (epic, analyzer) = w.spin_up("Epic to weigh");
    let (is_error, text) = w.worker(
        &analyzer,
        "item_block",
        &json!({ "reason": "decision", "note": "my call" }),
    );
    assert!(is_error && text.contains("`analysis_finish`"), "{text}");
    let finish = json!({ "summary": "Two pieces.", "verdict": "epic", "estimate": "S" });
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &finish);
    assert!(is_error && text.contains("`plan_add`"), "{text}");
    let single = json!({ "summary": "One.", "verdict": "single", "estimate": "S" });
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &single);
    assert!(is_error && text.contains("it is an epic"), "{text}");
    for piece in ["First piece", "Second piece"] {
        w.worker_ok(
            &analyzer,
            "plan_add",
            &json!({ "text": piece, "brief": format!("Goal: {piece}\n") }),
        );
    }
    let finished = w.worker_ok(&analyzer, "analysis_finish", &finish);
    assert_eq!(finished["verdict"], json!("epic: 2 children"));
    assert_eq!(finished["status"], json!("in_progress"), "{finished}");
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("the epic is started"),
        "{finished}"
    );
    assert!(!w.store.analysis_blocked(epic).unwrap());
    assert!(w.store.item_analyzed(epic).unwrap());
    assert_eq!(w.status(epic), BacklogStatus::InProgress);
    let open = |w: &World| {
        w.store
            .backlog_items(&headwork_store::BacklogFilter {
                epic: Some(epic),
                ..headwork_store::BacklogFilter::default()
            })
            .unwrap()
            .iter()
            .filter(|child| child.draft.status == BacklogStatus::InProgress && child.task.is_some())
            .count()
    };
    assert_eq!(open(&w), 0, "the runner holds while the analyzer lives");
    close_task(&mut w, &analyzer);
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Tick,
    };
    headwork::ops::spawn::pump(&mut w.store, &env).unwrap();
    assert!(
        open(&w) > 0,
        "the pump after the analyzer's close starts a ready child"
    );
}

#[test]
fn an_analyzer_gets_the_analyzer_rules_section_and_a_plain_explorer_does_not() {
    let mut w = world();
    let (_, analyzer) = w.analyze_plain("Ruled idea");
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    let files = RuleFiles::load(&w.home, &w.config).unwrap();
    let dir = w.dir.path().join("demo");
    let render = |epic, analyzer| {
        files.render(
            Role::Worker,
            &w.config,
            Path::new(EXE),
            Some(&Card {
                task: &task,
                dir: &dir,
                parent: None,
                epic,
                analyzer,
            }),
        )
    };
    for epic in [false, true] {
        let rules = render(epic, true);
        assert!(rules.contains(ANALYZER_HEADING), "{rules}");
        assert!(!rules.contains(EXPLORER_REPORT_HEADING), "{rules}");
        assert!(!rules.contains(EPIC_EXPLORER_HEADING), "{rules}");
        assert!(rules.contains("analysis-unfinished"), "{rules}");
    }
    let plain = render(false, false);
    assert!(!plain.contains(ANALYZER_HEADING), "{plain}");
    assert!(plain.contains(EXPLORER_REPORT_HEADING), "{plain}");
}

#[test]
fn a_re_analysis_brief_carries_the_previous_analysis_and_the_user_s_note() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Second look");
    w.grill(&analyzer, GrillPick::Park);
    w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "First findings.", "verdict": "reject", "estimate": "S",
                 "questions": ["Is it still wanted?"] }),
    );
    let again = w.ok(
        "backlog_analyze",
        &json!({ "ids": [id], "note": "yes, still wanted" }),
    );
    let second = again[0]["spawned"]["task"].as_str().unwrap().to_owned();
    let task = w.store.find_task(&second).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    for part in [
        "## The previous analysis",
        "## Summary\n\nFirst findings.",
        "1. Is it still wanted?",
        "## The user's answers and words\n\n> yes, still wanted\n",
    ] {
        assert!(brief.contains(part), "{part:?} in {brief}");
    }
}

impl World {
    fn session_start(&mut self, task: &str) -> String {
        let identity = self.worker_identity(task);
        let temp = self.dir.path().join("temp");
        let slots = headwork::ops::waiting::FakeSlots::hook_of_claude(false);
        let env = headwork::ops::hook::HookEnv {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            git: &headwork::ops::hook::Git,
            prs: &FakeGit::new(),
            exe: Path::new(EXE),
            temp: &temp,
            slots: &slots,
        };
        let session = identity.session().unwrap().to_owned();
        let input = json!({ "session_id": session, "source": "startup" });
        [
            headwork::ops::hook::HookEvent::SessionStart,
            headwork::ops::hook::HookEvent::SessionRules,
            headwork::ops::hook::HookEvent::SessionContext,
        ]
        .into_iter()
        .filter_map(|event| {
            let reply =
                headwork::ops::hook::run_hook(&mut self.store, &env, event, &session, &input)
                    .unwrap();
            let body: Value = serde_json::from_str(reply.stdout.as_deref()?).unwrap();
            body["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .map(str::to_owned)
        })
        .collect::<Vec<_>>()
        .join("\n")
    }
}

impl World {
    /// The `PostToolUse` hook of an `AskUserQuestion` the analyzer `task` asked: `questions` are `(header, question,
    /// options)`, `answers` map a question to the user's answer.
    fn answered(&mut self, task: &str, questions: &[(&str, &str, &[&str])], answers: &Value) {
        let identity = self.worker_identity(task);
        let temp = self.dir.path().join("temp");
        let slots = headwork::ops::waiting::FakeSlots::hook_of_claude(false);
        let env = headwork::ops::hook::HookEnv {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            git: &headwork::ops::hook::Git,
            prs: &FakeGit::new(),
            exe: Path::new(EXE),
            temp: &temp,
            slots: &slots,
        };
        let session = identity.session().unwrap().to_owned();
        let asked: Vec<Value> = questions
            .iter()
            .map(|(header, question, options)| {
                let options: Vec<Value> = options.iter().map(|label| json!({ "label": label })).collect();
                json!({ "header": header, "question": question, "options": options, "multiSelect": false })
            })
            .collect();
        let input = json!({
            "session_id": session,
            "hook_event_name": "PostToolUse",
            "tool_name": "AskUserQuestion",
            "tool_input": { "questions": asked },
            "tool_response": { "answers": answers },
        });
        let reply = headwork::ops::hook::run_hook(
            &mut self.store,
            &env,
            headwork::ops::hook::HookEvent::PostToolUse,
            &session,
            &input,
        )
        .unwrap();
        assert_eq!(reply.exit, 0, "{reply:?}");
    }

    /// Records the analyzer `task`'s pick as the reading of a proposals round does.
    fn grill(&mut self, task: &str, pick: GrillPick) {
        let task = self.store.find_task(task).unwrap().unwrap();
        self.store
            .record_grill_ask(
                task.id,
                None,
                task.epic.unwrap(),
                &[],
                GoAnswer::Answered(Some(pick)),
            )
            .unwrap();
    }
}

#[test]
fn the_session_start_hook_gives_an_analyzer_its_section_before_and_after_the_split() {
    let mut w = world();
    let (_, analyzer) = w.analyze_plain("Hooked idea");
    let before = w.session_start(&analyzer);
    w.worker_ok(&analyzer, "analysis_split", &json!({}));
    let after = w.session_start(&analyzer);
    for rules in [&before, &after] {
        assert!(rules.contains(ANALYZER_HEADING), "{rules}");
        assert!(!rules.contains(EPIC_EXPLORER_HEADING), "{rules}");
        assert!(!rules.contains(EXPLORER_REPORT_HEADING), "{rules}");
    }
    let epic = w.add_epic("Planned epic");
    let explorer = w
        .store
        .create_task(
            &w.config,
            &new_task("replanner", "explore", TaskShape::Plain),
            Actor::User,
        )
        .unwrap();
    let folder = format!("{}/demo-replanner", w.notes());
    w.store
        .record_worktree(explorer.id, &folder, "replanner", Actor::User)
        .unwrap();
    w.store
        .set_task_epic(explorer.id, epic, Actor::User)
        .unwrap();
    let rules = w.session_start("demo-replanner");
    assert!(rules.contains(EPIC_EXPLORER_HEADING), "{rules}");
    assert!(!rules.contains(ANALYZER_HEADING), "{rules}");
    assert!(!rules.contains(EXPLORER_REPORT_HEADING), "{rules}");
}

#[test]
fn analysis_brief_takes_any_kind_the_item_s_start_spawns_and_refuses_a_bad_one() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Ship the release");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: cut the release\n", "kind": "release" }),
    );
    assert_eq!(
        w.store.backlog_plan(id).unwrap().task_kind.as_deref(),
        Some("release"),
        "a main-only kind outside `[epics] kinds` passes"
    );
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: x\n", "kind": "Not A Kind!" }),
    );
    assert!(is_error && text.contains("is not a task kind"), "{text}");
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: x\nWrites: /n/x.md" }),
    );
    assert!(
        is_error && text.contains("the item's start") && !text.contains("epic runner"),
        "{text}"
    );
}

#[test]
fn analysis_finish_writes_the_plan_file_headwork_named_even_when_a_note_starts_with_writes() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Noted idea" }),
    );
    let id = w.last_item();
    let decoy = format!("{}/decoy.md", w.notes());
    w.ok(
        "backlog_edit",
        &json!({ "id": id, "append": format!("writes: {decoy}") }),
    );
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.grill(&analyzer, GrillPick::Park);
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "reject", "estimate": "S" }),
    );
    let path = format!("{}/ideas/{id}-noted.md", w.home_dir());
    assert_eq!(finished["plan_file"], json!(path));
    assert!(Path::new(&path).is_file());
    assert!(
        !Path::new(&decoy).exists(),
        "the note's path is never written"
    );
}

#[test]
fn backlog_edit_moves_an_item_into_an_epic_and_zero_takes_it_out() {
    let mut w = world();
    let epic = w.add_epic("Holder");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Loose piece" }),
    );
    let item = w.last_item();
    assert_eq!(w.store.backlog_item(item).unwrap().parent, None);
    w.ok("backlog_edit", &json!({ "id": item, "parent": epic }));
    assert_eq!(w.store.backlog_item(item).unwrap().parent, Some(epic));
    w.ok("backlog_edit", &json!({ "id": item, "parent": 0 }));
    assert_eq!(w.store.backlog_item(item).unwrap().parent, None);
    let (is_error, text) = w.tool("backlog_edit", &json!({ "id": item, "parent": item }));
    assert!(is_error, "{text}");
}

#[test]
fn an_explorers_done_stores_its_report_file_as_a_report_output_on_its_item() {
    let mut w = world();
    let notes = w.notes();
    let path = format!("{notes}/look.md");
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "look", "kind": "explore", "brief": format!("# Goal: Look around\nWrites: {path}\n") }),
    );
    let task = w.store.find_task("demo-look").unwrap().unwrap();
    let item = w.store.backlog_items_of_task(task.id).unwrap()[0].id;
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(&path, "# Findings\n\nThe cache is cold.\n").unwrap();
    w.reported("demo-look");
    let (is_error, text) = w.worker("demo-look", "done", &json!({ "summary": "looked" }));
    assert!(!is_error, "{text}");
    let outputs = w.store.item_outputs(item).unwrap();
    let report = outputs.newest(OutputKind::Report).unwrap();
    assert_eq!(
        report.body, "# Findings\n\nThe cache is cold.\n",
        "the body is the file text"
    );
    assert_eq!(
        report.path.as_deref(),
        Some(path.as_str()),
        "the path is the report path"
    );
    assert_eq!(
        report.task.as_deref(),
        Some("demo-look"),
        "attributed to the explorer"
    );
    assert!(
        w.store.output_export_hash(&path).unwrap().is_some(),
        "the export hash is recorded"
    );
}

fn spawn_writer(w: &mut World, slug: &str, kind: &str) -> (String, i64, String) {
    let notes = w.notes();
    let path = format!("{notes}/{slug}.md");
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": slug, "kind": kind, "brief": format!("# Goal: Look around
Writes: {path}
") }),
    );
    let name = format!("demo-{slug}");
    let task = w.store.find_task(&name).unwrap().unwrap();
    let item = w.store.backlog_items_of_task(task.id).unwrap()[0].id;
    std::fs::create_dir_all(&notes).unwrap();
    (path, item, name)
}

fn reports(w: &World, item: i64) -> usize {
    let outputs = w.store.item_outputs(item).unwrap();
    outputs
        .current
        .iter()
        .chain(&outputs.history)
        .filter(|output| output.kind == "report")
        .count()
}

fn stored_a_report(w: &mut World, name: &str) -> bool {
    let task = w.store.find_task(name).unwrap().unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    headwork::ops::outputs::store_exploration_report(&mut w.store, &env, &task)
        .unwrap()
        .is_some()
}

#[test]
fn an_explorers_done_without_a_report_file_or_with_an_empty_one_stores_nothing() {
    let mut w = world();
    let (path, item, name) = spawn_writer(&mut w, "none", "explore");
    w.reported(&name);
    let (is_error, text) = w.worker(&name, "done", &json!({ "summary": "looked" }));
    assert!(!is_error, "a missing file does not fail done: {text}");
    assert_eq!(reports(&w, item), 0, "nothing stored for a missing file");
    let (path2, item2, name2) = spawn_writer(&mut w, "blank", "explore");
    std::fs::write(
        &path2, "  

",
    )
    .unwrap();
    w.reported(&name2);
    let (is_error, text) = w.worker(&name2, "done", &json!({ "summary": "looked" }));
    assert!(!is_error, "an empty file does not fail done: {text}");
    assert_eq!(reports(&w, item2), 0, "nothing stored for an empty file");
    assert!(!Path::new(&path).exists(), "no file was invented");
}

#[test]
fn a_report_that_is_not_utf8_is_a_warning_on_done_and_a_logged_event() {
    let mut w = world();
    let (path, item, name) = spawn_writer(&mut w, "binary", "explore");
    std::fs::write(&path, [0xff_u8, 0xfe, 0xfd]).unwrap();
    w.reported(&name);
    let (is_error, text) = w.worker(&name, "done", &json!({ "summary": "looked" }));
    assert!(!is_error, "done still succeeds: {text}");
    assert!(text.contains("Warning"), "the reply warns: {text}");
    assert_eq!(reports(&w, item), 0, "nothing was stored");
    let task = w.store.find_task(&name).unwrap().unwrap();
    let logged = w
        .store
        .events(headwork_store::EventFilter {
            task: Some(task.id),
            limit: 500,
        })
        .unwrap();
    assert!(
        logged
            .iter()
            .any(|event| event.kind == headwork::ops::outputs::EVENT_REPORT_STORE_FAILED),
        "report-store-failed is logged"
    );
}

#[test]
fn a_non_explore_task_stores_its_writes_file_as_a_report_at_done() {
    let mut w = world();
    let (path, item, name) = spawn_writer(&mut w, "plain", "work");
    std::fs::write(
        &path,
        "# Findings
",
    )
    .unwrap();
    assert!(
        !stored_a_report(&mut w, &name),
        "the exploration report is for explorers"
    );
    w.reported(&name);
    let (is_error, text) = w.worker(&name, "done", &json!({ "summary": "worked" }));
    assert!(!is_error, "{text}");
    assert_eq!(reports(&w, item), 1, "the Writes: file is a report row");
    let outputs = w.store.item_outputs(item).unwrap();
    let report = outputs.newest(OutputKind::Report).unwrap();
    assert_eq!(
        report.path.as_deref(),
        Some(path.as_str()),
        "stored at its path"
    );
    assert_eq!(report.title, "plain", "titled after the file");
}

#[test]
fn a_task_stores_its_file_on_the_item_its_brief_names_in_its_first_line() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Audit the cache" }),
    );
    let item = w.last_item();
    let notes = w.notes();
    let path = format!("{notes}/cache-audit.md");
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "named", "kind": "work", "brief": format!("Backlog #{item}: audit
Writes: {path}
") }),
    );
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(
        &path, "# Audit
",
    )
    .unwrap();
    w.reported("demo-named");
    let (is_error, text) = w.worker("demo-named", "done", &json!({ "summary": "audited" }));
    assert!(!is_error, "{text}");
    assert_eq!(reports(&w, item), 1, "stored on the named item");
}

#[test]
fn an_analyzers_report_file_is_not_stored_as_a_report() {
    let mut w = world();
    let (item, analyzer) = w.analyze_plain("Weigh the idea");
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    let file = headwork_core::guard::grants::brief_writes(&brief)
        .last()
        .map(|path| (*path).to_owned())
        .unwrap();
    std::fs::create_dir_all(Path::new(&file).parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "# Plan

Body.
",
    )
    .unwrap();
    assert_eq!(
        task.kind,
        headwork_core::EXPLORE_KIND,
        "the analyzer explores"
    );
    assert!(
        !stored_a_report(&mut w, &analyzer),
        "an analyzer stores no report"
    );
    assert_eq!(reports(&w, item), 0, "no report row on the item");
}

#[test]
fn a_repeated_store_with_an_unchanged_file_adds_no_row_and_a_changed_one_supersedes() {
    let mut w = world();
    let (path, item, name) = spawn_writer(&mut w, "again", "explore");
    std::fs::write(
        &path, "# One
",
    )
    .unwrap();
    assert!(stored_a_report(&mut w, &name), "the first store adds a row");
    assert_eq!(reports(&w, item), 1, "one row");
    assert!(!stored_a_report(&mut w, &name), "unchanged: nothing");
    assert_eq!(reports(&w, item), 1, "still one row");
    std::fs::write(
        &path, "# Two
",
    )
    .unwrap();
    assert!(stored_a_report(&mut w, &name), "a changed file adds a row");
    let outputs = w.store.item_outputs(item).unwrap();
    assert_eq!(outputs.current.len(), 1, "one current report");
    assert_eq!(
        outputs.current[0].body,
        "# Two
",
        "it holds the new text"
    );
    assert_eq!(outputs.history.len(), 1, "one replaced report");
    assert_eq!(
        outputs.history[0].body,
        "# One
",
        "it holds the old text"
    );
}

#[test]
fn analysis_finish_stores_the_plan_file_as_a_plan_output() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Weigh it" }),
    );
    let id = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.grill(&analyzer, GrillPick::Park);
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "reject", "estimate": "S" }),
    );
    let path = finished["plan_file"].as_str().unwrap().to_owned();
    let outputs = w.store.item_outputs(id).unwrap();
    let plan = outputs.newest(OutputKind::Plan).unwrap();
    assert_eq!(
        plan.body,
        std::fs::read_to_string(&path).unwrap(),
        "the body is the plan file text"
    );
    assert_eq!(plan.path, None, "a home file is not exported");
    assert!(
        plan.body.contains("Small."),
        "the summary is in it: {}",
        plan.body
    );
}

#[test]
fn an_explorers_done_with_no_backlog_item_stores_nothing_and_logs_no_failure() {
    let mut w = world();
    let notes = w.notes();
    let path = format!("{notes}/orphan.md");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(&path, "# Findings\n\nNo item owns this.\n").unwrap();
    let brief = format!("{notes}/orphan-brief.md");
    std::fs::write(&brief, format!("# Goal: Look around\nWrites: {path}\n")).unwrap();
    let mut request = new_task("orphan", "explore", TaskShape::Plain);
    request.brief_path = brief;
    let created = w
        .store
        .create_task(&w.config, &request, Actor::User)
        .unwrap();
    assert!(
        w.store
            .backlog_items_of_task(created.id)
            .unwrap()
            .is_empty(),
        "no item is linked"
    );
    let free = headwork_core::lifecycle::StartFacts {
        main_only_kind_busy: false,
        dependency: headwork_core::lifecycle::Dependency::Merged,
        fable: headwork_core::lifecycle::FableGate::NotNeeded,
        machine: headwork_core::MachineMode::Normal,
        dispatch: headwork_core::DispatchGate::Open,
    };
    w.store
        .transition(created.id, &Trigger::Start(free), Actor::User)
        .unwrap();
    w.reported("demo-orphan");
    let (is_error, text) = w.worker("demo-orphan", "done", &json!({ "summary": "looked" }));
    assert!(!is_error, "done succeeds without an item: {text}");
    let task = w.store.task(created.id).unwrap();
    assert_eq!(task.state, TaskState::Closing, "the task is closing");
    let logged = w
        .store
        .events(headwork_store::EventFilter {
            task: Some(created.id),
            limit: 500,
        })
        .unwrap();
    assert!(
        !logged
            .iter()
            .any(|event| event.kind == headwork::ops::outputs::EVENT_REPORT_STORE_FAILED),
        "no report-store-failed event"
    );
    assert!(
        !logged.iter().any(|event| event.kind == "item-output-added"),
        "no item-output-added event"
    );
    let items = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap();
    for item in items {
        assert_eq!(
            reports(&w, item.id),
            0,
            "item {} has no report output",
            item.id
        );
    }
}

#[test]
fn a_linked_exploration_needs_no_writes_line_and_finishes_with_a_stored_report() {
    let mut w = world();
    let (is_error, text) = w.tool(
        "spawn",
        &json!({ "project": "demo", "slug": "bare", "kind": "explore", "brief": "# Goal: Look around\n" }),
    );
    assert!(
        is_error && text.contains("explore-no-report"),
        "an unlinked exploration needs a Writes: line: {text}"
    );
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Weigh the cache" }),
    );
    let item = w.last_item();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "look", "kind": "explore", "backlog": item, "brief": "# Goal: Look around\n" }),
    );
    let name = "demo-look";
    let start = w.session_start(name);
    assert!(
        start.contains(&format!("backlog item #{item}")) && start.contains("item_show"),
        "the start context names the item: {start}"
    );
    let (is_error, text) = w.worker(
        name,
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": "# Findings\n\nThe cache is cold.\n" }),
    );
    assert!(!is_error, "{text}");
    w.reported(name);
    let (is_error, text) = w.worker(name, "done", &json!({ "summary": "looked" }));
    assert!(!is_error, "{text}");
    let outputs = w.store.item_outputs(item).unwrap();
    let report = outputs.newest(OutputKind::Report).unwrap();
    assert_eq!(report.body, "# Findings\n\nThe cache is cold.\n");
    let path = report.path.clone().unwrap();
    assert!(
        path.starts_with(&format!("{}/reports/", w.home_dir())),
        "exported under the notes folder: {path}"
    );
    assert_eq!(
        std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n"),
        "# Findings\n\nThe cache is cold.\n",
        "the file is the export"
    );
}

#[test]
fn a_ticket_report_of_another_title_gets_its_own_file() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Weigh the cache" }),
    );
    let item = w.last_item();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "look", "kind": "explore", "backlog": item, "brief": "# Goal: Look around\n" }),
    );
    let (is_error, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "report", "title": "First", "body": "# A\n\n## Open questions\n\n1. Why?\n" }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "report", "title": "Second", "body": "# B\n" }),
    );
    assert!(!is_error, "{text}");
    let outputs = w.store.item_outputs(item).unwrap();
    let paths: Vec<_> = outputs
        .current
        .iter()
        .filter(|output| output.kind == "report")
        .map(|output| output.path.clone().unwrap())
        .collect();
    assert_eq!(paths.len(), 2, "both reports are current: {paths:?}");
    assert_ne!(paths[0], paths[1], "other titles, other files");
    let (_, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "note", "title": "Aside", "body": "x" }),
    );
    assert!(text.contains("\"kind\": \"note\""), "{text}");
    let notes = w
        .store
        .item_outputs(item)
        .unwrap()
        .current
        .into_iter()
        .filter(|output| output.kind == "note")
        .count();
    assert_eq!(notes, 1);
}

fn report_paths(w: &World, item: i64) -> Vec<Option<String>> {
    w.store
        .item_outputs(item)
        .unwrap()
        .current
        .iter()
        .filter(|output| output.kind == "report")
        .map(|output| output.path.clone())
        .collect()
}

fn spawn_on_item(w: &mut World, slug: &str, kind: &str, brief: &str) -> i64 {
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": format!("Item {slug}") }),
    );
    let item = w.last_item();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": slug, "kind": kind, "backlog": item, "brief": brief }),
    );
    item
}

#[test]
fn a_non_explorer_report_without_a_path_is_stored_with_none() {
    let mut w = world();
    let item = spawn_on_item(
        &mut w,
        "build",
        "work",
        "# Goal: Build
",
    );
    let (is_error, text) = w.worker(
        "demo-build",
        "item_output_add",
        &json!({ "kind": "report", "title": "Result", "body": "# R
" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(report_paths(&w, item), [None]);
}

#[test]
fn an_explorer_report_defaults_to_its_writes_file_and_writes_it() {
    let mut w = world();
    let notes = w.notes();
    let item = spawn_on_item(
        &mut w,
        "look",
        "explore",
        &format!(
            "Look.
Writes: {notes}/x.md"
        ),
    );
    let (is_error, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": "# F
" }),
    );
    assert!(!is_error, "{text}");
    let expected = format!("{notes}/x.md");
    assert_eq!(report_paths(&w, item), [Some(expected.clone())]);
    assert!(Path::new(&expected).is_file(), "the Writes file is written");
}

#[test]
fn an_explorer_report_never_overwrites_a_plan_held_at_its_writes_file() {
    let mut w = world();
    let notes = w.notes();
    let plan = format!("{notes}/x.md");
    let item = spawn_on_item(
        &mut w,
        "look",
        "explore",
        &format!(
            "Look.
Writes: {plan}"
        ),
    );
    let (is_error, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "plan", "title": "Plan", "body": "# Plan
", "path": plan }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": "# F
" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(
        std::fs::read_to_string(&plan)
            .unwrap()
            .replace("\r\n", "\n"),
        "# Plan\n",
        "the plan file is untouched"
    );
    assert_ne!(report_paths(&w, item), [Some(plan)]);
}

#[test]
fn an_explorer_keeps_an_explicit_report_path_under_notes() {
    let mut w = world();
    let notes = w.notes();
    let item = spawn_on_item(
        &mut w,
        "look",
        "explore",
        &format!(
            "Look.
Writes: {notes}/x.md"
        ),
    );
    let explicit = format!("{notes}/chosen.md");
    let (is_error, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": "# F
", "path": explicit }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(report_paths(&w, item), [Some(explicit.clone())]);
    assert!(Path::new(&explicit).is_file(), "the chosen file is written");
    assert!(
        !Path::new(&format!("{notes}/x.md")).exists(),
        "the Writes file is not"
    );
}

#[test]
fn an_explorer_report_without_a_writable_folder_goes_to_the_home_reports_folder() {
    let mut w = world_with(false);
    let item = spawn_on_item(&mut w, "look", "explore", "# Goal: Look\n");
    let (is_error, text) = w.worker(
        "demo-look",
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": "# F\n" }),
    );
    assert!(!is_error, "{text}");
    let expected = format!(
        "{}/reports/{item}-findings.md",
        w.home.root().display().to_string().replace('\\', "/")
    );
    assert_eq!(report_paths(&w, item), [Some(expected.clone())]);
    assert_eq!(
        std::fs::read_to_string(&expected)
            .unwrap()
            .replace("\r\n", "\n"),
        "# F\n"
    );
    assert!(!w.dir.path().join("notes").exists(), "no notes folder");
}

#[test]
fn an_unlinked_exploration_without_a_writable_folder_gets_a_home_report_path() {
    let mut w = world_with(false);
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "bare", "kind": "explore", "brief": "# Goal: Look around\n" }),
    );
    let task = w.store.find_task("demo/bare").unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    let expected = format!(
        "Writes: {}/reports/demo-bare.md",
        w.home.root().display().to_string().replace('\\', "/")
    );
    assert!(brief.contains(&expected), "{brief}");
}

#[test]
fn an_unlinked_exploration_with_a_writable_folder_still_needs_a_writes_line() {
    let mut w = world();
    let (is_error, text) = w.tool(
        "spawn",
        &json!({ "project": "demo", "slug": "bare", "kind": "explore", "brief": "# Goal: Look around\n" }),
    );
    assert!(is_error && text.contains("explore-no-report"), "{text}");
}

fn small_reject() -> Value {
    json!({ "summary": "Small.", "verdict": "reject", "estimate": "S" })
}

#[test]
fn a_park_at_the_grill_puts_the_analyzed_item_back_in_the_backlog() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Park me");
    w.grill(&analyzer, GrillPick::Park);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(finished["pick"], json!("park"));
    assert_eq!(finished["status"], json!("backlog"));
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("back in the backlog"),
        "{finished}"
    );
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    assert!(w.store.item_analyzed(id).unwrap(), "parked stays analyzed");
    assert_eq!(w.store.backlog_item(id).unwrap().task, None);
    let plan = std::fs::read_to_string(finished["plan_file"].as_str().unwrap()).unwrap();
    assert!(
        plan.contains("## Answers\n\nnone\n\nPick: park\n"),
        "{plan}"
    );
    w.reported(&analyzer);
    let (is_error, text) = w.worker(&analyzer, "done", &json!({ "summary": "analyzed" }));
    assert!(!is_error, "done passes after a park: {text}");
}

#[test]
fn a_drop_at_the_grill_cancels_the_item() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Drop me");
    w.grill(&analyzer, GrillPick::Drop);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(finished["pick"], json!("drop"));
    assert_eq!(finished["status"], json!("cancelled"));
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.status, BacklogStatus::Cancelled);
    assert_eq!(
        item.draft.done_note.as_deref(),
        Some("dropped at the grill")
    );
    assert!(w.store.item_analyzed(id).unwrap());
}

#[test]
fn a_dropped_epic_cancels_its_open_children_in_the_same_transaction() {
    let mut w = world();
    let (epic, analyzer) = w.spin_up("Drop the epic");
    for piece in ["Piece one", "Piece two"] {
        w.worker_ok(
            &analyzer,
            "plan_add",
            &json!({ "text": piece, "brief": format!("Goal: {piece}\n") }),
        );
    }
    let children: Vec<i64> = w
        .store
        .backlog_items(&headwork_store::BacklogFilter {
            epic: Some(epic),
            ..headwork_store::BacklogFilter::default()
        })
        .unwrap()
        .iter()
        .map(|child| child.id)
        .collect();
    assert_eq!(children.len(), 2);
    w.grill(&analyzer, GrillPick::Drop);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(w.status(epic), BacklogStatus::Cancelled);
    for child in children {
        assert_eq!(w.status(child), BacklogStatus::Cancelled, "#{child}");
    }
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("with 2 of its children"),
        "{finished}"
    );
}

/// Ends the task named `name` behind the store's back, as a lost end does: its item stays in progress with no live task.
fn lose_task(w: &World, name: &str) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    let changed = db
        .execute(
            "UPDATE tasks SET state = 'dropped' WHERE project || '-' || slug = ?1",
            [name],
        )
        .unwrap();
    assert_eq!(changed, 1, "{name}");
}

#[test]
fn a_dropped_epic_keeps_the_children_a_live_task_works_on_and_leaves_closed_ones_alone() {
    let mut w = world();
    let (epic, analyzer) = w.spin_up("Drop with live work");
    let child = |w: &mut World, text: &str| {
        w.worker_ok(
            &analyzer,
            "plan_add",
            &json!({ "text": text, "brief": format!("Goal: {text}\n") }),
        );
        w.last_item()
    };
    let waiting = child(&mut w, "Waiting child");
    let done = child(&mut w, "Done child");
    let cancelled = child(&mut w, "Cancelled child");
    let held = child(&mut w, "Held child");
    let orphan = child(&mut w, "Orphan child");
    w.ok("backlog_done", &json!({ "id": done, "note": "by hand" }));
    w.worker_ok(&analyzer, "plan_cancel", &json!({ "id": cancelled }));
    for (id, slug) in [(held, "held"), (orphan, "orphan")] {
        w.ok(
            "spawn",
            &json!({ "project": "demo", "slug": slug, "brief": format!("# Goal: {slug}\n"), "backlog": id }),
        );
    }
    lose_task(&w, "demo-orphan");
    assert_eq!(w.status(orphan), BacklogStatus::InProgress, "no live task");
    w.grill(&analyzer, GrillPick::Drop);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(w.status(epic), BacklogStatus::Cancelled);
    for (id, want) in [
        (waiting, BacklogStatus::Cancelled),
        (orphan, BacklogStatus::Cancelled),
        (done, BacklogStatus::Done),
        (cancelled, BacklogStatus::Cancelled),
        (held, BacklogStatus::InProgress),
    ] {
        assert_eq!(w.status(id), want, "#{id}");
    }
    assert_eq!(
        w.store
            .backlog_item(done)
            .unwrap()
            .draft
            .done_note
            .as_deref(),
        Some("by hand"),
        "a done child keeps its note"
    );
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("with 2 of its children; 1 children a live task works on stay open"),
        "{finished}"
    );
}

#[test]
fn a_recorded_go_with_a_reject_verdict_is_refused() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Not worth it");
    w.grill(&analyzer, GrillPick::Go);
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &small_reject());
    assert!(
        is_error && text.contains("the user picked Go") && text.contains("`single` or `epic`"),
        "{text}"
    );
    assert_eq!(w.status(id), BacklogStatus::InProgress, "nothing moved");
    w.grill(&analyzer, GrillPick::Drop);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(finished["pick"], json!("drop"));
}

#[test]
fn a_plain_question_headed_go_or_offering_park_and_drop_picks_nothing() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Plain questions");
    w.answered(
        &analyzer,
        &[("Go", "Go on?", &["Go (Recommended)", "Park", "Drop"])],
        &json!({ "Go on?": "Park" }),
    );
    let question = format!("What should happen with #{id}?");
    let mut answers = serde_json::Map::new();
    answers.insert(question.clone(), json!("Drop"));
    w.answered(
        &analyzer,
        &[("Approach", question.as_str(), &["Fix", "Park", "Drop"])],
        &Value::Object(answers),
    );
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    assert_eq!(w.store.grill_replies(task.id, id).unwrap().len(), 2);
    assert_eq!(w.store.grill_pick(task.id, id).unwrap(), None);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(
        finished["pick"],
        json!(null),
        "a reject with no pick stays in Review"
    );
    let plan = std::fs::read_to_string(finished["plan_file"].as_str().unwrap()).unwrap();
    assert!(
        plan.contains("1. Go on? \u{2014} Park\n2. What should happen with"),
        "{plan}"
    );
}

#[test]
fn a_task_that_is_not_an_analyzer_records_nothing_for_an_answer() {
    let mut w = world();
    let notes = w.notes();
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "look", "kind": "explore",
                 "brief": format!("Look around.\nWrites: {notes}/look.md") }),
    );
    w.answered(
        "demo-look",
        &[("Next", "What now?", &["Park", "Drop"])],
        &json!({ "What now?": "Park" }),
    );
    let task = w.store.find_task("demo-look").unwrap().unwrap();
    let kinds: Vec<String> = w
        .store
        .events(headwork_store::EventFilter {
            task: Some(task.id),
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    for kind in [
        headwork_store::EVENT_ANALYSIS_ANSWERED,
        headwork_store::EVENT_ANALYSIS_PICKED,
    ] {
        assert!(
            !kinds.iter().any(|logged| logged == kind),
            "{kind} in {kinds:?}"
        );
    }
}

#[test]
fn a_re_analysis_needs_a_new_pick_and_answers_after_the_finish_are_not_recorded() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Look twice");
    w.grill(&analyzer, GrillPick::Park);
    w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    let first = w.store.find_task(&analyzer).unwrap().unwrap();
    w.answered(
        &analyzer,
        &[("Next", "What now?", &["Yes", "No"])],
        &json!({ "What now?": "Yes" }),
    );
    assert!(
        w.store.grill_replies(first.id, id).unwrap().is_empty(),
        "the item left its analysis: a later answer is not recorded"
    );
    let again = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let second = again[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.grill(&second, GrillPick::Drop);
    let finished = w.worker_ok(&second, "analysis_finish", &small_reject());
    assert_eq!(finished["pick"], json!("drop"));
    assert_eq!(w.status(id), BacklogStatus::Cancelled);
}

#[test]
fn a_go_whose_spawn_fails_still_finishes_the_analysis_and_says_so() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Broken plan");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: fix the broken plan\n" }),
    );
    w.store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                plan: headwork_store::ItemPlan {
                    model: Some("no-such-model".to_owned()),
                    ..headwork_store::ItemPlan::default()
                },
                ..headwork_store::BacklogEdit::default()
            },
            Actor::Worker,
        )
        .unwrap();
    let finish = json!({ "summary": "One task.", "verdict": "single", "estimate": "S" });
    let finished = w.worker_ok(&analyzer, "analysis_finish", &finish);
    assert_eq!(finished["pick"], json!("go"), "{finished}");
    assert!(
        finished["spawn_failed"]
            .as_str()
            .is_some_and(|why| why.contains("the planned model")),
        "{finished}"
    );
    assert!(finished.get("spawned").is_none(), "{finished}");
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("its task was not spawned"),
        "{finished}"
    );
    assert_eq!(
        w.status(id).block().map(|block| block.reason),
        Some(BlockReason::TaskLost),
        "the item is not left in progress"
    );
    assert!(
        w.store.backlog_item(id).unwrap().task.is_none(),
        "no task works on it"
    );
    w.reported(&analyzer);
    let (is_error, text) = w.worker(&analyzer, "done", &json!({ "summary": "analyzed" }));
    assert!(!is_error, "the analyzer may close: {text}");
}

fn quote_a_user_only_command(w: &mut World, id: i64) {
    w.store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                plan: headwork_store::ItemPlan {
                    brief: Some(
                        "Goal: fix\n\nThe user runs `scripts/release.sh` later.".to_owned(),
                    ),
                    ..headwork_store::ItemPlan::default()
                },
                ..headwork_store::BacklogEdit::default()
            },
            Actor::Worker,
        )
        .unwrap();
}

fn assert_lost_for_the_user_only_command(w: &World, id: i64) {
    let item = w.store.backlog_item(id).unwrap();
    let block = item.draft.status.block().cloned().unwrap();
    assert_eq!(block.reason, BlockReason::TaskLost, "#{id} is lost");
    assert_eq!(
        block.note.unwrap(),
        format!(
            "#{id}'s brief names `scripts/release.sh`, a user-only command; edit the brief (console backlog_edit) to \
             forbid (\"never run `scripts/release.sh`\") or drop it, then unblock #{id}"
        ),
        "the note says what to fix"
    );
    assert!(item.task.is_none(), "{:?}", item.task);
}

#[test]
fn a_go_refused_for_a_user_only_brief_blocks_the_item_and_an_unblock_puts_it_in_the_backlog() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Quoting go");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: fix the quoting go\n" }),
    );
    quote_a_user_only_command(&mut w, id);
    let finish = json!({ "summary": "One task.", "verdict": "single", "estimate": "S" });
    let finished = w.worker_ok(&analyzer, "analysis_finish", &finish);
    assert!(finished.get("spawn_failed").is_some(), "{finished}");
    assert_lost_for_the_user_only_command(&w, id);
    w.ok("backlog_unblock", &json!({ "id": id }));
    assert_eq!(w.status(id), BacklogStatus::Backlog);
}

#[test]
fn a_start_from_review_refused_for_a_user_only_brief_and_a_retry_of_the_stranded_item_block_it() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Quoting review");
    close_task(&mut w, &analyzer);
    quote_a_user_only_command(&mut w, id);
    let change = w.ok("backlog_unblock", &json!({ "id": id }));
    assert!(change.get("spawn_failed").is_some(), "{change}");
    assert_lost_for_the_user_only_command(&w, id);

    w.ok("backlog_unblock", &json!({ "id": id }));
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    let strand = headwork_store::BacklogMove::new(
        headwork_core::backlog::Target::InProgress,
        headwork_core::backlog::BacklogActor::User,
        Actor::User,
        true,
    )
    .with_via(headwork_core::backlog::MoveVia::Spawn);
    w.store.move_backlog_item(id, &strand).unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let refused = headwork::ops::resume_backlog::retry(&mut w.store, &env, id).unwrap_err();
    assert!(
        format!("{refused:#}").contains("not main-only"),
        "{refused:#}"
    );
    assert_lost_for_the_user_only_command(&w, id);
}

fn strand_after_review(w: &mut World, id: i64) {
    w.ok("backlog_unblock", &json!({ "id": id }));
    w.ok("backlog_unblock", &json!({ "id": id }));
    assert_eq!(
        w.status(id),
        BacklogStatus::Backlog,
        "#{id} is out of its block"
    );
    let start = headwork_store::BacklogMove::new(
        headwork_core::backlog::Target::InProgress,
        headwork_core::backlog::BacklogActor::User,
        Actor::User,
        true,
    )
    .with_via(headwork_core::backlog::MoveVia::Spawn);
    w.store.move_backlog_item(id, &start).unwrap();
}

#[test]
fn a_retry_of_a_stranded_item_refused_for_its_model_leaves_it_in_progress() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Bad model retry");
    close_task(&mut w, &analyzer);
    w.store
        .edit_backlog_item(
            id,
            &headwork_store::BacklogEdit {
                plan: headwork_store::ItemPlan {
                    brief: Some("Goal: fix the model\n".to_owned()),
                    model: Some("no-such-model".to_owned()),
                    ..headwork_store::ItemPlan::default()
                },
                ..headwork_store::BacklogEdit::default()
            },
            Actor::Worker,
        )
        .unwrap();
    strand_after_review(&mut w, id);
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let refused = headwork::ops::resume_backlog::retry(&mut w.store, &env, id).unwrap_err();
    assert!(
        format!("{refused:#}").contains("planned model"),
        "{refused:#}"
    );
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn a_start_of_a_stranded_item_refused_for_a_user_only_brief_blocks_it() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Quoting start");
    close_task(&mut w, &analyzer);
    quote_a_user_only_command(&mut w, id);
    strand_after_review(&mut w, id);
    let (is_error, text) = w.tool("backlog_start", &json!({ "id": id }));
    assert!(is_error && text.contains("not main-only"), "{text}");
    assert_lost_for_the_user_only_command(&w, id);
}

fn spawn_as_user(store: &mut Store, env: &Env<'_>, args: &Value) -> anyhow::Result<String> {
    use headwork_core::{PermissionMode, ProjectName, Slug, TaskRequest};
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let project = ProjectName::new(text("project").unwrap_or_default().to_owned())?;
    let slug = Slug::new(text("slug").unwrap_or_default().to_owned())?;
    let kind = text("kind").unwrap_or("task").to_owned();
    let in_main = env
        .config
        .project(&project)
        .is_some_and(|config| config.is_main_only(&kind));
    let flags = headwork::ops::flags::resolve(
        &kind,
        None,
        None,
        None,
        headwork::ops::flags::merge_facts(env.config, &project),
    )?;
    let incoming = env.home.root().join("incoming");
    std::fs::create_dir_all(&incoming)?;
    let file = incoming.join(format!("{project}-{slug}.md"));
    std::fs::write(&file, text("brief").unwrap_or_default())?;
    let request = headwork::ops::spawn::SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project,
            slug,
            kind,
            model: None,
            effort: None,
            in_main,
            keep: false,
            close: flags.close,
            review: flags.review,
            decision: None,
            merge: flags.merge,
        },
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    headwork::ops::close::reap(store, env)?;
    let result = headwork::ops::backlog::spawn_linked(
        store,
        env,
        &request,
        args.get("backlog").and_then(Value::as_i64),
        headwork_core::backlog::MoveVia::Spawn,
    );
    std::fs::remove_file(&file).ok();
    let spawned = result?;
    Ok(serde_json::to_string_pretty(&json!({
        "task": spawned.task.name.to_string(),
        "queue": spawned.pumped.len(),
    }))?)
}

impl World {
    fn listed_bytes(&mut self, task: &str) -> (usize, usize) {
        let identity = self.worker_identity(task);
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::Worker,
        };
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let reply = Server::new(&mut self.store, env, &self.prs, identity)
            .handle(&message)
            .unwrap();
        let tools = &reply["result"]["tools"];
        (tools.to_string().len(), tools.as_array().unwrap().len())
    }
}

#[test]
fn mcp_tool_list_of_the_planning_roles_stays_within_its_byte_budget() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Visible plan");
    let mut measured = vec![("epic explorer", 21_900, w.listed_bytes(&explorer))];
    let mut w = world();
    let (_, analyzer) = w.analyze_plain("Weigh the idea");
    measured.push(("analyzer", 16_700, w.listed_bytes(&analyzer)));
    let over: Vec<String> = measured
        .iter()
        .filter(|(_, budget, (bytes, _))| bytes > budget)
        .map(|(role, budget, (bytes, tools))| {
            format!("{role}: {bytes} bytes, {tools} tools, budget {budget}")
        })
        .collect();
    assert!(over.is_empty(), "tools/list over its budget: {over:?}");
}

#[test]
fn an_analyzers_go_during_a_dispatch_pause_records_the_go_and_spawns_nothing_until_the_resume() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Paused voice ideas");
    let path = format!("{}/ideas/{id}-paused-voice-ideas.md", w.home_dir());
    std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, "# Paused voice ideas\n\n## What and why\n\nText.\n").unwrap();
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: add `headwork idea <text>`\n" }),
    );
    w.answered(
        &analyzer,
        &[("Project", "Which project gets it?", &["headwork", "me-sim"])],
        &json!({ "Which project gets it?": "headwork" }),
    );
    w.store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({
            "summary": "Voice text arrives already.",
            "verdict": "single",
            "estimate": "M",
            "questions": ["Name the project?"],
        }),
    );
    assert_eq!(finished["pick"], json!("go"));
    assert!(finished.get("spawn_failed").is_none(), "{finished}");
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("dispatch is paused"),
        "{finished}"
    );
    let item = w.store.backlog_item(id).unwrap();
    assert!(item.go_at.is_some(), "the go is recorded");
    let tasks = w.store.board(true).unwrap().tasks;
    assert_eq!(tasks.len(), 1, "only the analyzer exists: {tasks:?}");
    assert_ne!(w.status(id), BacklogStatus::InProgress, "not started");
}

fn single_report() -> Value {
    json!({
        "summary": "Voice text arrives already.",
        "verdict": "single",
        "estimate": "M",
    })
}

fn plan_with_brief(w: &mut World, id: i64, analyzer: &str, slug: &str) -> String {
    let path = format!("{}/ideas/{id}-{slug}.md", w.home_dir());
    std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, "# Voice ideas\n\n## What and why\n\nText.\n").unwrap();
    w.worker_ok(
        analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: add `headwork idea <text>`\n" }),
    );
    path
}

#[test]
fn an_analysis_with_no_ask_starts_a_plain_item_by_default() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Voice ideas");
    let path = plan_with_brief(&mut w, id, &analyzer, "voice-ideas");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_report());
    assert_eq!(finished["pick"], json!("go"));
    assert_eq!(finished["pick_how"], json!("default"));
    assert_started(&w, id, &finished, &analyzer);
    let plan = std::fs::read_to_string(&path).unwrap();
    assert!(plan.contains("Pick: go (default)"), "{plan}");
}

#[test]
fn an_analysis_with_no_ask_starts_an_epic_and_its_children_start_after_the_analyzer_closes() {
    let mut w = world();
    let (epic, analyzer) = w.spin_up("Default epic");
    w.worker_ok(
        &analyzer,
        "plan_add",
        &json!({ "text": "Piece one", "brief": "Goal: piece one\n" }),
    );
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Two pieces.", "verdict": "epic", "estimate": "M" }),
    );
    assert_eq!(finished["pick"], json!("go"));
    assert_eq!(w.status(epic), BacklogStatus::InProgress);
    assert!(!w.store.analysis_blocked(epic).unwrap());
    assert!(
        finished["next"]
            .as_str()
            .unwrap()
            .contains("the epic is started"),
        "{finished}"
    );
}

#[test]
fn an_analysis_under_a_dispatch_pause_only_records_the_default_go() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Paused default");
    plan_with_brief(&mut w, id, &analyzer, "paused-default");
    w.store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_report());
    assert_eq!(finished["pick"], json!("go"));
    assert!(w.store.backlog_item(id).unwrap().go_at.is_some());
    assert_ne!(w.status(id), BacklogStatus::InProgress);
    assert_eq!(w.store.board(true).unwrap().tasks.len(), 1);
}

#[test]
fn a_later_during_the_analysis_parks_the_item_when_it_finishes() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Park by later");
    plan_with_brief(&mut w, id, &analyzer, "park-by-later");
    let later = w.ok("backlog_later", &json!({ "id": id }));
    assert!(
        later
            .to_string()
            .contains("parked when its analysis finishes"),
        "{later}"
    );
    assert_eq!(w.status(id), BacklogStatus::InProgress, "still analyzed");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_report());
    assert_eq!(finished["pick"], json!("park"));
    assert_eq!(finished["pick_how"], json!("requested by the user"));
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    assert!(w.store.item_analyzed(id).unwrap());
}

#[test]
fn analyze_park_parks_the_item_when_it_finishes() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Park by analyze" }),
    );
    let id = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [id], "park": true }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.make_plain(&analyzer);
    plan_with_brief(&mut w, id, &analyzer, "park-by-analyze");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_report());
    assert_eq!(finished["pick"], json!("park"));
    assert_eq!(w.status(id), BacklogStatus::Backlog);
}

#[test]
fn an_analyzer_park_argument_parks_the_item_and_quotes_the_words() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Park by words");
    let path = plan_with_brief(&mut w, id, &analyzer, "park-words");
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "S.", "verdict": "single", "estimate": "M", "park": "  " }),
    );
    assert!(is_error && text.contains("`park`"), "{text}");
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "S.", "verdict": "single", "estimate": "M", "park": "park it till June" }),
    );
    assert_eq!(finished["pick"], json!("park"));
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    let plan = std::fs::read_to_string(&path).unwrap();
    assert!(
        plan.contains("Pick: park (\"park it till June\", the analyzer)"),
        "{plan}"
    );
}

#[test]
fn a_reject_with_no_pick_stays_in_review_and_the_digest_lists_it() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Rejected");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(finished["pick"], json!(null));
    assert!(w.store.analysis_blocked(id).unwrap());
    let item = w.store.backlog_item(id).unwrap();
    let note = if let BacklogStatus::Blocked(block) = &item.draft.status {
        block.note.clone()
    } else {
        None
    };
    assert_eq!(note.as_deref(), Some("analysis ready: reject"));
    let digest = headwork::ops::digest::digest(&w.store, &w.config).unwrap();
    assert!(
        digest
            .lines
            .iter()
            .any(|line| line.contains(&format!("#{id}"))),
        "{:?}",
        digest.lines
    );
}

const PROPOSAL_LABELS: [&str; 3] = ["Accept all and implement (Recommended)", "Park", "Drop"];

fn five_proposals() -> Value {
    let one = |n: u32| {
        json!({
            "problem": format!("Problem {n}."),
            "statement": format!("Statement {n}"),
            "background": format!("Because {n}."),
            "alternatives": [format!("Instead {n}a"), format!("Instead {n}b"), format!("Instead {n}c")],
        })
    };
    json!({ "problem": "Runs go on.", "proposals": [one(1), one(2), one(3), one(4), one(5)] })
}

impl World {
    fn proposals_hook(
        &mut self,
        task: &str,
        event: headwork::ops::hook::HookEvent,
        tool: &str,
        question: &str,
        answer: Option<&str>,
    ) -> headwork::ops::hook::HookReply {
        self.proposals_hook_with(task, event, tool, question, answer, &PROPOSAL_LABELS)
    }

    fn proposals_hook_with(
        &mut self,
        task: &str,
        event: headwork::ops::hook::HookEvent,
        tool: &str,
        question: &str,
        answer: Option<&str>,
        labels: &[&str],
    ) -> headwork::ops::hook::HookReply {
        self.proposals_call(task, event, tool, &[(question, answer)], labels)
    }

    fn proposals_call(
        &mut self,
        task: &str,
        event: headwork::ops::hook::HookEvent,
        tool: &str,
        asked: &[(&str, Option<&str>)],
        labels: &[&str],
    ) -> headwork::ops::hook::HookReply {
        let identity = self.worker_identity(task);
        let temp = self.dir.path().join("temp");
        let slots = headwork::ops::waiting::FakeSlots::hook_of_claude(false);
        let env = headwork::ops::hook::HookEnv {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            git: &headwork::ops::hook::Git,
            prs: &FakeGit::new(),
            exe: Path::new(EXE),
            temp: &temp,
            slots: &slots,
        };
        let session = identity.session().unwrap().to_owned();
        let options: Vec<Value> = labels
            .iter()
            .map(|label| json!({ "label": label }))
            .collect();
        let questions: Vec<Value> = asked
            .iter()
            .map(|(question, _)| {
                json!({ "header": "Proposals", "question": question, "options": options, "multiSelect": false })
            })
            .collect();
        let mut input = json!({
            "session_id": session,
            "hook_event_name": "PostToolUse",
            "tool_name": tool,
            "tool_input": { "questions": questions },
        });
        let answers: serde_json::Map<String, Value> = asked
            .iter()
            .filter_map(|(question, answer)| {
                answer.map(|answer| ((*question).to_owned(), json!(answer)))
            })
            .collect();
        if !answers.is_empty() {
            input["tool_response"] = json!({ "answers": answers });
        }
        headwork::ops::hook::run_hook(&mut self.store, &env, event, &session, &input).unwrap()
    }

    fn push(&mut self, task: &str) {
        self.proposals_hook(
            task,
            headwork::ops::hook::HookEvent::PostToolUse,
            "PushNotification",
            "Proposals",
            None,
        );
    }

    fn ask_questions(&mut self, task: &str, texts: &[&str]) -> headwork::ops::hook::HookReply {
        let asked: Vec<(&str, Option<&str>)> = texts.iter().map(|text| (*text, None)).collect();
        self.proposals_call(
            task,
            headwork::ops::hook::HookEvent::PreToolUse,
            "AskUserQuestion",
            &asked,
            &PROPOSAL_LABELS,
        )
    }

    fn put_round(&mut self, task: &str, args: &Value) -> Value {
        let round = self.worker_ok(task, "proposals", args);
        let question = round["ask_question"].as_str().unwrap().to_owned();
        self.proposals_hook(
            task,
            headwork::ops::hook::HookEvent::PostToolUse,
            "PushNotification",
            &question,
            None,
        );
        let asked = self.proposals_hook(
            task,
            headwork::ops::hook::HookEvent::PreToolUse,
            "AskUserQuestion",
            &question,
            None,
        );
        assert_eq!(asked.exit, 0, "a stored round may be asked: {asked:?}");
        round
    }

    fn reply(&mut self, task: &str, round: &Value, answer: &str) {
        let question = round["ask_question"].as_str().unwrap().to_owned();
        let reply = self.proposals_hook(
            task,
            headwork::ops::hook::HookEvent::PostToolUse,
            "AskUserQuestion",
            &question,
            Some(answer),
        );
        assert_eq!(reply.exit, 0, "{reply:?}");
    }

    fn proposals_output(&self, id: i64) -> String {
        let outputs = self.store.item_outputs(id).unwrap();
        let found = outputs
            .current
            .iter()
            .filter(|output| output.title == "Proposals")
            .collect::<Vec<_>>();
        assert_eq!(found.len(), 1, "one Proposals output");
        assert_eq!(found[0].kind, "decision", "a decision output");
        found[0].body.clone()
    }
}

#[test]
fn the_proposals_tool_stores_a_round_and_refuses_a_second_before_the_reply() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Several choices");
    assert!(w.tool_names(&analyzer).contains(&"proposals".to_owned()));
    let (is_error, text) = w.worker(
        &analyzer,
        "proposals",
        &json!({ "problem": "Runs go on.", "proposals": [{ "problem": "Broken.", "statement": "Only one", "background": "Why." }] }),
    );
    assert!(
        is_error && text.contains("variants of the whole approach"),
        "{text}"
    );
    let (is_error, text) = w.worker(
        &analyzer,
        "proposals",
        &json!({ "problem": "Runs go on.", "proposals": [
            { "problem": "Broken.", "statement": "A", "background": "Why." },
            { "problem": "Broken.", "statement": "B", "background": " " },
        ] }),
    );
    assert!(is_error && text.contains("background"), "{text}");
    let denied = w.proposals_hook(
        &analyzer,
        headwork::ops::hook::HookEvent::PreToolUse,
        "AskUserQuestion",
        "Q?",
        None,
    );
    assert_eq!(denied.exit, 2, "no stored round, no Proposals ask");
    let round = w.put_round(&analyzer, &five_proposals());
    let old = w.proposals_hook_with(
        &analyzer,
        headwork::ops::hook::HookEvent::PreToolUse,
        "AskUserQuestion",
        round["ask_question"].as_str().unwrap(),
        None,
        &["Accept all (Recommended)", "Implement"],
    );
    assert_eq!(old.exit, 2, "the old two options are refused: {old:?}");
    assert!(format!("{old:?}").contains("proposals-options"), "{old:?}");
    assert_eq!(round["round"], json!(1));
    assert_eq!(round["open"], json!(5));
    assert_eq!(round["header"], json!("Proposals"));
    assert_eq!(round["ask_options"], json!(PROPOSAL_LABELS));
    assert!(
        round["ask_question"].as_str().unwrap().contains("5 open"),
        "{round}"
    );
    let file = std::fs::read_to_string(round["path"].as_str().unwrap()).unwrap();
    assert!(
        file.contains("<details>") && file.contains("Instead 3b"),
        "{file}"
    );
    assert!(
        round["path"].as_str().unwrap().ends_with("-r1.md"),
        "{round}"
    );
    assert!(w.proposals_output(id).contains("Statement 5"));
    let digest = format!(
        "{:?}",
        headwork::ops::digest::digest(&w.store, &w.config).unwrap()
    );
    assert!(
        digest.contains("Proposals round 1. The problem: Runs go on."),
        "the open ask shows its first line: {digest}"
    );
    let (is_error, text) = w.worker(&analyzer, "proposals", &five_proposals());
    assert!(
        is_error
            && text.contains("round 1 is still unanswered")
            && text.contains(round["report"].as_str().unwrap())
            && text.contains(round["ask_question"].as_str().unwrap()),
        "the refusal gives the waiting round back: {text}"
    );
    let (is_error, text) = w.worker(
        &analyzer,
        "item_output_add",
        &json!({ "kind": "decision", "title": "Proposals", "body": "mine" }),
    );
    assert!(
        is_error && text.contains("proposals flow's own output"),
        "{text}"
    );
}

#[test]
fn a_call_from_an_older_tool_description_is_told_what_to_add() {
    let mut w = world();
    let (_, analyzer) = w.analyze_plain("Old description");
    let one =
        json!({ "statement": "Only one", "background": "Why.", "alternatives": ["a", "b", "c"] });
    for (args, expected) in [
        (json!({ "proposals": [one] }), "a top-level `problem`"),
        (
            json!({ "problem": "Runs go on.", "proposals": [one] }),
            "proposal 1: give its `problem`",
        ),
    ] {
        let (is_error, text) = w.worker(&analyzer, "proposals", &args);
        assert!(
            is_error && text.contains(expected) && text.contains("what happens today"),
            "{text}"
        );
    }
}

fn long_proposals() -> Value {
    let proposals: Vec<Value> = (1..=10)
        .map(|n| {
            let alternatives: Vec<String> = ["One", "Two", "Three"]
                .iter()
                .map(|way| format!("{way} {n}: {}", "trade-off ".repeat(40)))
                .collect();
            json!({
                "problem": format!("Problem {n}."),
                "statement": format!("Statement {n}: {}", "detail ".repeat(100)),
                "background": format!("Why {n}: {}", "reason ".repeat(100)),
                "alternatives": alternatives,
            })
        })
        .collect();
    json!({ "problem": "Runs go on.", "proposals": proposals })
}

#[test]
fn a_long_round_is_one_report_and_one_short_question() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Many long choices");
    let round = w.worker_ok(&analyzer, "proposals", &long_proposals());
    let report = round["report"].as_str().unwrap();
    let asked = long_proposals();
    for proposal in asked["proposals"].as_array().unwrap() {
        for text in [&proposal["statement"], &proposal["background"]]
            .into_iter()
            .chain(proposal["alternatives"].as_array().unwrap())
        {
            assert!(report.contains(text.as_str().unwrap().trim()), "{report}");
        }
    }
    assert!(!report.contains("<details>"), "{report}");
    let question = round["ask_question"].as_str().unwrap();
    assert!(question.encode_utf16().count() < 600, "{question}");
    w.push(&analyzer);
    for wrong in [
        &["1. Statement 1\n2. Statement 2"][..],
        &[question, question],
    ] {
        let refused = w.ask_questions(&analyzer, wrong);
        assert_eq!(refused.exit, 2, "{refused:?}");
        assert!(
            format!("{refused:?}").contains("Round 1: 10 open."),
            "the refusal quotes the right question: {refused:?}"
        );
    }
    let session = w.worker_identity(&analyzer).session().unwrap().to_owned();
    w.store
        .set_session_surface(&session, "1:surface", Actor::Hook)
        .unwrap();
    let allowed = w.ask_questions(&analyzer, &[question]);
    assert_eq!(allowed.exit, 0, "{allowed:?}");
    let (_, state) = headwork::ops::sidebar::state_of(&w.store, &session)
        .unwrap()
        .unwrap();
    assert_eq!(
        state.status,
        headwork_adapters::host::SidebarStatus::Pending
    );
    assert!(
        state.message.contains("Proposals round 1."),
        "{}",
        state.message
    );
    w.proposals_hook(
        &analyzer,
        headwork::ops::hook::HookEvent::PostToolUse,
        "AskUserQuestion",
        "1. Statement 1\n2. Statement 2",
        Some(PROPOSAL_LABELS[0]),
    );
    assert!(
        !w.proposals_output(id).contains("Reply:"),
        "an answer to another question records nothing"
    );
    w.reply(&analyzer, &round, "7b");
    let body = w.proposals_output(id);
    assert!(body.contains("took B"), "{body}");
    assert!(body.contains("3 open."), "{body}");
}

#[test]
fn a_round_of_one_proposal_is_parked_and_takes_no_more_asks() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Park it");
    let one = json!({ "problem": "Runs go on.", "proposals": [
        { "problem": "Broken.", "statement": "Only one", "background": "Why.", "alternatives": ["a", "b", "c"] },
    ] });
    let round = w.put_round(&analyzer, &one);
    assert_eq!(round["open"], json!(1));
    w.reply(&analyzer, &round, "Park");
    assert!(
        w.proposals_output(id)
            .contains("Read \"Park\": nothing decided. 1 open."),
        "the round is settled as parked"
    );
    w.push(&analyzer);
    let asked = w.ask_questions(&analyzer, &[round["ask_question"].as_str().unwrap()]);
    assert!(
        format!("{asked:?}").contains("no proposals round waits"),
        "a parked round takes no more asks: {asked:?}"
    );
}

#[test]
fn replies_are_read_by_the_hook_and_the_next_round_carries_the_open_ones() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Terse replies");
    let round = w.put_round(&analyzer, &five_proposals());
    w.reply(&analyzer, &round, "3b");
    let body = w.proposals_output(id);
    assert!(
        body.contains("Read \"3b\": 1-2 accepted, 3 takes B, 4-5 unread. 2 open."),
        "{body}"
    );
    assert!(
        body.contains("1. Statement 1 \u{2014} accepted")
            && body.contains("3. Statement 3 \u{2014} took B: Instead 3b"),
        "{body}"
    );
    let next = w.put_round(
        &analyzer,
        &json!({ "problem": "Runs go on.", "proposals": [{ "problem": "Broken.", "statement": "Statement 6", "background": "New." }] }),
    );
    assert_eq!(next["round"], json!(2));
    assert_eq!(next["open"], json!(3), "4, 5 and the new one");
    let report = next["report"].as_str().unwrap();
    for numbered in [
        "4. Problem: Problem 4.",
        "5. Problem: Problem 5.",
        "6. Problem: Broken.",
        "**Proposal: Statement 6**",
    ] {
        assert!(
            report.contains(numbered),
            "numbers kept, new ones after: {report}"
        );
    }
    let question = next["ask_question"].as_str().unwrap();
    assert!(
        question.starts_with("Proposals round 2.") && question.contains("\nRead \"3b\""),
        "the problem, then the read-as line: {question}"
    );
    w.reply(&analyzer, &next, "accept up to 6");
    let body = w.proposals_output(id);
    assert!(body.contains("5. Statement 5 \u{2014} accepted"), "{body}");
    let third = w.put_round(
        &analyzer,
        &json!({ "problem": "Runs go on.", "proposals": [
        { "problem": "Broken.", "statement": "Statement 7", "background": "New." },
        { "problem": "Broken.", "statement": "Statement 8", "background": "New." },
    ], "keep_open": false }),
    );
    assert_eq!(
        third["open"],
        json!(2),
        "keep_open false drops what was open"
    );
    w.reply(
        &analyzer,
        &third,
        "hmm, I need to think about the colour of it",
    );
    let body = w.proposals_output(id);
    assert!(body.contains("Not read"), "{body}");
    let fourth = w.worker_ok(
        &analyzer,
        "proposals",
        &json!({ "problem": "Runs go on.", "proposals": [] }),
    );
    assert_eq!(
        fourth["open"],
        json!(2),
        "an unread reply decides nothing: both stay open"
    );
}

#[test]
fn analysis_finish_waits_for_open_proposals_until_implement_or_a_park() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Open proposals");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do it\n" }),
    );
    let finish = json!({ "summary": "Small.", "verdict": "single", "estimate": "S" });
    let round = w.put_round(&analyzer, &five_proposals());
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &finish);
    assert!(
        is_error && text.contains("proposals 1, 2, 3, 4, 5 are still open"),
        "{text}"
    );
    w.reply(&analyzer, &round, "3b");
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &finish);
    assert!(
        is_error && text.contains("proposals 4, 5 are still open"),
        "{text}"
    );
    let next = w.put_round(
        &analyzer,
        &json!({ "problem": "Runs go on.", "proposals": [] }),
    );
    w.reply(&analyzer, &next, "Accept all and implement (Recommended)");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &finish);
    assert_eq!(finished["pick"], json!("go"));
    let plan = std::fs::read_to_string(finished["plan_file"].as_str().unwrap()).unwrap();
    assert!(
        plan.contains(
            "## Answers\n\n1. Statement 1 \u{2014} accepted\n\tA: Instead 1a  \n\tB: Instead 1b  \n\tC: Instead 1c  \n\
             2. Statement 2 \u{2014} accepted\n"
        ),
        "{plan}"
    );
    let outputs = w.store.item_outputs(id).unwrap();
    let plan_output = outputs
        .current
        .iter()
        .find(|output| output.kind == "plan")
        .unwrap();
    let decisions = plan_output.meta["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 5, "{}", plan_output.meta);
    let spawned = finished["spawned"]["task"].as_str().unwrap();
    let task = w.store.find_task(spawned).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(
        brief.contains("## Decisions")
            && brief.contains("3. Statement 3 \u{2014} took B: Instead 3b"),
        "{brief}"
    );
}

#[test]
fn an_accepted_round_lets_an_analyzer_file_without_a_pick_before_and_after_analysis_finish() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Accepted follow-ups");
    let item = |text: &str| json!({ "project": "demo", "text": text });
    let (is_error, text) = w.worker(&analyzer, "backlog_add", &item("Early."));
    assert!(
        is_error && text.contains("backlog-unasked"),
        "no round: {text}"
    );
    let round = w.put_round(&analyzer, &five_proposals());
    let (is_error, text) = w.worker(&analyzer, "backlog_add", &item("Open."));
    assert!(
        is_error && text.contains("backlog-unasked"),
        "unanswered: {text}"
    );
    w.reply(&analyzer, &round, "3b");
    let (is_error, text) = w.worker(&analyzer, "backlog_add", &item("Partly."));
    assert!(
        is_error && text.contains("backlog-unasked"),
        "still open: {text}"
    );
    let next = w.put_round(
        &analyzer,
        &json!({ "problem": "Runs go on.", "proposals": [] }),
    );
    w.reply(&analyzer, &next, "Accept all and implement (Recommended)");
    w.worker_ok(
        &analyzer,
        "backlog_add",
        &json!({ "project": "demo", "text": "Group.", "epic": true }),
    );
    let epic = w.last_item();
    let (is_error, text) = w.worker(
        &analyzer,
        "backlog_add",
        &json!({ "project": "demo", "text": "Group two.", "epic": true }),
    );
    assert!(is_error && text.contains("one epic"), "{text}");
    w.worker_ok(
        &analyzer,
        "backlog_add",
        &json!({ "project": "beta", "text": "Before finish.", "parent": epic, "after": [id] }),
    );
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do it\n" }),
    );
    w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "single", "estimate": "S" }),
    );
    w.worker_ok(
        &analyzer,
        "backlog_add",
        &json!({ "project": "demo", "text": "After finish.", "after": [id] }),
    );
    let filed = w.last_item();
    assert_eq!(w.store.backlog_item(filed).unwrap().deps, [id]);
}

#[test]
fn a_typed_park_on_an_analyzer_is_the_users_pick_and_open_questions_pass_on() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Park by typing");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do it\n" }),
    );
    let round = w.put_round(&analyzer, &five_proposals());
    w.reply(&analyzer, &round, "Park");
    assert_eq!(
        w.store
            .grill_pick(w.store.find_task(&analyzer).unwrap().unwrap().id, id)
            .unwrap(),
        Some(GrillPick::Park)
    );
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "single", "estimate": "S" }),
    );
    assert_eq!(finished["pick"], json!("park"));
    assert_eq!(w.status(id), BacklogStatus::Backlog);

    let (id, analyzer) = w.analyze_plain("Drop by pick");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do it\n" }),
    );
    let round = w.put_round(&analyzer, &five_proposals());
    w.reply(&analyzer, &round, "Drop");
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "single", "estimate": "S" }),
    );
    assert_eq!(finished["pick"], json!("drop"));
    assert_eq!(w.status(id), BacklogStatus::Cancelled);

    let (id, analyzer) = w.analyze_plain("Pass them on");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do it\n" }),
    );
    let round = w.put_round(&analyzer, &five_proposals());
    w.reply(&analyzer, &round, "accept up to 3");
    let questions: Vec<String> = [3, 4, 5]
        .iter()
        .map(|n| format!("Proposal {n}: still open"))
        .collect();
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "Small.", "verdict": "single", "estimate": "S", "questions": questions }),
    );
    assert_eq!(finished["pick"], json!("go"));
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn a_re_analysis_after_a_title_edit_reuses_the_plan_file_and_a_prefix_is_not_another_item() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Reuse the file", "title": "Old topic words" }),
    );
    let id = w.last_item();
    let ideas = format!("{}/ideas", w.home_dir());
    std::fs::create_dir_all(&ideas).unwrap();
    let old = format!("{ideas}/{id}-old-topic-words.md");
    std::fs::write(&old, "# Old\n").unwrap();
    let other = format!("{ideas}/{id}0-lookalike.md");
    std::fs::write(&other, "# Other item\n").unwrap();
    w.ok(
        "backlog_edit",
        &json!({ "id": id, "title": "Completely different title" }),
    );
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    assert_eq!(started[0]["spawned"]["plan"], json!(old), "{started}");
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    let brief = std::fs::read_to_string(&task.brief_path).unwrap();
    assert!(brief.contains(&format!("Writes: {old}")), "{brief}");
}

#[test]
fn analysis_finish_with_a_title_names_the_topic_before_the_task_spawns_and_refuses_a_long_one() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Voice ideas");
    plan_with_brief(&mut w, id, &analyzer, "voice-ideas");
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "S.", "verdict": "single", "estimate": "M", "title": "x".repeat(71) }),
    );
    assert!(is_error, "{text}");
    assert_eq!(w.store.backlog_item(id).unwrap().title, "Voice ideas");
    let mut report = single_report();
    report["title"] = json!("Voice capture for ideas");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &report);
    assert_eq!(
        w.store.backlog_item(id).unwrap().title,
        "Voice capture for ideas"
    );
    let spawned = assert_started(&w, id, &finished, &analyzer);
    assert_eq!(spawned, format!("demo-i{id}-voice-capture-ideas"));
}

#[test]
fn an_analysis_of_a_headwork_item_without_a_number_is_refused_until_the_line_is_in_the_brief() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "headwork", "text": "A new feature" }),
    );
    let id = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [id] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.make_plain(&analyzer);
    plan_with_brief(&mut w, id, &analyzer, "a-new-feature");
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &single_report());
    assert!(is_error, "refused: {text}");
    assert!(text.contains("no `Number:` line"), "{text}");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: a feature
Number: untouched_pct from 40% to 60%
" }),
    );
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_report());
    assert_eq!(finished["verdict"], json!("single"), "{finished}");
}

#[test]
fn an_analysis_of_a_headwork_epic_needs_a_number_on_every_child() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "headwork", "text": "A big feature", "epic": true, "section": "Plans" }),
    );
    let epic = w.last_item();
    let started = w.ok("backlog_analyze", &json!({ "ids": [epic] }));
    let analyzer = started[0]["spawned"]["task"].as_str().unwrap().to_owned();
    w.make_plain(&analyzer);
    w.worker_ok(
        &analyzer,
        "plan_add",
        &json!({ "text": "Piece one", "brief": "Goal: piece one
" }),
    );
    let report = json!({ "summary": "One piece.", "verdict": "epic", "estimate": "M" });
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &report);
    assert!(is_error, "refused: {text}");
    assert!(text.contains("carries no number"), "{text}");
}

fn accepted_reject(w: &mut World, analyzer: &str) {
    let round = w.put_round(analyzer, &five_proposals());
    w.reply(analyzer, &round, "Accept all and implement (Recommended)");
}

#[test]
fn a_reject_after_accepted_proposals_ends_the_item_done_and_frees_its_dependent() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Nothing to build");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Waits" }),
    );
    let waiter = w.last_item();
    w.store
        .add_backlog_dependency(waiter, id, Actor::Hook, None)
        .unwrap();
    assert_eq!(
        w.status(waiter).block().map(|block| block.reason),
        Some(BlockReason::Depends),
        "the dependent waits before the finish"
    );
    accepted_reject(&mut w, &analyzer);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(finished["pick"], json!(null));
    assert_eq!(w.status(id), BacklogStatus::Done);
    assert_eq!(
        w.status(waiter).block(),
        None,
        "the dependent no longer waits"
    );
}

#[test]
fn follow_ups_of_an_accepted_analysis_land_on_the_named_items() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Nothing to build");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Sibling" }),
    );
    let sibling = w.last_item();
    accepted_reject(&mut w, &analyzer);
    let mut args = small_reject();
    args["follow_ups"] = json!([{ "item": id, "note": "x" }]);
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &args);
    assert!(is_error && text.contains("another item"), "{text}");
    args["follow_ups"] = json!([{ "item": sibling, "note": "Re-scope to a clip in motion." }]);
    w.worker_ok(&analyzer, "analysis_finish", &args);
    assert_eq!(w.status(id), BacklogStatus::Done);
    let outputs = w.store.item_outputs(sibling).unwrap();
    let found = outputs
        .current
        .iter()
        .find(|output| {
            output
                .title
                .starts_with("Follow-up from an accepted analysis")
        })
        .unwrap();
    assert!(
        found.body.contains("Re-scope to a clip in motion."),
        "{}",
        found.body
    );
}

#[test]
fn follow_ups_without_an_accepted_round_are_refused() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Nothing to build");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Sibling" }),
    );
    let sibling = w.last_item();
    let mut args = small_reject();
    args["follow_ups"] = json!([{ "item": sibling, "note": "Drop it." }]);
    let (is_error, text) = w.worker(&analyzer, "analysis_finish", &args);
    assert!(is_error && text.contains("accepted"), "{text}");
    assert!(w.store.analysis_blocked(id).is_ok());
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn an_accepted_round_closes_only_a_plain_reject() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Parked");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do it
" }),
    );
    accepted_reject(&mut w, &analyzer);
    let mut parked = small_reject();
    parked["park"] = json!("park it");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &parked);
    assert_eq!(finished["pick"], json!("park"));
    assert_eq!(w.status(id), BacklogStatus::Backlog);

    let (id, analyzer) = w.analyze_plain("Single");
    w.worker_ok(
        &analyzer,
        "analysis_brief",
        &json!({ "brief": "Goal: do it
" }),
    );
    accepted_reject(&mut w, &analyzer);
    let single = json!({ "summary": "Small.", "verdict": "single", "estimate": "S" });
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single);
    assert_eq!(finished["pick"], json!("go"));
    assert_ne!(w.status(id), BacklogStatus::Done);
}

#[test]
fn a_planning_explorer_stores_outputs_on_its_epic_and_its_children() {
    let mut w = world();
    let (epic, explorer) = w.spin_up("Plan the outputs");
    let identity = w.worker_identity(&explorer);
    let (is_error, text) = w.call(
        identity,
        Actor::Worker,
        "plan_add",
        &json!({ "text": "First part", "brief": "Goal: do it." }),
    );
    assert!(!is_error, "{text}");
    let child = w.last_item();
    for id in [epic, child] {
        let identity = w.worker_identity(&explorer);
        let (is_error, text) = w.call(
            identity,
            Actor::Worker,
            "item_output_add",
            &json!({ "id": id, "kind": "note", "title": "N", "body": "x" }),
        );
        assert!(!is_error, "#{id}: {text}");
        assert_eq!(w.store.item_outputs(id).unwrap().current.len(), 1);
    }
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Somebody else's" }),
    );
    let other = w.last_item();
    let identity = w.worker_identity(&explorer);
    let (is_error, text) = w.call(
        identity,
        Actor::Worker,
        "item_output_add",
        &json!({ "id": other, "kind": "note", "title": "N", "body": "x" }),
    );
    assert!(
        is_error && text.contains(&format!("you may add to #{epic}, #{child}")),
        "{text}"
    );
}

fn every_output(w: &World, item: i64) -> usize {
    let outputs = w.store.item_outputs(item).unwrap();
    outputs.current.len() + outputs.history.len()
}

fn file_text(path: &str) -> String {
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// An `explore` task on a child of an epic whose brief grants the epic's plan file, which holds `# Plan` and is stored on
/// the epic as `stored`, when given.
fn explorer_of_a_child(w: &mut World, stored: Option<OutputKind>) -> (i64, i64, String) {
    let epic = w.add_epic("Measured plan");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Measure it" }),
    );
    let child = w.last_item();
    w.ok("backlog_edit", &json!({ "id": child, "parent": epic }));
    let held = w.store.backlog_item(epic).unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    let plan = headwork::ops::epic::epic_plan_file(&env, &held);
    std::fs::create_dir_all(Path::new(&plan).parent().unwrap()).unwrap();
    if let Some(kind) = stored {
        headwork::ops::outputs::add(
            &mut w.store,
            &env,
            &headwork::ops::outputs::OutputRequest {
                item_id: epic,
                task_id: None,
                kind,
                title: "The plan",
                body: Some("# Plan\n"),
                path: Some(&plan),
                url: None,
                meta: Some(&json!({ "summary": "Small." })),
                created_by: "user",
                replaces: headwork_store::Replaces::ByKind,
            },
        )
        .unwrap();
    } else {
        std::fs::write(&plan, "# Plan\n").unwrap();
    }
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "measure", "kind": "explore", "backlog": child,
                 "brief": format!("# Goal: Measure\nWrites: {plan}\n") }),
    );
    (epic, child, plan)
}

fn child_report(w: &mut World, body: &str) -> Value {
    w.worker_ok(
        "demo-measure",
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": body }),
    )
}

fn finish_child(w: &mut World) {
    w.reported("demo-measure");
    let (is_error, text) = w.worker("demo-measure", "done", &json!({ "summary": "measured" }));
    assert!(!is_error, "{text}");
    assert!(!text.contains("Warning"), "{text}");
}

#[test]
fn an_epic_childs_report_goes_to_its_own_file_and_leaves_the_plan_alone() {
    for stored in [Some(OutputKind::Plan), Some(OutputKind::Report), None] {
        let mut w = world();
        let (epic, child, plan) = explorer_of_a_child(&mut w, stored);
        let held = every_output(&w, epic);
        let added = child_report(&mut w, "# Findings\n");
        assert_eq!(file_text(&plan), "# Plan\n", "{stored:?}");
        let path = added["output"]["path"].as_str().unwrap();
        assert!(
            path.starts_with(&format!("{}/reports/", w.home_dir())),
            "{stored:?}: {path}"
        );
        assert_eq!(every_output(&w, epic), held, "{stored:?}");
        assert_eq!(every_output(&w, child), 1, "{stored:?}");
    }
}

#[test]
fn an_epic_childs_done_with_an_unedited_plan_stores_nothing() {
    for stored in [OutputKind::Plan, OutputKind::Report] {
        let mut w = world();
        let (epic, child, _) = explorer_of_a_child(&mut w, Some(stored));
        child_report(&mut w, "# Findings\n");
        let before = (every_output(&w, epic), every_output(&w, child));
        finish_child(&mut w);
        assert_eq!(
            (every_output(&w, epic), every_output(&w, child)),
            before,
            "{stored}"
        );
        let report = w.store.item_outputs(child).unwrap().current;
        assert_eq!(report[0].body, "# Findings\n", "{stored}");
    }
}

#[test]
fn an_epic_childs_edit_of_the_plan_is_a_new_version_on_the_epic() {
    for stored in [Some(OutputKind::Plan), Some(OutputKind::Report), None] {
        let mut w = world();
        let (epic, child, plan) = explorer_of_a_child(&mut w, stored);
        child_report(&mut w, "# Findings\n");
        std::fs::write(&plan, "# Plan, again\n").unwrap();
        finish_child(&mut w);
        let outputs = w.store.item_outputs(epic).unwrap();
        assert_eq!(outputs.current.len(), 1, "{stored:?}");
        let now = &outputs.current[0];
        assert_eq!(now.body, "# Plan, again\n", "{stored:?}");
        assert_eq!(now.kind, stored.unwrap_or(OutputKind::Plan).as_str());
        let title = stored.map_or("Analysis plan", |_| "The plan");
        assert_eq!(now.title, title, "{stored:?}");
        assert_eq!(outputs.history.len(), usize::from(stored.is_some()));
        if stored.is_some() {
            assert_eq!(now.meta["summary"], json!("Small."), "{stored:?}");
        }
        let report = w.store.item_outputs(child).unwrap().current;
        assert_eq!(report.len(), 1, "{stored:?}");
        assert_eq!(report[0].body, "# Findings\n", "{stored:?}");
    }
}

#[test]
fn an_explicit_path_holding_another_items_text_is_backed_up_once() {
    let mut w = world();
    let (epic, _, plan) = explorer_of_a_child(&mut w, Some(OutputKind::Plan));
    let write = |w: &mut World, body: &str| {
        w.worker_ok(
            "demo-measure",
            "item_output_add",
            &json!({ "kind": "report", "title": "Findings", "body": body, "path": plan }),
        )
    };
    let first = write(&mut w, "# One\n");
    assert_eq!(file_text(&plan), "# One\n");
    let backup = first["exported"]["backup"].as_str().unwrap();
    assert_eq!(file_text(backup), "# Plan\n");
    let second = write(&mut w, "# Two\n");
    assert_eq!(file_text(&plan), "# Two\n");
    assert!(second["exported"]["backup"].is_null(), "{second}");
    let held = every_output(&w, epic);
    finish_child(&mut w);
    assert_eq!(every_output(&w, epic), held);
    assert_eq!(
        w.store.item_outputs(epic).unwrap().current[0].body,
        "# Plan\n"
    );
}

#[test]
fn a_report_over_the_same_items_plan_file_backs_it_up() {
    let mut w = world();
    let (_, _, plan) = explorer_of_a_child(&mut w, Some(OutputKind::Plan));
    let own = Path::new(&plan)
        .with_file_name("own.md")
        .to_string_lossy()
        .replace('\\', "/");
    let mut write = |kind: &str, body: &str| {
        w.worker_ok(
            "demo-measure",
            "item_output_add",
            &json!({ "kind": kind, "title": "Mine", "body": body, "path": own }),
        )
    };
    write("plan", "# Mine\n");
    let report = write("report", "# Findings\n");
    let backup = report["exported"]["backup"].as_str().unwrap();
    assert_eq!(file_text(backup), "# Mine\n");
}

#[test]
fn an_epic_childs_done_keeps_a_plan_stored_without_a_path() {
    let mut w = world();
    let (epic, _, _) = explorer_of_a_child(&mut w, None);
    store_output(&mut w, epic, OutputKind::Plan, "# Plan\n", None);
    child_report(&mut w, "# Findings\n");
    let held = every_output(&w, epic);
    finish_child(&mut w);
    assert_eq!(every_output(&w, epic), held);
}

fn store_output(w: &mut World, item: i64, kind: OutputKind, body: &str, path: Option<&str>) {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    headwork::ops::outputs::add(
        &mut w.store,
        &env,
        &headwork::ops::outputs::OutputRequest {
            item_id: item,
            task_id: None,
            kind,
            title: "Theirs",
            body: Some(body),
            path,
            url: None,
            meta: None,
            created_by: "user",
            replaces: headwork_store::Replaces::ByKind,
        },
    )
    .unwrap();
}

/// An exploration whose granted file holds the current report of another item, as `(file, its item, its name)`.
fn writer_over_another_items_report(w: &mut World) -> (String, i64, String) {
    let (path, item, name) = spawn_writer(w, "copy", "explore");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "Somebody else's" }),
    );
    let other = w.last_item();
    store_output(w, other, OutputKind::Report, "# Theirs\n", Some(&path));
    (path, item, name)
}

#[test]
fn a_report_file_holding_another_items_text_is_not_stored_at_done() {
    let mut w = world();
    let (_, item, name) = writer_over_another_items_report(&mut w);
    assert!(!stored_a_report(&mut w, &name));
    assert_eq!(reports(&w, item), 0);
}

#[test]
fn a_report_without_a_path_never_goes_over_another_items_file() {
    let mut w = world();
    let (path, _, name) = writer_over_another_items_report(&mut w);
    let added = w.worker_ok(
        &name,
        "item_output_add",
        &json!({ "kind": "report", "title": "Findings", "body": "# Findings\n" }),
    );
    let own = added["output"]["path"].as_str().unwrap();
    assert!(
        own.starts_with(&format!("{}/reports/", w.home_dir())),
        "{own}"
    );
    assert_eq!(file_text(&path), "# Theirs\n");
}

#[test]
fn a_report_file_holding_this_items_plan_is_not_stored_as_its_report() {
    let mut w = world();
    let (path, item, name) = spawn_writer(&mut w, "keep", "explore");
    store_output(&mut w, item, OutputKind::Plan, "# Plan\n", Some(&path));
    assert!(!stored_a_report(&mut w, &name));
    assert_eq!(reports(&w, item), 0);
}

#[test]
fn an_explorer_and_an_analyzer_cannot_set_or_end_a_loop() {
    let mut w = world();
    let (_, explorer) = w.spin_up("Loopless plan");
    w.worker_ok(
        &explorer,
        "plan_add",
        &json!({ "text": "Child", "brief": "Goal: child" }),
    );
    let child = w.last_item();
    let (plain, analyzer) = w.analyze_plain("Loopless item");
    let refused = "only the user or the console sets or ends an improvement loop";
    for (task, tool, args) in [
        (
            &explorer,
            "backlog_add",
            json!({ "project": "demo", "text": "Sneaky", "loop": "forever" }),
        ),
        (
            &explorer,
            "plan_add",
            json!({ "text": "Loop", "brief": "Goal: loop", "loop": "forever" }),
        ),
        (
            &explorer,
            "plan_edit",
            json!({ "id": child, "loop": "forever" }),
        ),
        (
            &explorer,
            "plan_edit",
            json!({ "id": child, "loop": "off" }),
        ),
        (
            &analyzer,
            "analysis_brief",
            json!({ "brief": "Goal: loop", "loop": "forever" }),
        ),
        (
            &analyzer,
            "analysis_brief",
            json!({ "brief": "Goal: loop", "loop": "off" }),
        ),
    ] {
        let (is_error, text) = w.worker(task, tool, &args);
        assert!(is_error && text.contains(refused), "{tool} {args}: {text}");
    }
    assert_eq!(w.last_item(), plain, "no child added");
    for id in [child, plain] {
        assert!(w.store.backlog_plan(id).unwrap().loop_spec.is_none());
    }
}

fn needs_you(w: &World) -> usize {
    headwork::ops::kanban::wip(&w.store)
        .unwrap()
        .count(headwork_core::wip::ColumnKey::NeedsYou)
}

fn digest_text(w: &World) -> String {
    headwork::ops::digest::digest(&w.store, &w.config)
        .unwrap()
        .render()
}

fn reject_with(field: &str, value: Value) -> Value {
    let mut report = small_reject();
    report[field] = value;
    report
}

fn user_moves(w: &mut World, id: i64, target: headwork_core::backlog::Target) {
    let request = headwork_store::BacklogMove::new(
        target,
        headwork_core::backlog::BacklogActor::User,
        Actor::User,
        true,
    )
    .with_reason(Some("no"));
    w.store.move_backlog_item(id, &request).unwrap();
}

fn add_item(w: &mut World, text: &str) -> i64 {
    w.ok("backlog_add", &json!({ "project": "demo", "text": text }));
    w.last_item()
}

#[test]
fn a_reject_as_already_done_closes_the_item_done_and_the_digest_says_so() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Shipped before");
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &reject_with("done_by", json!("fixed by #7")),
    );
    assert_eq!(finished["status"], json!("done"), "{finished}");
    assert!(
        finished["next"].as_str().unwrap().contains("is closed"),
        "{finished}"
    );
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.done_note.as_deref(),
        Some("already done: fixed by #7")
    );
    assert_eq!(needs_you(&w), 0);
    let line = format!("#{id} closed by its analysis, already done: fixed by #7");
    assert!(digest_text(&w).contains(&line), "{}", digest_text(&w));
    user_moves(&mut w, id, headwork_core::backlog::Target::Backlog);
    assert_eq!(w.status(id), BacklogStatus::Backlog);
    assert!(!digest_text(&w).contains(&line), "{}", digest_text(&w));
}

#[test]
fn a_reject_with_no_reason_waits_for_the_user() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Bad idea");
    w.worker_ok(&analyzer, "analysis_finish", &small_reject());
    assert_eq!(
        w.status(id).block().map(|block| block.reason),
        Some(BlockReason::Decision)
    );
    assert_eq!(needs_you(&w), 1);
}

#[test]
fn a_duplicate_is_cancelled_linked_noted_and_its_dependants_wait_on_the_other() {
    let mut w = world();
    let other = add_item(&mut w, "The first report");
    let waits = add_item(&mut w, "Waits for the second");
    let (id, analyzer) = w.analyze_plain("The second report");
    w.store
        .add_backlog_dependency(waits, id, Actor::User, None)
        .unwrap();
    w.store
        .add_backlog_dependency(other, id, Actor::User, None)
        .unwrap();
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &reject_with("duplicate_of", json!(other)),
    );
    assert_eq!(finished["status"], json!("cancelled"), "{finished}");
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(
        item.draft.done_note.as_deref(),
        Some(format!("duplicate of #{other}").as_str())
    );
    assert!(
        item.draft
            .notes
            .iter()
            .any(|note| note.contains(&format!("#{other}"))),
        "{:?}",
        item.draft.notes
    );
    let waits = w.store.backlog_item(waits).unwrap();
    assert_eq!(waits.deps, vec![other]);
    assert_eq!(
        waits.draft.status.block().map(|block| block.reason),
        Some(BlockReason::Depends)
    );
    let first = w.store.backlog_item(other).unwrap();
    assert!(first.deps.is_empty(), "{:?}", first.deps);
    assert_eq!(first.draft.status, BacklogStatus::Backlog);
    let outputs = w.store.item_outputs(other).unwrap();
    assert!(
        outputs
            .current
            .iter()
            .any(|output| output.title == format!("Duplicate #{id}")
                && output.body.contains("The second report")),
        "{outputs:?}"
    );
    assert_eq!(needs_you(&w), 0);
}

#[test]
fn a_closing_reason_that_does_not_fit_is_refused_and_a_park_wins_over_one() {
    let mut w = world();
    let cancelled = add_item(&mut w, "Gone");
    user_moves(&mut w, cancelled, headwork_core::backlog::Target::Cancelled);
    let (id, analyzer) = w.analyze_plain("Picky");
    let refused = [
        reject_with("duplicate_of", json!(9999)),
        reject_with("duplicate_of", json!(cancelled)),
        reject_with("duplicate_of", json!(id)),
        reject_with("done_by", json!("somewhere")),
        json!({ "summary": "S", "verdict": "single", "estimate": "S", "done_by": "#1" }),
    ];
    for report in refused {
        let (is_error, text) = w.worker(&analyzer, "analysis_finish", &report);
        assert!(is_error, "{report}: {text}");
        assert_eq!(w.status(id), BacklogStatus::InProgress, "{report}");
    }
    w.grill(&analyzer, GrillPick::Park);
    let finished = w.worker_ok(
        &analyzer,
        "analysis_finish",
        &reject_with("done_by", json!("#1")),
    );
    assert_eq!(finished["status"], json!("backlog"), "{finished}");
}

#[test]
fn an_epic_closed_for_a_reason_cancels_its_open_children() {
    let mut w = world();
    let (epic, analyzer) = w.spin_up("Shipped as a whole");
    w.worker_ok(
        &analyzer,
        "plan_add",
        &json!({ "text": "Piece", "brief": "Goal: piece\n" }),
    );
    let child = w.last_item();
    w.worker_ok(
        &analyzer,
        "analysis_finish",
        &reject_with("done_by", json!("#1")),
    );
    assert_eq!(w.status(epic), BacklogStatus::Done);
    assert_eq!(w.status(child), BacklogStatus::Cancelled);
}

#[test]
fn a_park_wins_over_a_duplicate_and_leaves_both_items_alone() {
    let mut w = world();
    let other = add_item(&mut w, "The first report");
    let waits = add_item(&mut w, "Waits for the second");
    let (asked, first) = w.analyze_plain("Parked by the answer");
    let (later, second) = w.analyze_plain("Parked by the request");
    w.store
        .add_backlog_dependency(waits, asked, Actor::User, None)
        .unwrap();
    w.grill(&first, GrillPick::Park);
    w.ok("backlog_later", &json!({ "id": later }));
    for (id, analyzer) in [(asked, first), (later, second)] {
        let finished = w.worker_ok(
            &analyzer,
            "analysis_finish",
            &reject_with("duplicate_of", json!(other)),
        );
        assert_eq!(finished["status"], json!("backlog"), "#{id}: {finished}");
        let item = w.store.backlog_item(id).unwrap();
        assert!(item.draft.notes.is_empty(), "{:?}", item.draft.notes);
    }
    assert_eq!(w.store.backlog_item(waits).unwrap().deps, vec![asked]);
    assert_eq!(w.store.item_outputs(other).unwrap().current.len(), 0);
    assert_eq!(w.store.backlog_item(other).unwrap().draft.notes.len(), 0);
}

#[test]
fn a_duplicates_dependants_keep_the_stronger_need() {
    use headwork_core::backlog::DepNeeds;
    let mut w = world();
    let other = add_item(&mut w, "The first report");
    let moved = add_item(&mut w, "Needs the duplicate installed");
    let both = add_item(&mut w, "Needs the first installed");
    let (id, analyzer) = w.analyze_plain("The second report");
    for (item, dep, needs) in [
        (moved, id, DepNeeds::Installed),
        (both, other, DepNeeds::Installed),
        (both, id, DepNeeds::Merged),
    ] {
        w.store
            .add_backlog_dependencies_needing(item, &[dep], needs, Actor::User, None)
            .unwrap();
    }
    w.worker_ok(
        &analyzer,
        "analysis_finish",
        &reject_with("duplicate_of", json!(other)),
    );
    let conn = rusqlite::Connection::open(w.home.root().join("state.db")).unwrap();
    for item in [moved, both] {
        let needs: Vec<(i64, String)> = conn
            .prepare("SELECT depends_on_id, needs FROM backlog_deps WHERE item_id = ?1")
            .unwrap()
            .query_map([item], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(needs, vec![(other, "installed".to_owned())], "#{item}");
    }
}

#[test]
fn a_close_frees_needs_you_so_a_ready_item_starts() {
    let mut w = world();
    let (_, analyzer) = w.analyze_plain("Shipped before");
    w.store
        .set_column_limit(
            headwork_core::wip::ColumnKey::NeedsYou,
            std::num::NonZeroU32::MIN,
            Actor::User,
        )
        .unwrap();
    w.worker_ok(
        &analyzer,
        "analysis_finish",
        &reject_with("done_by", json!("#1")),
    );
    assert!(headwork::ops::kanban::wip(&w.store).unwrap().pull_allowed());
}

fn run_items(w: &mut World) {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Tick,
    };
    headwork::ops::items::run(&mut w.store, &env);
}

fn single_after(after: &[i64]) -> Value {
    let mut report = single_report();
    report["after"] = json!(after);
    report
}

fn analyzed_with_brief(w: &mut World, text: &str, slug: &str) -> (i64, String) {
    let (id, analyzer) = w.analyze_plain(text);
    plan_with_brief(w, id, &analyzer, slug);
    (id, analyzer)
}

fn block_of(w: &World, id: i64) -> (BlockReason, Option<String>) {
    let status = w.status(id);
    let Some(block) = status.block() else {
        unreachable!("#{id} is {status}")
    };
    (block.reason, block.note.clone())
}

#[test]
fn a_held_go_says_a_cancelled_dependency_never_starts_the_item() {
    let mut w = world();
    let first = add_item(&mut w, "First");
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_after(&[first]));
    let next = finished["next"].as_str().unwrap();
    assert!(next.contains("never while one is cancelled"), "{next}");
    user_moves(&mut w, first, headwork_core::backlog::Target::Cancelled);
    assert_eq!(block_of(&w, id).0, BlockReason::DepCancelled);
}

#[test]
fn a_go_of_an_item_that_waits_keeps_the_go_and_starts_once_the_dependency_is_done() {
    let mut w = world();
    let first = add_item(&mut w, "First");
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_after(&[first]));
    assert_eq!(finished["pick"], json!("go"));
    assert_eq!(finished["waits_for"], json!(format!("#{first} (open)")));
    assert!(
        finished.get("spawned").is_none_or(Value::is_null),
        "{finished}"
    );
    assert!(
        finished["next"].as_str().unwrap().contains("waits for"),
        "{finished}"
    );
    assert_eq!(
        block_of(&w, id),
        (BlockReason::Depends, Some(format!("#{first}")))
    );
    let item = w.store.backlog_item(id).unwrap();
    assert!(item.go_at.is_some(), "the go is kept");
    assert_eq!(item.deps, vec![first]);
    assert_eq!(
        w.store.board(true).unwrap().tasks.len(),
        1,
        "only the analyzer"
    );
    run_items(&mut w);
    assert_eq!(block_of(&w, id).0, BlockReason::Depends, "still waits");
    w.ok("backlog_done", &json!({ "id": first, "note": "by hand" }));
    run_items(&mut w);
    assert_eq!(w.status(id), BacklogStatus::InProgress);
    let started = w.store.backlog_item(id).unwrap().task.unwrap().name;
    assert_ne!(started, analyzer, "a task spawned from the stored plan");
}

#[test]
fn a_go_of_an_item_whose_dependency_is_done_starts_at_once() {
    let mut w = world();
    let first = add_item(&mut w, "First");
    w.ok("backlog_done", &json!({ "id": first, "note": "by hand" }));
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_after(&[first]));
    assert!(finished.get("waits_for").is_none(), "{finished}");
    assert_started(&w, id, &finished, &analyzer);
    assert_eq!(w.store.backlog_item(id).unwrap().deps, vec![first]);
}

#[test]
fn a_cancelled_dependency_of_a_waiting_item_shows_as_dep_cancelled() {
    let mut w = world();
    let first = add_item(&mut w, "First");
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    w.worker_ok(&analyzer, "analysis_finish", &single_after(&[first]));
    user_moves(&mut w, first, headwork_core::backlog::Target::Cancelled);
    assert_eq!(block_of(&w, id).0, BlockReason::DepCancelled);
}

#[test]
fn a_park_stores_the_dependencies_and_parks() {
    let mut w = world();
    let first = add_item(&mut w, "First");
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    let mut report = single_after(&[first]);
    report["park"] = json!("later please");
    let finished = w.worker_ok(&analyzer, "analysis_finish", &report);
    assert_eq!(finished["waits_for"], json!(format!("#{first} (open)")));
    assert_eq!(block_of(&w, id).0, BlockReason::Depends);
    assert!(w.store.backlog_item(id).unwrap().go_at.is_none(), "no go");
}

#[test]
fn a_drop_ignores_the_dependencies() {
    let mut w = world();
    let first = add_item(&mut w, "First");
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    w.grill(&analyzer, GrillPick::Drop);
    w.worker_ok(&analyzer, "analysis_finish", &single_after(&[first]));
    assert_eq!(w.status(id), BacklogStatus::Cancelled);
    assert_eq!(w.store.backlog_item(id).unwrap().deps, Vec::<i64>::new());
}

#[test]
fn a_refused_dependency_writes_nothing_and_leaves_the_analysis_open() {
    let mut w = world();
    let cancelled = add_item(&mut w, "Cancelled");
    user_moves(&mut w, cancelled, headwork_core::backlog::Target::Cancelled);
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    let waiter = add_item(&mut w, "Waiter");
    w.store
        .add_backlog_dependency(waiter, id, Actor::User, None)
        .unwrap();
    let open = add_item(&mut w, "Open");
    let plan = format!("{}/ideas/{id}-second.md", w.home_dir());
    let before = std::fs::read_to_string(&plan).unwrap();
    let title = w.store.backlog_item(id).unwrap().title;
    for (key, ids, why) in [
        ("after", vec![open, id], "itself"),
        ("after", vec![9999], "9999"),
        ("after", vec![cancelled], "cancelled"),
        ("after", vec![waiter], "cycle"),
        ("installed", vec![open], "installed"),
    ] {
        let mut report = single_report();
        report[key] = json!(ids);
        report["title"] = json!("Renamed by a refused call");
        let (is_error, text) = w.worker(&analyzer, "analysis_finish", &report);
        assert!(is_error && text.contains(why), "{key} {why}: {text}");
        assert_eq!(w.status(id), BacklogStatus::InProgress, "{why}");
        assert!(w.store.backlog_item(id).unwrap().deps.is_empty(), "{why}");
    }
    assert_eq!(
        std::fs::read_to_string(&plan).unwrap(),
        before,
        "not rewritten"
    );
    assert_eq!(
        w.store.backlog_item(id).unwrap().title,
        title,
        "not renamed"
    );
    assert_eq!(
        w.store.item_outputs(id).unwrap().current,
        Vec::new(),
        "nothing stored"
    );
    for (verdict, why) in [("epic", "plan_depend"), ("reject", "builds nothing")] {
        let mut report = single_after(&[open]);
        report["verdict"] = json!(verdict);
        let (is_error, text) = w.worker(&analyzer, "analysis_finish", &report);
        assert!(is_error && text.contains(why), "{verdict}: {text}");
        assert_eq!(w.status(id), BacklogStatus::InProgress, "{verdict}");
    }
}

#[test]
fn a_go_of_a_waiting_item_under_a_dispatch_pause_starts_after_the_dependency_and_the_resume() {
    let mut w = world();
    let first = add_item(&mut w, "First");
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    w.store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    let finished = w.worker_ok(&analyzer, "analysis_finish", &single_after(&[first]));
    assert_eq!(finished["waits_for"], json!(format!("#{first} (open)")));
    assert_eq!(block_of(&w, id).0, BlockReason::Depends);
    assert!(w.store.backlog_item(id).unwrap().go_at.is_some());
    w.ok("backlog_done", &json!({ "id": first, "note": "by hand" }));
    run_items(&mut w);
    assert_eq!(
        w.status(id),
        BacklogStatus::Backlog,
        "paused: nothing starts"
    );
    w.store.resume_dispatch(Actor::User).unwrap();
    run_items(&mut w);
    assert_eq!(w.status(id), BacklogStatus::InProgress);
}

#[test]
fn a_go_waits_for_an_installed_dependency_that_is_done_but_not_installed() {
    let mut w = world();
    w.config.update.project = "demo".parse().unwrap();
    let first = add_item(&mut w, "First");
    w.ok("backlog_done", &json!({ "id": first, "note": "by hand" }));
    let (id, analyzer) = analyzed_with_brief(&mut w, "Second", "second");
    let mut report = single_report();
    report["installed"] = json!([first]);
    let finished = w.worker_ok(&analyzer, "analysis_finish", &report);
    assert_eq!(
        finished["waits_for"],
        json!(format!("#{first} (merged, not installed)"))
    );
    assert_eq!(block_of(&w, id).0, BlockReason::Depends);
    let item = w.store.backlog_item(id).unwrap();
    assert!(item.go_at.is_some(), "the go is kept");
    assert_eq!(item.uninstalled_deps, vec![first]);
    assert_eq!(
        w.store.board(true).unwrap().tasks.len(),
        1,
        "only the analyzer"
    );
}

#[test]
fn an_item_task_is_named_by_its_number_and_a_workers_long_title_is_refused() {
    let mut w = world();
    let (id, analyzer) = w.analyze_plain("Weigh the idea");
    let task = w.store.find_task(&analyzer).unwrap().unwrap();
    let session = w.store.session_of(task.id).unwrap().unwrap();
    assert_eq!(session.rc_name, format!("a{id} Weigh the idea"));
    let found = w.store.find_task(&session.rc_name).unwrap().unwrap();
    assert_eq!(found.id, task.id, "found by the shown name");
    let (_, state) = headwork::ops::sidebar::state_of(&w.store, &session.id)
        .unwrap()
        .unwrap();
    assert_eq!(state.task, "demo \u{b7} analysis");
    let long = "x".repeat(35);
    let (is_error, text) = w.worker(
        &analyzer,
        "analysis_finish",
        &json!({ "summary": "s", "verdict": "single", "estimate": "e", "title": long }),
    );
    assert!(
        is_error && text.contains("35 characters") && text.contains("at most 34"),
        "{text}"
    );
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "The user's own", "title": "y".repeat(70) }),
    );
    let (is_error, text) = w.worker(
        &analyzer,
        "backlog_add",
        &json!({ "project": "demo", "text": "Found on the way", "title": long }),
    );
    assert!(
        is_error && text.contains("35 characters") && text.contains("at most 34"),
        "{text}"
    );
    let parent = w.add_epic("The epic around it");
    rusqlite::Connection::open(w.home.root().join("state.db"))
        .unwrap()
        .execute(
            "UPDATE backlog_items SET parent_id = ?2 WHERE id = ?1",
            rusqlite::params![id, parent],
        )
        .unwrap();
    assert_eq!(
        headwork::ops::title::shown_for_new(&w.store, &task).unwrap(),
        format!("a{id} Weigh the idea"),
        "the analyzer keeps the letter under an epic"
    );
    let (_, state) = headwork::ops::sidebar::state_of(&w.store, &session.id)
        .unwrap()
        .unwrap();
    assert_eq!(state.task, "demo \u{b7} analysis");
    let (_, explorer) = w.spin_up("Visible plan");
    let (is_error, text) = w.worker(
        &explorer,
        "plan_add",
        &json!({ "text": "Child", "title": long, "brief": "Goal: x\n" }),
    );
    assert!(is_error && text.contains("at most 34"), "{text}");
}
