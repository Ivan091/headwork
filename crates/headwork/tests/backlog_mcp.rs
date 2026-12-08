//! The orchestrator's backlog tools and the `backlog` argument of `spawn`, called through the MCP server against a temporary
//! home, the fake host and an in-process store.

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
use headwork_core::backlog::{BacklogOwner, BacklogStatus, BlockReason, ItemStatus};
use headwork_core::lifecycle::{SessionFacts, Trigger};
use headwork_core::{Actor, Config, Role};
use headwork_store::NewSession;
use headwork_store::{BacklogFilter, Store};
use serde_json::{Value, json};

struct World {
    dir: tempfile::TempDir,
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
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        prs: FakeGit::new(),
    }
}

impl World {
    fn tool(&mut self, name: &str, arguments: &Value) -> (bool, String) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        let identity = Identity::recorded("root-session", Role::Orchestrator);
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

    fn ok(&mut self, name: &str, arguments: &Value) -> Value {
        let (is_error, text) = self.tool(name, arguments);
        assert!(!is_error, "{name}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn listed(&mut self, arguments: &Value) -> Vec<String> {
        serde_json::from_value(self.ok("backlog_list", arguments)).unwrap()
    }

    fn add(&mut self, project: &str, text: &str) -> i64 {
        self.ok("backlog_add", &json!({ "project": project, "text": text }));
        self.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .last()
            .unwrap()
            .id
    }
}

#[test]
fn the_list_shows_open_items_by_default_and_filters_by_project_owner_and_status() {
    let mut w = world();
    let first = w.add("alpha", "First item");
    w.add("beta", "For you: Second item");
    let third = w.add("alpha", "Third item");
    w.ok("backlog_done", &json!({ "id": first, "note": "finished" }));
    w.ok(
        "backlog_cancel",
        &json!({ "id": third, "reason": "the user said no" }),
    );
    let open = w.listed(&json!({}));
    assert_eq!(open.len(), 1, "{open:?}");
    assert!(open[0].contains("Second item"), "{open:?}");
    assert_eq!(w.listed(&json!({ "status": "open" })), open);
    assert_eq!(w.listed(&json!({ "status": "all" })).len(), 3);
    let done = w.listed(&json!({ "status": "done" }));
    assert!(
        done.len() == 1 && done[0].contains("First item"),
        "{done:?}"
    );
    let dropped = w.listed(&json!({ "status": "cancelled" }));
    assert!(
        dropped.len() == 1 && dropped[0].contains("Third item"),
        "{dropped:?}"
    );
    let alpha = w.listed(&json!({ "status": "all", "project": "alpha" }));
    assert_eq!(alpha.len(), 2, "{alpha:?}");
    let user = w.listed(&json!({ "status": "all", "owner": "user" }));
    assert!(
        user.len() == 1 && user[0].contains("Second item"),
        "{user:?}"
    );
    let (is_error, _) = w.tool("backlog_list", &json!({ "status": "nonsense" }));
    assert!(is_error);
}

#[test]
fn an_added_item_goes_last_with_its_fields() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({
            "project": "alpha",
            "text": "Plan it (added 2026-11-02)",
            "section": "Audit",
            "not_before": "2026-12-01",
            "due": "2026-12-24",
            "notes": ["- a note"],
        }),
    );
    let item = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .remove(0);
    assert_eq!(item.draft.text, "Plan it");
    assert_eq!(item.draft.section.as_deref(), Some("Audit"));
    assert_eq!(item.draft.notes, ["a note"]);
    assert_eq!(
        item.draft.due.map(|date| date.to_string()).as_deref(),
        Some("2026-12-24")
    );
    assert_eq!(
        item.draft.added.map(|date| date.to_string()).as_deref(),
        Some("2026-11-02")
    );
    let (is_error, text) = w.tool("backlog_add", &json!({ "project": "Done", "text": "x" }));
    assert!(
        is_error && text.contains("Done, Cancelled or Dropped"),
        "{text}"
    );
}

#[test]
fn done_finishes_an_item_and_cancel_cancels_it() {
    let mut w = world();
    let finished = w.add("alpha", "Finish me");
    let given_up = w.add("alpha", "Drop me");
    w.ok(
        "backlog_done",
        &json!({ "id": finished, "note": "all good" }),
    );
    w.ok(
        "backlog_cancel",
        &json!({ "id": given_up, "reason": "not needed" }),
    );
    let finished = w.store.backlog_item(finished).unwrap().draft;
    assert_eq!(finished.status, BacklogStatus::Done);
    assert_eq!(finished.done_note.as_deref(), Some("all good"));
    let given_up = w.store.backlog_item(given_up).unwrap().draft;
    assert_eq!(given_up.status, BacklogStatus::Cancelled);
    assert_eq!(given_up.done_note.as_deref(), Some("not needed"));
    let (is_error, _) = w.tool("backlog_done", &json!({ "id": 999 }));
    assert!(is_error, "an unknown id is refused");
    let (is_error, _) = w.tool("backlog_done", &json!({ "id": "1" }));
    assert!(is_error, "an id must be an integer");
}

