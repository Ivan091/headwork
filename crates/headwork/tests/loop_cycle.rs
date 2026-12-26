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
use headwork_core::lifecycle::{SessionFacts, Trigger};
use headwork_core::loop_cycle::{LOOP_OPTIONS, LOST_PR_OPTIONS, lost_pr_question};
use headwork_core::numbers::LoopFigures;
use headwork_core::usage::UsageConfig;
use headwork_core::{Actor, Config, Role};
use headwork_store::{BacklogMove, EVENT_LOOP_CYCLE_REFUSED, NewSession, PrSeen, Store, TaskId};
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
    common::git(
        &main,
        &["remote", "add", "origin", "git@github.com:acme/demo.git"],
    );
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
    let task = new_task(
        &mut store,
        &config,
        "loop",
        headwork_core::TaskShape::Lead,
        spec,
    );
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

fn new_task(
    store: &mut Store,
    config: &Config,
    slug: &str,
    shape: headwork_core::TaskShape<TaskId>,
    loop_spec: Option<LoopSpec>,
) -> TaskId {
    let new = headwork_store::NewTask {
        loop_spec,
        request: headwork_core::TaskRequest {
            project: headwork_core::ProjectName::new("demo").unwrap(),
            slug: headwork_core::Slug::new(slug).unwrap(),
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
        shape,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    store.create_task(config, &new, Actor::User).unwrap().id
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

    fn host_says(&self, number: i64, state: PrState) -> String {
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

    /// An open pull request of `task`, reported and known to the host.
    fn open_pr(&mut self, task: TaskId, number: i64) -> String {
        let url = self.host_says(number, PrState::Open);
        let pr = PrSeen {
            repo: "acme/demo",
            number,
            url: &url,
            state: "open",
        };
        self.store.record_pr(task, &pr, Actor::Worker).unwrap();
        url
    }

    fn part(&mut self) -> TaskId {
        let shape = headwork_core::TaskShape::Part { parent: self.task };
        new_task(&mut self.store, &self.config, "loop-part", shape, None)
    }

    fn answer(&mut self, header: &str, question: &str, answer: &str) -> String {
        self.answer_of(header, question, &LOOP_OPTIONS, answer)
    }

    fn answer_of(
        &mut self,
        header: &str,
        question: &str,
        options: &[&str],
        answer: &str,
    ) -> String {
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
        let options: Vec<Value> = options
            .iter()
            .map(|label| json!({ "label": label, "description": "d" }))
            .collect();
        let input = json!({
            "tool_name": "AskUserQuestion",
            "tool_input": { "questions": [{
                "question": question, "header": header, "multiSelect": false, "options": options,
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

    /// The stop's question; the loop has to be refused with it first.
    fn question(&self) -> String {
        let now = self.store.standing_loop_stop(self.task).unwrap().unwrap();
        now.stop.question(now.item)
    }

    fn stop(&mut self) -> String {
        let (refused, text) = self.start();
        let question = self.question();
        assert!(refused && text.contains(&question), "{text}");
        question
    }

    fn unblock_as(&mut self, actor: Actor) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor,
        };
        headwork::ops::backlog::unblock(&mut self.store, &env, self.item).unwrap();
    }

    /// Moves the task to working, as its session's start does.
    fn work(&mut self) {
        self.store.start_task(self.task, Actor::User).unwrap();
        let started = Trigger::SessionStarted(SessionFacts {
            session_matches: true,
            launcher_alive: true,
        });
        self.store
            .transition(self.task, &started, Actor::Hook)
            .unwrap();
    }

    fn goal(&self) -> String {
        let spec = self.store.task(self.task).unwrap().loop_spec.unwrap();
        spec.goal().to_owned()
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
        assert_eq!(text.contains("your task runs none"), !expected, "{text}");
    }
}

#[test]
fn two_cycles_are_recorded_and_a_third_is_refused_over_the_daily_cap() {
    let mut w = world("max_cycles_per_day = 2", Some(spec()));
    let (refused, text) = w.start();
    assert!(!refused && text.contains("fewer spawns"), "{text}");
    let url = w.open_pr(w.task, 1);
    let merged = json!({ "action": "end", "outcome": "merged", "pr": url });
    let (refused, text) = w.cycle(&merged);
    assert!(refused && text.contains("not merged"), "{text}");
    w.host_says(1, PrState::Merged);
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
fn the_host_is_asked_about_every_pull_request_of_the_loop() {
    let mut w = world("", Some(spec()));
    let part = w.part();
    for (number, owner) in [(3, w.task), (4, part)] {
        w.open_pr(owner, number);
        let (refused, text) = w.start();
        assert!(refused && text.contains("is still open"), "{text}");
        w.host_says(number, PrState::Merged);
        let (refused, text) = w.start();
        assert!(!refused, "{text}");
        w.cycle(&json!({ "action": "end", "outcome": "abandoned" }));
    }
}

#[test]
fn no_cycle_starts_while_the_host_cannot_be_asked_about_an_open_pull_request() {
    let mut w = world("", Some(spec()));
    let part = w.part();
    w.open_pr(part, 4);
    w.prs.set_lookups_down(true);
    let (refused, text) = w.start();
    assert!(
        refused
            && text.contains("cannot tell whether")
            && text.contains("the pull requests of `demo-loop`"),
        "{text}"
    );
    assert_eq!(w.cycles(), 0, "nothing started");
    let filter = headwork_store::EventFilter {
        task: Some(w.task),
        limit: 50,
    };
    let events = w.store.events(filter).unwrap();
    let logged = events
        .iter()
        .filter(|event| event.kind == EVENT_LOOP_CYCLE_REFUSED);
    assert_eq!(logged.count(), 1, "the refusal is logged");
}

#[test]
fn a_pull_request_the_host_cannot_resolve_is_the_users_to_count_as_closed() {
    let mut w = world("", Some(spec()));
    let part = w.part();
    let url = w.open_pr(part, 4);
    w.prs.lose(&url);
    let question = lost_pr_question(w.item, std::slice::from_ref(&url));
    let (refused, text) = w.start();
    assert!(refused && text.contains(&question), "{text}");
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "blocked");

    let close = "Count it as closed (Recommended)";
    w.answer_of("Loop PR", "Is it over?", &LOST_PR_OPTIONS, close);
    w.answer_of("Loop PR", &question, &[close, "Wait"], close);
    let told = w.answer_of("Loop PR", &question, &LOST_PR_OPTIONS, "let me log in");
    assert!(told.contains("still counts as it did"), "{told}");
    assert!(w.start().0, "nothing changed");

    let told = w.answer_of("Loop PR", &question, &LOST_PR_OPTIONS, close);
    assert!(told.contains("counts it as closed"), "{told}");
    assert_eq!(w.block_reason(), None, "unblocked");
    let (refused, text) = w.start();
    assert!(
        !refused,
        "a closed one the host cannot resolve holds nothing: {text}"
    );
}

#[test]
fn a_lost_pull_request_is_cleared_by_the_users_unblock_a_release_or_the_host_itself() {
    let lost = || {
        let mut w = world("", Some(spec()));
        let url = w.open_pr(w.task, 4);
        w.prs.lose(&url);
        assert!(w.start().0, "held");
        assert!(w.block_reason().is_some(), "blocked");
        (w, url)
    };
    let (mut w, _) = lost();
    w.unblock_as(Actor::User);
    let (refused, text) = w.start();
    assert!(!refused, "{text}");

    let (mut w, url) = lost();
    let question = lost_pr_question(w.item, std::slice::from_ref(&url));
    w.answer_of("Loop PR", &question, &LOST_PR_OPTIONS, "Release the loop");
    assert!(!w.store.task(w.task).unwrap().keep, "released");
    assert_eq!(w.block_reason(), None, "for `done` to finish");

    let (mut w, _) = lost();
    w.prs = FakeGit::new();
    w.host_says(4, PrState::Merged);
    let (refused, text) = w.start();
    assert!(!refused, "{text}");
    assert_eq!(w.block_reason(), None, "the start takes its block off");
}

impl World {
    fn done(&mut self) -> (bool, String) {
        self.store
            .record_report(self.task, SESSION, "done", "stopped", &[], None)
            .unwrap();
        let close = "Close it (Recommended)";
        self.answer_of("Close", "Close it?", &[close, "Keep it open"], close);
        let result = self.rpc(
            "tools/call",
            &json!({ "name": "done", "arguments": { "summary": "stopped" } }),
        );
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"].as_bool().unwrap(), text)
    }

    fn plain_lookup(&mut self) -> anyhow::Result<headwork::ops::prs::PrLookup> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::Tick,
        };
        let task = self.store.task(self.task)?;
        headwork::ops::prs::lookup(&mut self.store, &env, &self.prs, &task)
    }

    fn events_of(&self, kind: &str) -> usize {
        let filter = headwork_store::EventFilter {
            task: Some(self.task),
            limit: 200,
        };
        let events = self.store.events(filter).unwrap();
        events.iter().filter(|event| event.kind == kind).count()
    }

    fn write_off(&mut self, urls: &[String]) {
        self.store
            .hold_loop_on_lost_prs(self.task, urls, Actor::Worker)
            .unwrap();
        let question = lost_pr_question(self.item, urls);
        self.answer_of("Loop PR", &question, &LOST_PR_OPTIONS, LOST_PR_OPTIONS[0]);
    }
}

#[test]
fn a_lost_repository_neither_wedges_the_loop_nor_the_close_after_a_release() {
    for (answer, released) in [(LOST_PR_OPTIONS[0], false), (LOST_PR_OPTIONS[1], true)] {
        let mut w = world("", Some(spec()));
        w.work();
        let urls = [w.open_pr(w.task, 4), w.open_pr(w.task, 5)];
        w.prs.lose_repository("acme/demo");
        let question = lost_pr_question(w.item, &urls);
        let (refused, text) = w.start();
        assert!(refused && text.contains(&question), "{text}");
        assert_eq!(w.block_reason(), Some(BlockReason::Decision), "blocked");
        w.answer_of("Loop PR", &question, &LOST_PR_OPTIONS, answer);
        assert_eq!(w.block_reason(), None, "{answer}");
        assert_eq!(w.store.task(w.task).unwrap().keep, !released, "{answer}");
        let (refused, text) = if released { w.done() } else { w.start() };
        assert!(!refused, "{answer}: {text}");
    }
}

#[test]
fn a_release_at_a_stop_still_finds_a_way_out_of_a_lost_repository() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.work();
    w.fail(1);
    let url = w.open_pr(w.task, 4);
    w.prs.lose_repository("acme/demo");
    let stop = w.stop();
    w.answer("Loop", &stop, "Release the loop");
    let question = lost_pr_question(w.item, std::slice::from_ref(&url));
    let (refused, text) = w.done();
    assert!(refused && text.contains(&question), "{text}");
    let told = w.answer_of("Loop PR", &question, &LOST_PR_OPTIONS, LOST_PR_OPTIONS[0]);
    assert!(told.contains("call `done` again"), "{told}");
    let (refused, text) = w.done();
    assert!(!refused, "{text}");
}

#[test]
fn a_released_loop_with_only_its_repository_lost_is_told_the_way_out() {
    let mut w = world("", Some(spec()));
    w.work();
    w.store.clear_task_keep(w.task, "tab", Actor::User).unwrap();
    w.prs.lose_repository("acme/demo");
    let (refused, text) = w.done();
    assert!(
        refused && text.contains("headwork close demo-loop"),
        "{text}"
    );
    assert_eq!(
        w.block_reason(),
        None,
        "there is nothing to count as closed"
    );
}

#[test]
fn every_release_takes_the_loops_own_block_off() {
    use headwork::ops::standing::{ReleaseVia, release};
    for via in [ReleaseVia::Tab, ReleaseVia::Cli, ReleaseVia::Ask] {
        let mut w = world("max_failed = 1", Some(spec()));
        w.fail(1);
        w.stop();
        release(&mut w.store, Actor::User, w.task, via).unwrap();
        assert_eq!(w.block_reason(), None, "{}", via.as_str());
    }
}

#[test]
fn a_lost_repository_with_no_recorded_pull_request_warns_and_holds_nothing() {
    let mut w = world("", Some(spec()));
    w.prs.lose_repository("acme/demo");
    let (refused, text) = w.start();
    assert!(!refused && text.contains("nobody reported"), "{text}");
    assert_eq!(w.events_of("loop-repository-lost"), 1, "logged");
}

#[test]
fn a_plain_lookup_fails_on_what_the_host_cannot_resolve_unless_the_user_wrote_it_off() {
    let mut open = world("", Some(spec()));
    let url = open.open_pr(open.task, 4);
    open.prs.lose(&url);
    assert!(open.plain_lookup().is_err(), "recorded as open");

    let mut closed = world("", Some(spec()));
    closed.open_pr(closed.task, 4);
    closed.host_says(4, PrState::Closed);
    closed.plain_lookup().unwrap();
    closed.prs.lose_repository("acme/demo");
    assert!(closed.plain_lookup().is_err(), "closed by the host");

    let mut bare = world("", Some(spec()));
    bare.prs.lose_repository("acme/demo");
    assert!(bare.plain_lookup().is_err(), "the branch alone");

    let mut elsewhere = world("", Some(spec()));
    let url = "https://github.com/acme/other/pull/4".to_owned();
    let pr = PrSeen {
        repo: "acme/other",
        number: 4,
        url: &url,
        state: "open",
    };
    elsewhere
        .store
        .record_pr(elsewhere.task, &pr, Actor::Worker)
        .unwrap();
    elsewhere.write_off(&[url]);
    elsewhere.prs.lose_repository("acme/demo");
    assert!(
        elsewhere.plain_lookup().is_err(),
        "written off in another repository"
    );

    let mut fork = world("", Some(spec()));
    let url = "https://github.com/upstream/demo/pull/4".to_owned();
    let pr = PrSeen {
        repo: "upstream/demo",
        number: 4,
        url: &url,
        state: "open",
    };
    fork.store.record_pr(fork.task, &pr, Actor::Worker).unwrap();
    fork.write_off(&[url]);
    fork.prs.lose_repository("upstream/demo");
    assert!(
        fork.plain_lookup().is_ok(),
        "the host names the repository, whatever `origin` is"
    );

    let mut off = world("", Some(spec()));
    let url = off.open_pr(off.task, 4);
    off.write_off(&[url]);
    off.prs.lose_repository("acme/demo");
    for _ in 0..2 {
        let found = off.plain_lookup().unwrap();
        assert_eq!(found.end(), headwork_core::lifecycle::PrEnd::Closed);
    }
    assert_eq!(off.events_of("pr-lookup-past-lost"), 1, "logged once");
}

#[test]
fn a_written_off_pull_request_the_host_finds_open_again_holds_the_loop() {
    for typed in ["", "/"] {
        let mut w = world("", Some(spec()));
        let url = w.host_says(4, PrState::Open);
        let recorded = format!("{url}{typed}");
        let pr = PrSeen {
            repo: "acme/demo",
            number: 4,
            url: &recorded,
            state: "open",
        };
        w.store.record_pr(w.task, &pr, Actor::Worker).unwrap();
        w.write_off(&[recorded]);
        w.prs.answer_any_spelling();
        let (refused, text) = w.start();
        assert!(
            refused && text.contains("is still open"),
            "{typed:?}: {text}"
        );
    }
}

#[test]
fn a_lost_block_goes_once_the_host_finds_the_pull_request_open_again() {
    let mut w = world("", Some(spec()));
    let url = w.open_pr(w.task, 4);
    w.prs.lose(&url);
    w.start();
    assert!(w.block_reason().is_some(), "blocked");
    w.prs = FakeGit::new();
    w.host_says(4, PrState::Open);
    let (refused, text) = w.start();
    assert!(refused && text.contains("is still open"), "{text}");
    assert_eq!(w.block_reason(), None, "it is an ordinary open one now");
}

#[test]
fn an_answer_that_cannot_be_applied_is_told_and_the_ask_is_still_recorded() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    let question = w.stop();
    let ask = headwork_store::NewAsk {
        task_id: Some(w.task),
        session_id: Some(SESSION.to_owned()),
        kind: headwork_core::AskKind::Question,
        question: question.clone(),
        options: LOOP_OPTIONS.map(str::to_owned).to_vec(),
        header: Some("Loop".to_owned()),
    };
    w.store.open_ask(&ask, Actor::Hook).unwrap();
    let db = rusqlite::Connection::open(w.home.root().join("state.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER broken BEFORE UPDATE ON loop_cycles BEGIN SELECT RAISE(ABORT, 'broken'); END",
    )
    .unwrap();
    let told = w.answer("Loop", &question, "Go on (Recommended)");
    assert!(
        told.contains("could not be applied") && told.contains("broken"),
        "{told}"
    );
    assert!(
        w.store.open_ask_of(SESSION).unwrap().is_none(),
        "the ask is answered"
    );
    assert_eq!(
        w.block_reason(),
        Some(BlockReason::Decision),
        "still stopped"
    );
    db.execute_batch("DROP TRIGGER broken").unwrap();
    drop(db);
    let told = w.answer("Loop", &question, "Go on (Recommended)");
    assert!(told.contains("is unblocked"), "{told}");
}

#[test]
fn a_reported_url_in_another_spelling_does_not_hold_the_loop_after_the_merge() {
    let mut w = world("", Some(spec()));
    let url = w.host_says(5, PrState::Merged);
    for (spelling, state) in [(format!("{url}/"), "open"), (url, "merged")] {
        let pr = PrSeen {
            repo: "acme/demo",
            number: 5,
            url: &spelling,
            state,
        };
        w.store.record_pr(w.task, &pr, Actor::Worker).unwrap();
    }
    let (refused, text) = w.start();
    assert!(!refused, "{text}");
}

#[test]
fn a_stop_or_a_pause_is_told_without_asking_the_host() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    w.open_pr(w.task, 3);
    w.prs.set_lookups_down(true);
    w.stop();
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "blocked");
    w.store.pause_dispatch(None, Actor::User).unwrap();
    let (refused, text) = w.start();
    assert!(refused && text.contains("dispatch is paused"), "{text}");
}

#[test]
fn a_measured_loop_passes_its_metric_through_the_tool_and_stops_at_a_plateau() {
    let spec = LoopSpec::new("fewer spawns", None, Some("bash count.sh".to_owned())).unwrap();
    let mut w = world("plateau = 1", Some(spec));
    for (number, metric) in [(1, json!(9.5)), (2, json!(10))] {
        assert!(!w.start().0, "start");
        let url = w.open_pr(w.task, number);
        w.host_says(number, PrState::Merged);
        let mut end = json!({ "action": "end", "outcome": "merged", "pr": url });
        let (refused, text) = w.cycle(&end);
        assert!(refused && text.contains("bash count.sh"), "{text}");
        end["metric_value"] = json!("a lot");
        let (refused, text) = w.cycle(&end);
        assert!(refused && text.contains("metric_value"), "{text}");
        end["metric_value"] = metric;
        let (refused, text) = w.cycle(&end);
        assert!(!refused, "{text}");
    }
    let values: Vec<Option<f64>> = w
        .store
        .loop_cycles(w.item)
        .unwrap()
        .iter()
        .map(|cycle| cycle.metric_value)
        .collect();
    assert_eq!(values, [Some(9.5), Some(10.0)]);
    let question = w.stop();
    assert!(question.contains("best 9.5"), "{question}");
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "blocked");
}

#[test]
fn a_fail_streak_blocks_the_item_and_only_the_users_go_on_clears_it() {
    let mut w = world("max_failed = 2", Some(spec()));
    w.fail(2);
    let question = w.stop();
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "blocked");

    w.rpc(
        "tools/call",
        &json!({ "name": "item_unblock", "arguments": {} }),
    );
    assert_eq!(w.block_reason(), None, "the worker may unblock its item");
    assert!(w.start().0, "but the stop stands");
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "again");

    let go_on = "Go on (Recommended)";
    let told = [
        w.answer("Loop", "Shall I carry on?", go_on),
        w.answer_of("Loop", &question, &[go_on, "Stop for today"], go_on),
        w.answer("Loop", &question, "let me think"),
    ];
    for text in told {
        assert!(text.contains(&question), "asked again: {text}");
    }
    assert!(w.start().0, "nothing cleared it");
    let told = w.answer("Loop", &question, go_on);
    assert!(told.contains("is unblocked"), "{told}");
    assert_eq!(w.block_reason(), None, "unblocked");
    let (refused, text) = w.start();
    assert!(!refused, "{text}");
    assert_eq!(w.cycles(), 3, "the third cycle runs");
}

