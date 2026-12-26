//! An improvement loop's cycles as its session and the user meet them: the `loop_cycle` tool through the MCP server, and the
//! ask of a stopped loop through the hooks, against a temporary home, the fake host and an in-process store.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::hook::{GitProbe, HookEnv, HookEvent, run_hook};
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork::ops::waiting::FakeSlots;
use headwork_adapters::git::{FakeGit, PrInfo, PrState};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BlockReason, ItemStatus, LoopSpec, MoveVia, Target,
};
use headwork_core::{Actor, Config, Role};
use headwork_store::{BacklogMove, NewSession, Store, TaskId};
use serde_json::{Value, json};

const SESSION: &str = "session-loop";
const EXE: &str = "S:/bin/headwork.exe";

#[derive(Debug)]
struct NoGit;

impl GitProbe for NoGit {
    fn branch(&self, _dir: &str) -> Option<String> {
        None
    }

    fn remotes(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    fn pr_merged(&self, _url: &str) -> Result<bool, String> {
        Ok(false)
    }
}

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    prs: FakeGit,
    slots: FakeSlots,
    task: TaskId,
    item: i64,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world(limits: &str, spec: Option<LoopSpec>) -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[loop]\n{limits}\n\n[project.demo]\nmain = \"{main_text}\"\n\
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
    let task = store
        .create_task(
            &config,
            &headwork_store::NewTask {
                loop_spec: spec,
                request: headwork_core::TaskRequest {
                    project: headwork_core::ProjectName::new("demo").unwrap(),
                    slug: headwork_core::Slug::new("loop").unwrap(),
                    kind: "work".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Auto,
                },
                brief_path: "brief.md".to_owned(),
                depends_on: None,
                permission_mode: headwork_core::PermissionMode::Auto,
                shape: headwork_core::TaskShape::Lead,
                holds: headwork_core::backlog::TaskHolds::default(),
            },
            Actor::User,
        )
        .unwrap()
        .id;
    let draft = BacklogDraft {
        owner: BacklogOwner::Agent,
        ..BacklogDraft::from_line("demo", "Improve")
    };
    let item = store.add_backlog_item(&draft, Actor::User).unwrap().id;
    let start = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    store.move_backlog_item(item, &start).unwrap();
    store
        .record_session(
            &NewSession {
                id: SESSION.to_owned(),
                task_id: Some(task),
                role: Role::Worker,
                rc_name: "demo-loop".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Hook,
        )
        .unwrap();
    World {
        home,
        config,
        store,
        host: FakeHost::new(),
        prs: FakeGit::new(),
        slots: FakeSlots::hook_of_claude(false),
        task,
        item,
        dir,
    }
}

fn spec() -> LoopSpec {
    LoopSpec::new("fewer spawns", None, None).unwrap()
}

impl World {
    fn rpc(&mut self, method: &str, params: &Value) -> Value {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::Worker,
        };
        let identity = Identity::recorded(SESSION.to_owned(), Role::Worker);
        let message = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
        let reply = Server::new(&mut self.store, env, &self.prs, identity)
            .handle(&message)
            .unwrap();
        reply["result"].clone()
    }

    fn cycle(&mut self, arguments: &Value) -> (bool, String) {
        let result = self.rpc(
            "tools/call",
            &json!({ "name": "loop_cycle", "arguments": arguments }),
        );
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"].as_bool().unwrap(), text)
    }

    fn start(&mut self) -> (bool, String) {
        self.cycle(&json!({
            "action": "start", "pick": "cache the build", "why": "it is slow", "skipped": ["rewrite it", "wait"],
        }))
    }

    fn fail(&mut self, times: u32) {
        for _ in 0..times {
            assert!(!self.start().0, "start");
            let (refused, text) = self.cycle(&json!({ "action": "end", "outcome": "failed" }));
            assert!(!refused, "{text}");
        }
    }

    fn pr(&self, number: i64, state: PrState) -> String {
        let url = format!("https://github.com/acme/demo/pull/{number}");
        self.prs.set(
            &format!("pr-{number}"),
            PrInfo {
                repo: "acme/demo".to_owned(),
                number,
                url: url.clone(),
                state,
                created_at: None,
                facts: headwork_core::PrFacts::default(),
            },
        );
        url
    }

    fn answer(&mut self, header: &str, question: &str, answer: &str) -> String {
        let temp = self.dir.path().join("temp");
        let env = HookEnv {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            git: &NoGit,
            prs: &self.prs,
            exe: Path::new(EXE),
            temp: &temp,
            slots: &self.slots,
        };
        let input = json!({
            "tool_name": "AskUserQuestion",
            "tool_input": { "questions": [{
                "question": question, "header": header, "multiSelect": false,
                "options": [{ "label": "One", "description": "d" }, { "label": "Two", "description": "d" }],
            }] },
            "tool_response": { "answers": { question: answer } },
        });
        let reply = run_hook(
            &mut self.store,
            &env,
            HookEvent::PostToolUse,
            SESSION,
            &input,
        )
        .unwrap();
        reply.stdout.unwrap_or_default()
    }

    fn question(&self) -> String {
        self.store
            .loop_stop(self.task, self.config.improvement)
            .unwrap()
            .unwrap()
            .question()
    }

    fn block_reason(&self) -> Option<BlockReason> {
        let item = self.store.backlog_item(self.item).unwrap();
        item.draft.status.block().map(|block| block.reason)
    }