#[test]
fn an_edit_changes_what_it_names_and_none_clears_a_date_or_a_section() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "alpha", "text": "Edit me", "due": "2026-12-24", "section": "Audit" }),
    );
    let id = w.store.backlog_items(&BacklogFilter::default()).unwrap()[0].id;
    w.ok(
        "backlog_edit",
        &json!({ "id": id, "text": "Edited", "owner": "user", "not_before": "2026-12-01", "append": "more" }),
    );
    let item = w.store.backlog_item(id).unwrap().draft;
    assert_eq!(item.text, "Edited");
    assert_eq!(item.project, "alpha", "untouched");
    assert_eq!(item.notes, ["more"]);
    assert_eq!(
        item.not_before.map(|date| date.to_string()).as_deref(),
        Some("2026-12-01")
    );
    w.ok(
        "backlog_edit",
        &json!({ "id": id, "due": "none", "section": "none", "not_before": "none" }),
    );
    let item = w.store.backlog_item(id).unwrap().draft;
    assert_eq!(
        (item.due, item.not_before, item.section),
        (None, None, None)
    );
    let (is_error, text) = w.tool("backlog_edit", &json!({ "id": id, "project": "# bad" }));
    assert!(
        is_error && text.contains("must not start with `#`"),
        "{text}"
    );
}

#[test]
fn no_item_tool_takes_allowed_commands() {
    let mut w = world();
    w.ok(
        "backlog_add",
        &json!({ "project": "alpha", "text": "Edit me" }),
    );
    let id = w.store.backlog_items(&BacklogFilter::default()).unwrap()[0].id;
    for (tool, args) in [
        (
            "backlog_edit",
            json!({ "id": id, "allow_ask": ["scripts/publish.sh"] }),
        ),
        (
            "backlog_add",
            json!({ "project": "alpha", "text": "Another", "allow_ask": ["scripts/publish.sh"] }),
        ),
    ] {
        let (is_error, text) = w.tool(tool, &args);
        assert!(
            is_error && text.contains("allowed commands are set only by the user"),
            "{tool}: {text}"
        );
    }
    assert_eq!(w.store.item_allow_ask(id).unwrap(), Vec::<String>::new());
}