#[test]
fn a_pick_with_brackets_still_stops_the_loop() {
    let mut w = world("max_failed = 1", Some(spec()));
    let (refused, text) = w.cycle(&json!({
        "action": "start", "pick": "add #[inline] to hot paths", "why": "they are hot",
    }));
    assert!(!refused, "{text}");
    w.cycle(&json!({ "action": "end", "outcome": "failed" }));
    w.stop();
    assert_eq!(w.block_reason(), Some(BlockReason::Decision), "blocked");
}

#[test]
fn another_goal_is_taken_only_after_the_user_chose_to_change_it_at_this_stop() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    let question = w.stop();
    w.answer("Loop goal", "Which goal?", "Smaller binary");
    assert_eq!(w.goal(), "fewer spawns", "not asked for");
    w.answer("Loop", &question, "Change the goal");
    assert!(w.start().0, "still stopped");
    let told = w.answer("Loop goal", "Which goal?", "off");
    assert!(told.contains("`off` is no goal"), "{told}");
    assert!(told.contains("--loop off"), "{told}");
    assert_eq!(w.goal(), "fewer spawns", "off is no goal");
    assert!(w.start().0, "and the loop stays stopped");
    let told = w.answer("Loop goal", "Which goal?", "50% fewer spawns (Recommended)");
    assert!(told.contains("50% fewer spawns"), "{told}");
    assert_eq!(w.goal(), "50% fewer spawns");
    let (refused, text) = w.start();
    assert!(!refused && text.contains("50% fewer spawns"), "{text}");

    w.cycle(&json!({ "action": "end", "outcome": "failed" }));
    w.stop();
    w.answer("Loop goal", "Which goal?", "Smaller binary");
    assert_eq!(w.goal(), "50% fewer spawns", "the old choice is used up");
    assert!(w.start().0, "and the new stop stands");
}

