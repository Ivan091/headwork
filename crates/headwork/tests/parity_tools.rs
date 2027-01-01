//! The desk's and console's tools that close the gaps between the command line and the tools
//! (`docs/decisions/2027-01-01-cli-and-mcp-parity.md`).

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::TerminalHost as _;
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::OutputKind;
use headwork_core::{Actor, Config, Role};
use headwork_store::{
    BacklogFilter, NewJob, NewOutput, NewPr, NewSession, PrSeen, SeenComment, Store,
};
use serde_json::{Value, json};

mod common;

const CONSOLE: &str = "console-session";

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
    world_at("home")
}

fn world_at(home_folder: &str) -> World {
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
    let home = Home::at(Some(dir.path().join(home_folder)))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    std::fs::write(home.config_path(), text).unwrap();
    store
        .record_session(
            &NewSession {
                id: CONSOLE.to_owned(),
                task_id: None,
                role: Role::Console,
                rc_name: CONSOLE.to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Hook,
        )
        .unwrap();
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
    fn call(&mut self, name: &str, arguments: &Value) -> (bool, String) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments } });
        let result = Server::new(
            &mut self.store,
            env,
            &self.git,
            Identity::recorded(CONSOLE, Role::Console),
        )
        .handle(&message)
        .unwrap()["result"]
            .clone();
        (
            result["isError"].as_bool().unwrap(),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn ok(&mut self, name: &str, arguments: &Value) -> String {
        let (is_error, text) = self.call(name, arguments);
        assert!(!is_error, "{name} {arguments}: {text}");
        text
    }

    fn json(&mut self, name: &str, arguments: &Value) -> Value {
        serde_json::from_str(&self.ok(name, arguments)).unwrap()
    }

    fn refused(&mut self, name: &str, arguments: &Value, why: &str) {
        let (is_error, text) = self.call(name, arguments);
        assert!(is_error && text.contains(why), "{name} {arguments}: {text}");
    }

    fn add(&mut self, text: &str) -> i64 {
        self.ok(
            "backlog_add",
            &json!({ "project": "demo", "text": text, "start": "idea" }),
        );
        self.store
            .backlog_items(&BacklogFilter::default())
            .unwrap()
            .iter()
            .map(|item| item.id)
            .max()
            .unwrap()
    }

    fn task(&mut self, slug: &str) -> headwork_store::Task {
        self.task_of(slug, "task")
    }

    fn task_of(&mut self, slug: &str, kind: &str) -> headwork_store::Task {
        self.store
            .create_task(
                &self.config,
                &headwork_store::NewTask {
                    loop_spec: None,
                    request: headwork_core::TaskRequest {
                        project: headwork_core::ProjectName::new("demo").unwrap(),
                        slug: headwork_core::Slug::new(slug).unwrap(),
                        kind: kind.to_owned(),
                        model: Some(headwork_core::Model::Sonnet),
                        effort: None,
                        in_main: false,
                        keep: false,
                        close: headwork_core::CloseMode::Confirm,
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
}

#[test]
fn board_adds_the_columns_and_gates_on_request_and_carries_what_the_pause_holds() {
    let mut w = world();
    w.add("Sort the shelves");
    let plain = w.json("board", &json!({}));
    assert!(plain.get("columns").is_none(), "only on request: {plain}");
    assert!(
        plain.get("gate_status").is_none(),
        "only on request: {plain}"
    );
    assert_eq!(plain["dispatch_waiting"]["queued"], 0, "{plain}");
    assert!(plain.get("dispatch").is_some(), "the switch: {plain}");
    let full = w.json("board", &json!({ "items": true, "gates": true }));
    let columns = full["columns"].as_str().unwrap();
    assert!(columns.contains("Sort the shelves"), "{columns}");
    assert!(full["gate_status"].get("classes").is_some(), "{full}");
}

#[test]
fn comment_list_gives_the_counting_comments_of_a_task_and_all_adds_the_rest() {
    let mut w = world();
    let task = w.task("talk");
    let pr = NewPr {
        repo: "acme/demo".to_owned(),
        number: 1,
        url: "https://github.com/acme/demo/pull/1".to_owned(),
    };
    w.store
        .record_report(task.id, "s", "review", "opened", &[], Some(&pr))
        .unwrap();
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo: &pr.repo,
                number: 1,
                url: &pr.url,
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
    let row = w.store.prs_to_poll(36500).unwrap()[0].pr_id;
    for (gh_id, counting) in [
        ("IC_1", headwork_core::pr_comments::Counting::Counts),
        ("IC_2", headwork_core::pr_comments::Counting::Marked),
    ] {
        w.store
            .record_pr_comment(
                row,
                &SeenComment {
                    gh_id,
                    database_id: Some(1),
                    kind: headwork_core::pr_comments::CommentKind::Issue,
                    thread_id: None,
                    resolved: false,
                    author: "someone",
                    body: "please rename",
                    path: None,
                    line: None,
                    created_at: "2026-12-01T10:00:00Z",
                    edited_at: None,
                    review_id: None,
                    counting,
                },
                Actor::Tick,
            )
            .unwrap();
    }
    let counting = w.json("comment_list", &json!({ "task": "demo-talk" }));
    assert_eq!(counting.as_array().unwrap().len(), 1, "{counting}");
    assert_eq!(counting[0]["body"], "please rename", "{counting}");
    let all = w.json("comment_list", &json!({ "all": true }));
    assert_eq!(all.as_array().unwrap().len(), 2, "{all}");
    w.refused(
        "comment_list",
        &json!({ "task": "demo-none" }),
        "no task named",
    );
}

#[test]
fn review_show_without_a_review_is_the_yield_report() {
    let mut w = world();
    let report = w.json("review_show", &json!({ "since": "7d" }));
    assert!(report.get("levels").is_some(), "{report}");
    w.refused(
        "review_show",
        &json!({ "review": 1, "since": "7d" }),
        "one of them",
    );
}

#[test]
fn migrate_list_lists_and_shows_one_note_by_name() {
    let mut w = world();
    let listed = w.json("migrate_list", &json!({ "fetch": false }));
    assert!(listed.is_object(), "{listed}");
    w.refused("migrate_list", &json!({ "note": "demo/none" }), "none");
}

#[test]
fn backlog_done_then_unread_is_what_backlog_list_unread_finds() {
    let mut w = world();
    let first = w.add("Paint the fence");
    let second = w.add("Fix the gate");
    let done = w.ok("backlog_done", &json!({ "id": first, "note": "painted" }));
    assert!(done.contains(&format!("#{first}")), "{done}");
    let explorer = w.task_of("explorer", "explore");
    w.store
        .add_output(
            &NewOutput {
                item_id: first,
                task_id: Some(explorer.id.0),
                kind: OutputKind::Report,
                title: "findings",
                body: "all of it",
                url: None,
                path: None,
                meta: None,
                created_by: "explorer",
            },
            Actor::User,
        )
        .unwrap();
    w.ok("backlog_read", &json!({ "id": first, "unread": true }));
    let unread = w.ok("backlog_list", &json!({ "unread": true }));
    assert!(unread.contains("Paint the fence"), "{unread}");
    assert!(!unread.contains("Fix the gate"), "{unread}");
    w.refused("backlog_done", &json!({ "id": first }), "done");
    assert_ne!(first, second, "two items");
}

#[test]
fn backlog_relate_takes_one_relation() {
    let mut w = world();
    let first = w.add("Paint the fence");
    let second = w.add("Fix the gate");
    w.ok(
        "backlog_relate",
        &json!({ "id": first, "see_also": second }),
    );
    for id in [first, second] {
        let item = w.store.backlog_item(id).unwrap();
        assert_eq!(item.draft.notes.len(), 1, "a note on #{id}");
    }
    w.refused("backlog_relate", &json!({ "id": first }), "one of");
    w.refused(
        "backlog_relate",
        &json!({ "id": first, "see_also": second, "duplicate_of": second }),
        "one of",
    );
}

#[test]
fn backlog_depend_installed_has_the_command_s_refusal() {
    let mut w = world();
    let first = w.add("Paint the fence");
    let second = w.add("Fix the gate");
    w.refused(
        "backlog_depend",
        &json!({ "id": first, "on": [second], "installed": true }),
        "install",
    );
    assert!(
        w.store
            .backlog_item(first)
            .unwrap()
            .draft
            .status
            .kind()
            .is_open(),
        "still open"
    );
    w.ok("backlog_depend", &json!({ "id": first, "on": [second] }));
}

#[test]
fn backlog_block_takes_paused_and_unblock_resumes() {
    let mut w = world();
    let id = w.add("Paint the fence");
    w.ok(
        "backlog_block",
        &json!({ "id": id, "reason": "paused", "note": "after the summer" }),
    );
    let blocked = w.ok("backlog_list", &json!({ "status": "blocked" }));
    assert!(blocked.contains("Paint the fence"), "{blocked}");
    w.ok("backlog_unblock", &json!({ "id": id }));
    let blocked = w.ok("backlog_list", &json!({ "status": "blocked" }));
    assert!(!blocked.contains("Paint the fence"), "{blocked}");
}

#[test]
fn the_task_tools_take_a_name_as_well_as_a_row_id() {
    let mut w = world();
    let kept = w.task("shop");
    let dropped = w.task("shed");
    let cancelled = w.task("barn");
    w.ok("task_keep", &json!({ "task": "demo/shop" }));
    assert!(w.store.task(kept.id).unwrap().keep, "kept by name");
    w.ok("task_drop", &json!({ "task": "demo-shed" }));
    assert_eq!(
        w.store.task(dropped.id).unwrap().state,
        headwork_core::TaskState::Closed,
        "dropped"
    );
    w.ok(
        "task_cancel",
        &json!({ "task": cancelled.id.0.to_string() }),
    );
    assert_eq!(
        w.store.task(cancelled.id).unwrap().state,
        headwork_core::TaskState::Closed,
        "by id text"
    );
    for tool in ["task_close", "task_keep", "task_drop", "task_cancel"] {
        w.refused(tool, &json!({ "task": "demo-none" }), "no task named");
    }
}

#[test]
fn job_forget_is_the_desk_s_too() {
    let mut w = world();
    let argv = ["render".to_owned()];
    let id = w
        .store
        .register_job(
            &NewJob {
                task_id: None,
                session_id: None,
                project: "demo",
                label: "render",
                park_policy: headwork_core::config::ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "render.log",
            },
            Actor::User,
        )
        .unwrap();
    let text = w.ok("job_forget", &json!({ "id": id, "reason": "ended unseen" }));
    assert!(text.contains("ended unseen"), "{text}");
    assert!(w.store.open_jobs(None).unwrap().is_empty(), "over");
}

#[test]
fn config_show_has_the_origin_defaults_and_projects_views() {
    let mut w = world();
    let origin = w.ok("config_show", &json!({ "origin": true }));
    assert!(origin.contains("\tfile\t"), "{origin}");
    let defaults = w.ok("config_show", &json!({ "defaults": true }));
    assert!(defaults.contains("\tdefault\t"), "{defaults}");
    let projects = w.json("config_show", &json!({ "projects": true }));
    assert_eq!(projects[0]["name"], "demo", "{projects}");
    w.refused(
        "config_show",
        &json!({ "origin": true, "defaults": true }),
        "one of",
    );
}

#[test]
fn desk_open_and_console_open_pass_the_model_and_effort_on() {
    let mut w = world();
    for tool in ["desk_open", "console_open"] {
        w.ok(tool, &json!({ "model": "sonnet", "effort": "low" }));
    }
    let panes = w.host.panes().unwrap();
    assert_eq!(panes.len(), 2, "{panes:?}");
    for pane in panes {
        assert!(
            pane.command.contains("--model sonnet") && pane.command.contains("--effort low"),
            "{}",
            pane.command
        );
    }
    w.refused("desk_open", &json!({ "model": "gpt" }), "gpt");
}

#[test]
fn status_with_sessions_is_what_control_list_gives() {
    let mut w = world();
    let status = w.json("status", &json!({ "sessions": true }));
    assert!(status.is_object(), "{status}");
    w.refused(
        "status",
        &json!({ "sessions": true, "all": true }),
        "drop `all`",
    );
}

#[test]
fn doctor_does_not_run_over_a_sandbox_home() {
    let mut w = world_at("target/headwork-dev/demo");
    w.refused("doctor", &json!({}), "sandbox");
}

#[test]
fn limit_shows_sets_and_clears() {
    let mut w = world();
    let set = w.ok("limit", &json!({ "column": "in_progress", "limit": 3 }));
    assert_eq!(set, "in_progress: limit 3");
    let shown = w.ok("limit", &json!({}));
    assert!(shown.contains("limit 3"), "{shown}");
    let cleared = w.ok("limit", &json!({ "column": "in_progress", "clear": true }));
    assert_eq!(cleared, "in_progress: limit cleared");
    for arguments in [
        json!({ "column": "in_progress" }),
        json!({ "limit": 2 }),
        json!({ "column": "in_progress", "limit": 2, "clear": true }),
    ] {
        w.refused("limit", &arguments, "give nothing");
    }
    w.refused(
        "limit",
        &json!({ "column": "in_progress", "limit": 0 }),
        "at least 1",
    );
}

#[test]
fn log_with_shadow_is_the_shadow_report() {
    let mut w = world();
    let report = w.json("log", &json!({ "shadow": true, "since": "7d" }));
    assert!(report.is_object(), "{report}");
    w.refused("log", &json!({ "since": "7d" }), "shadow: true");
    w.refused(
        "log",
        &json!({ "shadow": true, "limit": 5 }),
        "`since` only",
    );
}

#[test]
fn usage_takes_the_command_s_flags_and_refuses_its_conflicts() {
    let mut w = world();
    let read = w.json("usage", &json!({ "backfill": true, "gaps": true }));
    assert!(
        read.get("ingest").is_some() && read.get("gaps").is_some(),
        "{read}"
    );
    let stored = w.json("usage", &json!({ "no_read": true }));
    assert!(stored["ingest"].is_null(), "{stored}");
    let stalls = w.json("usage", &json!({ "stalls": true }));
    assert!(stalls.is_object(), "{stalls}");
    w.refused(
        "usage",
        &json!({ "no_read": true, "backfill": true }),
        "give one",
    );
    for other in ["backfill", "gaps", "unmanaged"] {
        w.refused("usage", &json!({ "stalls": true, other: true }), "`stalls`");
    }
}

#[test]
fn numbers_reports_and_records_the_last_week_on_an_item() {
    let mut w = world();
    let report = w.ok("numbers", &json!({ "no_read": true }));
    assert!(!report.is_empty(), "the markdown report");
    let id = w.add("Weekly numbers");
    let stored = w.ok("numbers", &json!({ "record": id }));
    assert!(stored.contains(&format!("on #{id}")), "{stored}");
    assert_eq!(
        w.store.item_outputs(id).unwrap().current.len(),
        1,
        "one note"
    );
}

#[test]
fn a_worker_asking_for_the_columns_and_gates_gets_neither() {
    let mut w = world();
    w.add("Sort the shelves");
    let task = w.task("shop");
    w.store
        .record_session(
            &NewSession {
                id: "worker-session".to_owned(),
                task_id: Some(task.id),
                role: Role::Worker,
                rc_name: "worker-session".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Hook,
        )
        .unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "board", "arguments": { "items": true, "gates": true } } });
    let reply = Server::new(
        &mut w.store,
        env,
        &w.git,
        Identity::recorded("worker-session", Role::Worker),
    )
    .handle(&message)
    .unwrap()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let board: Value = serde_json::from_str(&reply).unwrap();
    assert!(board.get("columns").is_none(), "{board}");
    assert!(board.get("gate_status").is_none(), "{board}");
    assert!(!reply.contains("Sort the shelves"), "{reply}");
}