#[test]
fn spawn_refuses_a_migration_that_is_not_a_boolean_and_a_scene_that_is_not_a_clean_string() {
    let mut w = world();
    let long = "s".repeat(101);
    for (extra, expected) in [
        (
            json!({ "migration": "true" }),
            "`migration` must be true or false",
        ),
        (json!({ "scene": 12 }), "`scene` must be a string"),
        (json!({ "scene": long }), "at most 100 characters"),
        (
            json!({ "scene": "sa
nd" }),
            "no control characters",
        ),
    ] {
        let mut args = json!({ "project": "demo", "slug": "held", "brief": "# Task
" });
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (is_error, text) = w.tool("spawn", &args);
        assert!(is_error && text.contains(expected), "{extra}: {text}");
    }
    assert!(w.store.find_task("demo-held").unwrap().is_none());
}

#[test]
fn spawn_takes_an_integer_item_id_and_refuses_a_string_or_an_unknown_id() {
    let mut w = world();
    let id = w.add("demo", "Do the work");
    let (is_error, text) = w.tool(
        "spawn",
        &json!({ "project": "demo", "slug": "text", "brief": "# Task\n", "backlog": id.to_string() }),
    );
    assert!(is_error && text.contains("an integer"), "{text}");
    let (is_error, text) = w.tool(
        "spawn",
        &json!({ "project": "demo", "slug": "nobody", "brief": "# Task\n", "backlog": 4242 }),
    );
    assert!(is_error && text.contains("no backlog item"), "{text}");
    assert!(w.store.find_task("demo-text").unwrap().is_none());
    assert!(w.store.find_task("demo-nobody").unwrap().is_none());
    let spawned = w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "linked", "brief": "# Task\n", "backlog": id }),
    );
    assert_eq!(spawned["task"]["name"], "demo-linked");
    assert_eq!(spawned["backlog_unlinked"], Value::Null);
    assert_eq!(
        w.store.backlog_item(id).unwrap().task.map(|task| task.name),
        Some("demo-linked".to_owned())
    );
    assert!(w.dir.path().exists());
}

#[test]
fn backlog_retry_refuses_an_item_that_lost_no_task() {
    let mut w = world();
    let id = w.add("demo", "Never lost");
    let (is_error, text) = w.tool("backlog_retry", &json!({ "id": id }));
    assert!(is_error && text.contains(&format!("#{id}")), "{text}");
}

#[test]
fn the_status_tools_start_block_unblock_cancel_and_reopen() {
    let mut w = world();
    let id = w.add("demo", "Spin me up");
    let elsewhere = w.add("alpha", "No project here");
    let (is_error, text) = w.tool("backlog_start", &json!({ "id": elsewhere }));
    assert!(is_error && text.contains("never analyzed"), "{text}");
    let (is_error, text) = w.tool("backlog_start", &json!({ "id": id }));
    assert!(
        is_error && text.contains("backlog analyze"),
        "a bare start of an idea is refused: {text}"
    );
    assert_eq!(
        w.store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    w.ok(
        "backlog_block",
        &json!({ "id": id, "reason": "decision", "note": "which engine" }),
    );
    let blocked = w.listed(&json!({ "status": "blocked" }));
    assert!(
        blocked.len() == 1 && blocked[0].contains("blocked (decision: which engine)"),
        "{blocked:?}"
    );
    let (is_error, _) = w.tool(
        "backlog_block",
        &json!({ "id": elsewhere, "reason": "task_lost", "note": "x" }),
    );
    assert!(
        is_error,
        "the orchestrator blocks only for a decision or an event"
    );
    w.ok("backlog_unblock", &json!({ "id": id }));
    assert_eq!(
        w.store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    let (is_error, text) = w.tool("backlog_cancel", &json!({ "id": id }));
    assert!(is_error && text.contains("reason"), "{text}");
    let (is_error, text) = w.tool("backlog_cancel", &json!({ "id": id, "reason": "  " }));
    assert!(is_error && text.contains("only with a reason"), "{text}");
    w.ok(
        "backlog_cancel",
        &json!({ "id": id, "reason": "the user dropped it" }),
    );
    let item = w.store.backlog_item(id).unwrap().draft;
    assert_eq!(
        (item.status, item.done_note.as_deref()),
        (BacklogStatus::Cancelled, Some("the user dropped it"))
    );
    assert_eq!(w.listed(&json!({ "status": "cancelled" })).len(), 1);
    w.ok("backlog_reopen", &json!({ "id": id }));
    assert_eq!(
        w.store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    let spawned = w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "spun", "brief": "# Task
", "backlog": id }),
    );
    assert_eq!(spawned["backlog_unlinked"], Value::Null);
    assert_eq!(
        w.store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress
    );
    let (is_error, text) = w.tool("backlog_cancel", &json!({ "id": id, "reason": " " }));
    assert!(
        is_error && text.contains("only with a reason"),
        "a refused cancel drops nothing: {text}"
    );
    let task = w.store.find_task("demo-spun").unwrap().unwrap();
    assert!(task.state != TaskState::Dropped, "{:?}", task.state);
    w.ok("backlog_cancel", &json!({ "id": id, "reason": "no" }));
    assert_eq!(
        w.store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::Cancelled
    );
    let task = w.store.find_task("demo-spun").unwrap().unwrap();
    assert!(
        task.state == TaskState::Closed,
        "cancelling the item drops and closes its live task: {:?}",
        task.state
    );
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

    fn spawn_plain(&mut self, slug: &str, brief: &str) -> i64 {
        self.ok(
            "spawn",
            &json!({ "project": "demo", "slug": slug, "brief": brief }),
        );
        let task = self
            .store
            .find_task(&format!("demo-{slug}"))
            .unwrap()
            .unwrap();
        self.store
            .backlog_items_of_task(task.id)
            .unwrap()
            .first()
            .unwrap()
            .id
    }
}

#[test]
fn a_spawn_without_a_backlog_item_makes_one_in_progress_from_the_briefs_goal_line() {
    let mut w = world();
    let id = w.spawn_plain(
        "plain",
        "# Goal: Build the thing

More words.
",
    );
    let item = w.store.backlog_item(id).unwrap();
    assert_eq!(item.draft.text, "Build the thing");
    assert_eq!(item.draft.status, BacklogStatus::InProgress);
    assert_eq!(item.draft.owner, BacklogOwner::Agent);
    assert_eq!(item.draft.project, "demo");
    assert_eq!(item.task.unwrap().name, "demo-plain");
}

#[test]
fn a_worker_blocks_and_unblocks_its_own_item_and_nobody_elses() {
    let mut w = world();
    let own = w.spawn_plain(
        "own",
        "Wait for the release
",
    );
    let other = w.spawn_plain(
        "other",
        "Another thing
",
    );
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
    let (is_error, _) = w.tool("item_block", &json!({ "reason": "event", "note": "x" }));
    assert!(is_error, "the orchestrator has no item tools");
}

#[test]
fn a_partial_done_blocks_the_item_instead_of_finishing_it() {
    let mut w = world();
    let id = w.spawn_plain(
        "half", "Do half
",
    );
    let task = w.store.find_task("demo-half").unwrap().unwrap();
    let blocked = w
        .store
        .record_partial_outcome(
            &task,
            "session-demo-half",
            Some(
                "the rest [later]
next",
            ),
            Actor::Worker,
        )
        .unwrap();
    assert_eq!(blocked, vec![id]);
    let status = w.store.backlog_item(id).unwrap().draft.status;
    let block = status.block().unwrap();
    assert_eq!(block.reason, BlockReason::Partial);
    assert_eq!(
        block.note.as_deref(),
        Some("task demo-half partial: the rest later next")
    );
}

#[test]
fn the_done_tool_with_outcome_partial_blocks_the_item_and_a_bad_outcome_is_refused() {
    let mut w = world();
    let id = w.spawn_plain(
        "tool", "Do some
",
    );
    let (is_error, text) = w.worker_tool(
        "demo-tool",
        "done",
        &json!({ "summary": "half done", "outcome": "finished" }),
    );
    assert!(is_error && text.contains("task outcome"), "{text}");
    assert_eq!(
        w.store.backlog_item(id).unwrap().draft.status,
        BacklogStatus::InProgress,
        "a refused outcome changes nothing"
    );
    let task = w.store.find_task("demo-tool").unwrap().unwrap();
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            None,
            "report",
            &json!({ "status": "done" }),
        )
        .unwrap();
    let (is_error, text) = w.worker_tool(
        "demo-tool",
        "done",
        &json!({ "summary": "half done", "outcome": "partial" }),
    );
    assert!(!is_error, "{text}");
    assert!(text.contains("partial"), "{text}");
    let item = w.store.backlog_item(id).unwrap();
    let block = item.draft.status.block().unwrap();
    assert_eq!(block.reason, BlockReason::Partial);
    assert_eq!(
        block.note.as_deref(),
        Some("task demo-tool partial: half done")
    );
}

#[test]
fn the_tools_depend_undepend_and_add_epics_and_children() {
    let mut w = world();
    let first = w.add("demo", "first");
    let second = w.add("demo", "second");
    w.ok("backlog_depend", &json!({ "id": second, "on": [first] }));
    let item = w.store.backlog_item(second).unwrap();
    assert_eq!(item.deps, [first]);
    assert_eq!(item.draft.status.kind(), ItemStatus::Blocked);
    let (is_error, text) = w.tool("backlog_depend", &json!({ "id": first, "on": [second] }));
    assert!(is_error && text.contains("cycle"), "{text}");
    w.ok("backlog_undepend", &json!({ "id": second, "on": first }));
    assert_eq!(
        w.store.backlog_item(second).unwrap().draft.status,
        BacklogStatus::Backlog
    );
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "the epic", "epic": true }),
    );
    let epic = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .last()
        .unwrap()
        .id;
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "child", "parent": epic, "after": [first] }),
    );
    let children = w.listed(&json!({ "epic": epic }));
    assert!(
        children.len() == 1 && children[0].contains("child"),
        "{children:?}"
    );
    assert!(
        children[0].contains(&format!("after #{first}")),
        "{children:?}"
    );
    let (is_error, text) = w.tool(
        "backlog_add",
        &json!({ "project": "demo", "text": "deep", "parent": second }),
    );
    assert!(is_error && text.contains("not an epic"), "{text}");
}