#[test]
fn the_ask_releases_the_loop_even_when_the_stop_was_cleared_meanwhile() {
    for cleared in [false, true] {
        let mut w = world("max_failed = 1", Some(spec()));
        w.fail(1);
        let question = w.stop();
        if cleared {
            w.unblock_as(Actor::User);
            let told = w.answer("Loop", &question, "Go on (Recommended)");
            assert!(told.contains("cleared already"), "{told}");
        }
        let told = w.answer("Loop", &question, "Release the loop");
        assert!(told.contains("released"), "{told}");
        assert!(!w.store.task(w.task).unwrap().keep, "released");
        let status = w.store.backlog_item(w.item).unwrap().draft.status.kind();
        assert_eq!(status, ItemStatus::InProgress, "for `done` to finish");
        let (refused, text) = w.start();
        assert!(refused && text.contains("released"), "{text}");
    }
}

#[test]
fn the_users_unblock_of_the_stop_lets_the_loop_go_on() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    w.stop();
    w.unblock_as(Actor::User);
    let (refused, text) = w.start();
    assert!(!refused, "{text}");
}

#[test]
fn an_unblock_by_headwork_or_of_another_block_leaves_the_stop() {
    let mut w = world("max_failed = 1", Some(spec()));
    w.fail(1);
    w.stop();
    w.unblock_as(Actor::Tick);
    assert_eq!(w.block_reason(), None, "unblocked");
    assert!(w.start().0, "the tick clears no stop");

    w.rpc(
        "tools/call",
        &json!({ "name": "item_unblock", "arguments": {} }),
    );
    for reason in ["decision", "event"] {
        w.rpc(
            "tools/call",
            &json!({ "name": "item_block", "arguments": { "reason": reason, "note": "which colour?" } }),
        );
        let (_, text) = w.start();
        assert!(text.contains("already blocked"), "{text}");
        w.unblock_as(Actor::User);
        assert_eq!(w.block_reason(), None, "{reason} unblocked");
        let stop = w.store.standing_loop_stop(w.task).unwrap();
        assert!(stop.is_some(), "the user answered another question");
    }
}