    fn cycles(&self) -> usize {
        self.store.loop_cycles(self.item).unwrap().len()
    }
}

#[test]
fn only_a_loop_task_has_the_tool() {
    for (loop_spec, expected) in [(Some(spec()), true), (None, false)] {
        let mut w = world("", loop_spec);
        let listed = w.rpc("tools/list", &json!({}));
        let has = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "loop_cycle");
        assert_eq!(has, expected, "listed");
        let (refused, text) = w.start();
        assert_eq!(!refused, expected, "{text}");
    }
}

#[test]
fn two_cycles_are_recorded_and_a_third_is_refused_over_the_daily_cap() {
    let mut w = world("max_cycles_per_day = 2", Some(spec()));
    let (refused, text) = w.start();
    assert!(!refused && text.contains("fewer spawns"), "{text}");
    let url = w.pr(1, PrState::Open);
    let merged = json!({ "action": "end", "outcome": "merged", "pr": url });
    let (refused, text) = w.cycle(&merged);
    assert!(refused && text.contains("not merged"), "{text}");
    w.pr(1, PrState::Merged);
    let (refused, text) = w.cycle(&merged);
    assert!(!refused, "{text}");
    w.fail(1);
    let (refused, text) = w.start();
    assert!(
        refused && text.contains("2 cycle(s) started in the last 24 hours"),
        "{text}"
    );
    assert_eq!(w.cycles(), 2, "two rows");
    assert_eq!(w.block_reason(), None, "the day's cap needs no user");
    let outputs = w.store.item_outputs(w.item).unwrap().current;
    let bodies: Vec<&str> = outputs.iter().map(|output| output.body.as_str()).collect();
    assert_eq!(
        bodies,
        [
            "Cycle 2: cache the build because it is slow, skipped rewrite it; wait; outcome failed",
            "Cycle 1: cache the build because it is slow, skipped rewrite it; wait; outcome merged \
             https://github.com/acme/demo/pull/1",
        ]
    );
}

#[test]
fn a_pull_request_the_host_calls_merged_no_longer_holds_the_loop() {
    let mut w = world("", Some(spec()));
    let url = w.pr(3, PrState::Open);
    let pr = headwork_store::PrSeen {
        repo: "acme/demo",
        number: 3,
        url: &url,
        state: "open",
    };
    w.store.record_pr(w.task, &pr, Actor::Worker).unwrap();
    let (refused, text) = w.start();
    assert!(refused && text.contains("is still open"), "{text}");
    w.pr(3, PrState::Merged);
    let (refused, text) = w.start();
    assert!(!refused, "{text}");
}

#[test]
fn a_fail_streak_blocks_the_item_and_only_the_users_go_on_clears_it() {
    let mut w = world("max_failed = 2", Some(spec()));
    w.fail(2);
    let (refused, text) = w.start();
    let question = w.question();
    assert!(refused && text.contains(&question), "{text}");
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "blocked");

    w.rpc(
        "tools/call",
        &json!({ "name": "item_unblock", "arguments": {} }),
    );
    assert_eq!(w.block_reason(), None, "the worker may unblock its item");
    assert!(w.start().0, "but the stop stands");
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "again");

    for (question, answer) in [
        ("Shall I carry on?", "Go on (Recommended)"),
        (question.as_str(), "let me think"),
    ] {
        let told = w.answer("Loop", question, answer);
        assert!(told.contains("stopped"), "{told}");
        assert!(w.start().0, "{answer}");
    }
    let told = w.answer("Loop", &question, "Go on (Recommended)");
    assert!(told.contains("go on"), "{told}");
    assert_eq!(w.block_reason(), None, "unblocked");
    let (refused, text) = w.start();
    assert!(!refused, "{text}");
    assert_eq!(w.cycles(), 3, "the third cycle runs");
}

#[test]
fn another_goal_is_taken_only_after_the_user_chose_to_change_it() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    assert!(w.start().0, "stopped");
    let goal = |w: &World| {
        let spec = w.store.task(w.task).unwrap().loop_spec.unwrap();
        spec.goal().to_owned()
    };
    w.answer("Loop goal", "Which goal?", "Smaller binary");
    assert_eq!(goal(&w), "fewer spawns", "not asked for");
    let question = w.question();
    w.answer("Loop", &question, "Change the goal");
    assert!(w.start().0, "still stopped");
    let told = w.answer("Loop goal", "Which goal?", "Smaller binary (Recommended)");
    assert!(told.contains("Smaller binary"), "{told}");
    assert_eq!(goal(&w), "Smaller binary");
    let (refused, text) = w.start();
    assert!(!refused && text.contains("Smaller binary"), "{text}");
}

#[test]
fn the_ask_releases_the_loop() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    w.start();
    let question = w.question();
    let told = w.answer("Loop", &question, "Release the loop");
    assert!(told.contains("released"), "{told}");
    assert!(!w.store.task(w.task).unwrap().keep, "released");
    let status = w.store.backlog_item(w.item).unwrap().draft.status.kind();
    assert_eq!(status, ItemStatus::InProgress, "for `done` to finish");
    let (refused, text) = w.start();
    assert!(refused && text.contains("released"), "{text}");
}

#[test]
fn the_users_unblock_lets_the_loop_go_on() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    w.start();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    headwork::ops::backlog::unblock(&mut w.store, &env, w.item).unwrap();
    let (refused, text) = w.start();
    assert!(!refused, "{text}");
}