#[test]
fn spawn_with_after_is_refused_for_an_item_that_has_item_dependencies() {
    let mut w = world();
    let first = w.add("demo", "first");
    let second = w.add("demo", "second");
    w.ok("backlog_depend", &json!({ "id": second, "on": [first] }));
    w.ok("backlog_done", &json!({ "id": first }));
    w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "early", "brief": "# Task\n" }),
    );
    let (is_error, text) = w.tool(
        "spawn",
        &json!({
            "project": "demo",
            "slug": "late",
            "brief": "# Task\n",
            "backlog": second,
            "after": "demo-early",
        }),
    );
    assert!(is_error, "{text}");
    assert!(
        text.contains(&format!("depends on #{first}")) && text.contains("--after"),
        "{text}"
    );
    let spawned = w.ok(
        "spawn",
        &json!({ "project": "demo", "slug": "plain", "brief": "# Task\n", "backlog": second }),
    );
    assert_eq!(spawned["backlog_unlinked"], Value::Null);
}

#[test]
fn the_dependency_and_epic_arguments_must_have_their_types() {
    let mut w = world();
    let first = w.add("demo", "first");
    for (tool, arguments, named) in [
        (
            "backlog_add",
            json!({ "project": "demo", "text": "x", "parent": "7" }),
            "parent",
        ),
        (
            "backlog_add",
            json!({ "project": "demo", "text": "x", "epic": "yes" }),
            "epic",
        ),
        ("backlog_list", json!({ "epic": "7" }), "epic"),
        ("backlog_depend", json!({ "id": first, "on": [] }), "on"),
    ] {
        let (is_error, text) = w.tool(tool, &arguments);
        assert!(is_error && text.contains(named), "{tool}: {text}");
    }
    assert_eq!(
        w.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .len(),
        1,
        "nothing was added"
    );
}