impl World {
    /// What the `PreToolUse` hook answers a Bash command of the loop's session: its exit code and its reason.
    fn bash(&mut self, command: &str) -> (u8, String) {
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
        let input = json!({ "tool_name": "Bash", "tool_input": { "command": command } });
        let reply = run_hook(
            &mut self.store,
            &env,
            HookEvent::PreToolUse,
            SESSION,
            &input,
        )
        .unwrap();
        (reply.exit, reply.stderr.unwrap_or_default())
    }
}

#[test]
fn a_loop_never_merges_with_gh_whatever_the_user_answered() {
    let mut w = world("", Some(spec()));
    let url = w.open_pr(w.task, 4);
    let ask = headwork_store::NewAsk {
        task_id: Some(w.task),
        session_id: None,
        kind: headwork_core::AskKind::Review,
        question: format!("Merge {url}?"),
        options: vec!["Good, merge".to_owned()],
        header: Some("Merge".to_owned()),
    };
    let id = w.store.open_ask(&ask, Actor::Hook).unwrap();
    w.store.answer_ask(id, "Good, merge", Actor::Hook).unwrap();
    let refused = w.bash("gh pr merge 4 --merge");
    assert_eq!(refused.0, 2, "enforced by its mode: {refused:?}");
    assert!(refused.1.contains("merge-loop-unchecked"), "{refused:?}");
    let waits = w.bash("headwork wait --checks 4 --merge");
    assert!(!waits.1.contains("merge-loop-unchecked"), "{waits:?}");
}

#[test]
fn an_unanswered_comment_does_not_open_another_way_to_merge_a_loop() {
    let mut w = world("", Some(spec()));
    w.open_pr(w.task, 4);
    let pr_id = w.store.prs_to_poll(36500).unwrap()[0].pr_id;
    let seen = headwork_store::SeenComment {
        gh_id: "IC_1",
        database_id: Some(1),
        kind: headwork_core::pr_comments::CommentKind::Issue,
        thread_id: None,
        resolved: false,
        author: "me",
        body: "please rename",
        path: None,
        line: None,
        created_at: "2026-12-01T10:00:00Z",
        edited_at: None,
        review_id: None,
        counting: headwork_core::pr_comments::Counting::Counts,
    };
    w.store
        .record_pr_comment(pr_id, &seen, Actor::Tick)
        .unwrap();
    let refused = w.bash("gh pr merge 4 --merge");
    assert_eq!(refused.0, 2, "{refused:?}");
    assert!(refused.1.contains("merge-loop-unchecked"), "{refused:?}");
}

#[test]
fn the_standing_entry_of_a_loop_shows_its_cycle_pick_and_open_pull_request() {
    let mut w = world("", Some(spec()));
    assert!(!w.start().0, "start");
    let part = w.part();
    let loops = w.open_pr(part, 7);
    let own = w.open_pr(w.task, 8);
    assert_ne!(loops, own);
    let board = w.store.board(false).unwrap();
    let value =
        headwork::ops::board_json::board_value(&w.home, &w.config, &w.store, board).unwrap();
    let standing = value["standing"].as_array().unwrap();
    let [entry] = standing.as_slice() else {
        unreachable!("one standing session: {standing:?}");
    };
    assert_eq!(entry["name"], "demo-loop");
    assert_eq!(entry["cycle"], 1);
    assert_eq!(entry["pick"], "cache the build");
    assert_eq!(entry["pr"], loops.as_str());
}