#[test]
fn backlog_relate_writes_a_note_on_each_item_once() {
    let mut w = world();
    let first = w.add("demo", "first");
    let second = w.add("demo", "second");
    w.ok(
        "backlog_relate",
        &json!({ "id": first, "to": second, "relation": "see-also" }),
    );
    w.ok(
        "backlog_relate",
        &json!({ "id": first, "to": second, "relation": "see-also" }),
    );
    assert_eq!(
        w.store.backlog_item(first).unwrap().draft.notes,
        [format!("See also #{second}")]
    );
    assert_eq!(
        w.store.backlog_item(second).unwrap().draft.notes,
        [format!("See also #{first}")]
    );
    w.ok(
        "backlog_relate",
        &json!({ "id": second, "to": first, "relation": "duplicate" }),
    );
    let notes = |id| w.store.backlog_item(id).unwrap().draft.notes;
    assert!(notes(second).contains(&format!("Duplicate of #{first}")));
    assert!(notes(first).contains(&format!("Duplicated by #{second}")));
    let (is_error, text) = w.tool(
        "backlog_relate",
        &json!({ "id": first, "to": first, "relation": "see-also" }),
    );
    assert!(is_error && text.contains("itself"), "{text}");
    let (is_error, _) = w.tool(
        "backlog_relate",
        &json!({ "id": first, "to": 9999, "relation": "see-also" }),
    );
    assert!(is_error);
}

#[test]
fn backlog_edit_moves_an_item_to_another_project_and_keeps_its_epic() {
    let mut w = world();
    let loose = w.add("demo", "loose");
    w.ok("backlog_edit", &json!({ "id": loose, "project": "other" }));
    assert_eq!(w.store.backlog_item(loose).unwrap().draft.project, "other");
    w.ok(
        "backlog_add",
        &json!({ "project": "demo", "text": "the epic", "epic": true }),
    );
    let epic = w
        .store
        .backlog_items(&BacklogFilter::default())
        .unwrap()
        .into_iter()
        .find(|item| item.draft.text == "the epic")
        .unwrap()
        .id;
    w.ok("backlog_edit", &json!({ "id": loose, "parent": epic }));
    w.ok("backlog_edit", &json!({ "id": loose, "project": "demo" }));
    let item = w.store.backlog_item(loose).unwrap();
    assert_eq!(
        (item.draft.project.as_str(), item.parent),
        ("demo", Some(epic))
    );
    w.ok("backlog_edit", &json!({ "id": loose, "project": "other" }));
    let item = w.store.backlog_item(loose).unwrap();
    assert_eq!(
        (item.draft.project.as_str(), item.parent),
        ("other", Some(epic))
    );
    w.ok("backlog_edit", &json!({ "id": epic, "project": "other" }));
    assert_eq!(w.store.backlog_item(epic).unwrap().draft.project, "other");
    w.store.record_epic_branch(epic, "other", "epic-x").unwrap();
    let (is_error, text) = w.tool("backlog_edit", &json!({ "id": epic, "project": "demo" }));
    assert!(is_error && text.contains("epic with a branch"), "{text}");
}