#[test]
fn the_numbers_count_a_loop_change_that_the_default_branch_reverted() {
    let mut w = world("", Some(spec()));
    assert!(!w.start().0, "start");
    let url = w.open_pr(w.task, 1);
    w.host_says(1, PrState::Merged);
    let (refused, text) = w.cycle(&json!({ "action": "end", "outcome": "merged", "pr": url }));
    assert!(!refused, "{text}");

    let main = w.dir.path().join("demo");
    common::git(&main, &["checkout", "-q", "-b", "change"]);
    common::git(&main, &["commit", "-q", "--allow-empty", "-m", "fix: one"]);
    common::git(&main, &["checkout", "-q", "master"]);
    let title = "Merge pull request #1 from acme/change";
    common::git(&main, &["merge", "-q", "--no-ff", "-m", title, "change"]);
    let merge = common::git(&main, &["rev-parse", "HEAD"]);
    let body = format!("This reverts commit {merge}.");
    let subject = "Revert \"fix: one\"";
    common::git(
        &main,
        &["commit", "-q", "--allow-empty", "-m", subject, "-m", &body],
    );
    common::git(&main, &["update-ref", "refs/remotes/origin/master", "HEAD"]);

    let report = headwork::ops::numbers::report(&w.store, &UsageConfig::default(), None).unwrap();
    let found: Vec<LoopFigures> = report
        .weeks
        .iter()
        .flat_map(|week| &week.projects)
        .map(|project| project.loops)
        .filter(|loops| loops.loop_cycles > 0)
        .collect();
    assert_eq!(
        found,
        [LoopFigures {
            loop_cycles: 1,
            loop_merged: 1,
            loop_failed: 0,
            loop_untouched: 1,
            loop_reverted_30d: Some(1),
        }]
    );
}