#[test]
fn backlog_edit_refuses_a_project_move_while_the_items_task_lives() {
    let mut w = world();
    let id = w.spawn_plain(
        "moving",
        "# Goal: Move me
",
    );
    let (is_error, text) = w.tool("backlog_edit", &json!({ "id": id, "project": "other" }));
    assert!(is_error && text.contains("runs in project demo"), "{text}");
    assert_eq!(w.store.backlog_item(id).unwrap().draft.project, "demo");
}

#[test]
fn a_worker_cannot_relate_items() {
    let mut w = world();
    let own = w.spawn_plain(
        "own",
        "# Goal: Mine
",
    );
    let other = w.add("demo", "other");
    let (is_error, _) = w.worker_tool(
        "demo-own",
        "backlog_relate",
        &json!({ "id": own, "to": other, "relation": "see-also" }),
    );
    assert!(is_error);
    assert_eq!(
        w.store.backlog_item(other).unwrap().draft.notes,
        Vec::<String>::new()
    );
}

#[test]
fn item_show_reads_any_item_and_is_listed_for_the_orchestrator() {
    let mut w = world();
    let id = w.add("beta", "Show me");
    let other = w.add("alpha", "Wait for me");
    w.ok("backlog_depend", &json!({ "id": other, "on": [id] }));
    let shown = w.ok("item_show", &json!({ "id": id }));
    assert_eq!(shown["text"], "Show me");
    assert_eq!(shown["project"], "beta");
    assert_eq!(shown["dependents"][0]["id"], other);
    assert_eq!(shown["tasks"], json!([]));
    let (is_error, text) = w.tool("item_show", &json!({ "id": 999 }));
    assert!(
        is_error && text.contains("no backlog item with id 999"),
        "{text}"
    );
    let (is_error, _) = w.tool("item_show", &json!({}));
    assert!(is_error, "an id is required");
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    let identity = Identity::recorded("root-session", Role::Orchestrator);
    let reply = Server::new(&mut w.store, env, &w.prs, identity)
        .handle(&message)
        .unwrap();
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"item_show"), "{names:?}");
}

fn tool_names(w: &mut World, role: Role) -> Vec<String> {
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    let identity = Identity::recorded("root-session", role);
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
fn the_orchestrator_stores_and_lists_item_outputs() {
    let mut w = world();
    let id = w.add("beta", "Keep a note");
    let stored = w.ok(
        "item_output_add",
        &json!({ "id": id, "kind": "note", "title": "Finding", "body": "It works." }),
    );
    assert_eq!(
        stored["output"]["kind"], "note",
        "the kind is echoed: {stored}"
    );
    assert_eq!(
        stored["output"]["created_by"], "orchestrator",
        "who stored it: {stored}"
    );
    let listed = w.ok("item_output_list", &json!({ "id": id }));
    assert_eq!(
        listed["current"][0]["title"], "Finding",
        "the output is listed: {listed}"
    );
    assert_eq!(
        listed["current"][0]["body"], "It works.",
        "with its body: {listed}"
    );
    let (is_error, text) = w.tool(
        "item_output_add",
        &json!({ "kind": "note", "title": "x", "body": "y" }),
    );
    assert!(is_error, "the orchestrator must name the item: {text}");
    let names = tool_names(&mut w, Role::Orchestrator);
    assert!(
        names.iter().any(|name| name == "item_output_add")
            && names.iter().any(|name| name == "item_output_list"),
        "both tools are listed: {names:?}"
    );
}

#[test]
fn item_show_trims_outputs_and_item_output_show_returns_one_body() {
    let mut w = world();
    let id = w.add("beta", "Keep a note");
    let long = "é".repeat(500);
    w.ok(
        "item_output_add",
        &json!({ "id": id, "kind": "note", "title": "Long", "body": long }),
    );
    let stored = w.ok(
        "item_output_add",
        &json!({ "id": id, "kind": "note", "title": "Long", "body": "second" }),
    );
    assert!(
        stored["output"].get("body").is_none(),
        "the reply carries no body: {stored}"
    );
    assert_eq!(stored["output"]["body_chars"], 6, "its size: {stored}");
    let first = stored["replaced"].as_i64().unwrap();
    let shown = w.ok("item_show", &json!({ "id": id }));
    let current = &shown["outputs"]["current"][0];
    assert_eq!(current["excerpt"], "second", "{shown}");
    assert_eq!(current["body_chars"], 6, "{shown}");
    assert!(current.get("body").is_none(), "{shown}");
    let old = &shown["outputs"]["history"][0];
    assert_eq!(old["id"], first, "{shown}");
    assert!(
        old.get("body").is_none() && old.get("excerpt").is_none(),
        "{shown}"
    );
    assert_eq!(old["body_chars"], 500, "{shown}");
    let full = w.ok("item_output_show", &json!({ "id": first }));
    assert_eq!(
        full["body"].as_str().unwrap().chars().count(),
        500,
        "{full}"
    );
    let (is_error, text) = w.tool("item_output_show", &json!({ "id": 9999 }));
    assert!(is_error && text.contains("no output 9999"), "{text}");
}

#[test]
fn an_excerpt_is_cut_at_a_character_boundary() {
    let mut w = world();
    let id = w.add("beta", "Keep a note");
    w.ok(
        "item_output_add",
        &json!({ "id": id, "kind": "note", "title": "Long", "body": "é".repeat(900) }),
    );
    let shown = w.ok("item_show", &json!({ "id": id }));
    let current = &shown["outputs"]["current"][0];
    assert_eq!(
        current["excerpt"].as_str().unwrap().chars().count(),
        400,
        "{shown}"
    );
    assert_eq!(current["body_chars"], 900, "{shown}");
}

#[test]
fn a_worker_reads_any_output_in_full() {
    let mut w = world();
    w.spawn_plain("own", "Keep a report\n");
    let other = w.add("beta", "Elsewhere");
    let stored = w.ok(
        "item_output_add",
        &json!({ "id": other, "kind": "note", "title": "Theirs", "body": "full text" }),
    );
    let id = stored["output"]["id"].as_i64().unwrap();
    let (is_error, text) = w.worker_tool("demo-own", "item_output_show", &json!({ "id": id }));
    assert!(!is_error, "{text}");
    assert!(text.contains("full text"), "{text}");
}

#[test]
fn a_worker_stores_on_its_own_item_only() {
    let mut w = world();
    let own = w.spawn_plain("own", "Keep a report\n");
    let other = w.spawn_plain("other", "Another thing\n");
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "kind": "note", "title": "Mine", "body": "text" }),
    );
    assert!(!is_error, "{text}");
    let outputs = w.store.item_outputs(own).unwrap();
    assert_eq!(outputs.current.len(), 1, "stored on its own item");
    assert_eq!(
        outputs.current[0].task.as_deref(),
        Some("demo-own"),
        "attributed to the task"
    );
    assert_eq!(
        outputs.current[0].created_by, "demo-own",
        "created by the task name"
    );
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "id": own, "kind": "note", "title": "Again", "body": "text" }),
    );
    assert!(!is_error, "naming its own id is fine: {text}");
    let (is_error, text) = w.worker_tool(
        "demo-own",
        "item_output_add",
        &json!({ "id": other, "kind": "note", "title": "Theirs", "body": "text" }),
    );
    assert!(
        is_error && text.contains("does not work on item"),
        "another item is refused: {text}"
    );
    assert!(
        w.store.item_outputs(other).unwrap().current.is_empty(),
        "nothing stored on the other item"
    );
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
            Actor::Orchestrator,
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

#[test]
fn a_path_only_text_output_outside_brief_writable_is_refused() {
    let mut w = world();
    let id = w.add("beta", "Keep a report");
    let file = w.dir.path().join("report.md");
    std::fs::write(&file, "text").unwrap();
    let (is_error, text) = w.tool(
        "item_output_add",
        &json!({ "id": id, "kind": "report", "title": "R", "path": file.display().to_string().replace('\\', "/") }),
    );
    assert!(is_error && text.contains("brief_writable"), "{text}");
    assert!(
        w.store.item_outputs(id).unwrap().current.is_empty(),
        "nothing was stored"
    );
}

#[test]
fn a_path_only_plan_in_the_home_ideas_folder_is_stored_without_brief_writable() {
    let mut w = world();
    let id = w.add("beta", "Plan it");
    let dir = w.home.root().join("ideas");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{id}-plan-it.md"));
    std::fs::write(&file, "the plan text").unwrap();
    let (is_error, text) = w.tool(
        "item_output_add",
        &json!({ "id": id, "kind": "plan", "title": "P", "path": file.display().to_string().replace('\\', "/") }),
    );
    assert!(!is_error, "{text}");
    let outputs = w.store.item_outputs(id).unwrap().current;
    assert_eq!(outputs.len(), 1, "one output is stored");
    assert_eq!(outputs[0].body, "the plan text");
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

#[test]
fn a_worker_with_several_items_names_one_or_stores_on_the_live_one() {
    let mut w = world();
    let live = w.spawn_plain(
        "multi",
        "Work on a
",
    );
    let past = w.add("demo", "Also b");
    let never = w.add("demo", "Never touched");
    let task = w.store.find_task("demo-multi").unwrap().unwrap();
    w.store
        .count_respawn(past, None, task.id, Actor::Orchestrator)
        .unwrap();
    let items = w.store.task_items(task.id.0).unwrap();
    assert_eq!(items.live, vec![live], "one item is live");
    assert_eq!(items.past, vec![past], "the other is past");
    let store = |w: &mut World, args: Value| w.worker_tool("demo-multi", "item_output_add", &args);
    let (is_error, text) = store(
        &mut w,
        json!({ "kind": "note", "title": "Bare", "body": "x" }),
    );
    assert!(!is_error, "no id goes to the live item: {text}");
    assert_eq!(
        w.store.item_outputs(live).unwrap().current.len(),
        1,
        "stored on the live item"
    );
    let (is_error, text) = store(
        &mut w,
        json!({ "id": past, "kind": "note", "title": "Past", "body": "x" }),
    );
    assert!(!is_error, "naming the past item works: {text}");
    assert_eq!(
        w.store.item_outputs(past).unwrap().current.len(),
        1,
        "stored on the named item"
    );
    let (is_error, text) = store(
        &mut w,
        json!({ "id": live, "kind": "note", "title": "Live", "body": "x" }),
    );
    assert!(!is_error, "naming the live item works: {text}");
    let (is_error, text) = store(
        &mut w,
        json!({ "id": never, "kind": "note", "title": "Never", "body": "x" }),
    );
    assert!(
        is_error && text.contains("does not work on item"),
        "an item it never worked on is refused: {text}"
    );
    assert!(
        w.store.item_outputs(never).unwrap().current.is_empty(),
        "nothing stored on it"
    );
}

#[test]
fn a_worker_with_two_live_items_must_name_one() {
    let mut w = world();
    let first = w.spawn_plain(
        "pair",
        "Work on a
",
    );
    let second = w.add("demo", "Second");
    let task = w.store.find_task("demo-pair").unwrap().unwrap();
    w.store
        .move_backlog_item(
            second,
            &headwork_store::BacklogMove {
                link: Some(task.id),
                ..headwork_store::BacklogMove::new(
                    headwork_core::backlog::Target::InProgress,
                    headwork_core::backlog::BacklogActor::Orchestrator,
                    Actor::Orchestrator,
                    true,
                )
                .with_via(headwork_core::backlog::MoveVia::Spawn)
            },
        )
        .unwrap();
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
        assert!(!is_error, "naming either works: {text}");
        assert_eq!(
            w.store.item_outputs(item).unwrap().current.len(),
            1,
            "stored on item {item}"
        );
    }
}

#[test]
fn a_null_meta_is_treated_as_absent() {
    let mut w = world();
    let id = w.add("beta", "Keep a note");
    let (is_error, text) = w.tool(
        "item_output_add",
        &json!({ "id": id, "kind": "note", "title": "N", "body": "b", "meta": null }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(
        w.store.item_outputs(id).unwrap().current[0].meta,
        json!({}),
        "no meta stored"
    );
}

#[test]
fn the_orchestrator_marks_results_read_and_unread_and_a_worker_cannot() {
    let mut w = world();
    let own = w.spawn_plain("own", "Explore it\n");
    let done = w.add("demo", "Explored");
    w.ok("backlog_done", &json!({ "id": done, "note": "finished" }));
    w.ok(
        "item_output_add",
        &json!({ "id": done, "kind": "report", "title": "Findings", "body": "text" }),
    );
    assert_eq!(w.store.unread_results().unwrap().len(), 1, "unread");
    let read = w.ok("item_read", &json!({ "id": done }));
    assert_eq!(read["read"], json!([done]));
    assert!(w.store.unread_results().unwrap().is_empty(), "read");
    let unread = w.ok("item_unread", &json!({ "id": done }));
    assert_eq!(unread["unread"], json!([done]));
    assert_eq!(w.store.unread_results().unwrap().len(), 1, "unread again");
    let all = w.ok("item_read", &json!({ "all": true }));
    assert_eq!(all["read"], json!([done]));
    let (is_error, _) = w.tool("item_read", &json!({}));
    assert!(is_error, "an id or all is required");
    let (is_error, _) = w.tool("item_unread", &json!({ "id": 9999 }));
    assert!(is_error, "an unknown item");
    for name in ["item_read", "item_unread"] {
        let (is_error, text) = w.worker_tool("demo-own", name, &json!({ "id": own }));
        assert!(is_error, "{name}: {text}");
    }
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
            Actor::Orchestrator,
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
    assert!(is_error && text.contains("a lead's"), "{text}");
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
