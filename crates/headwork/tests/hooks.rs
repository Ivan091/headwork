//! The hooks in-process, against the fake host, a fixed git probe, a temporary home and a temporary git repo: rules
//! injection and push, the role guard in shadow and enforced mode, the ask round trip, the stop gate and session end.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use common::git;
use headwork_adapters::spawn::Logged;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::actions::{Action, WriteAction};
use headwork::ops::hook::{
    EVENT_UNSENT, GitProbe, HookEnv, HookEvent, HookReply, SINGLE_START, UNSENT_REASON,
    run_hook_within,
};
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork::ops::rules::{
    ANALYZER_HEADING, ASK_BEFORE_CLOSE_HEADING, CLOSE_WHEN_CLEAN_HEADING, CLOSING_HEADING,
    CONTEXT_LIMIT, EPIC_EXPLORER_HEADING, EXPLORER_PART_HEADING, EXPLORER_REPORT_HEADING,
    EXPLORER_RULES, LEAD_HEADING, LOOP_HEADING, MERGE_WHEN_CLEAN_HEADING, PARTS_HEADING,
    PLAIN_LEAD_HEADING, RuleFiles, WORKER_RULES, chars, part_line, platform_words, rendered_path,
};
use headwork::ops::spawn::{Explored, SpawnRequest, spawn_shaped};
use headwork::ops::standing::ReleaseVia;
use headwork::ops::waiting::FakeSlots;
use headwork_adapters::git::{
    CheckInfo, FakeGit, GitHost, GitHostError, PrActivity, PrBatchRead, PrComment, PrInfo, PrState,
};
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::host::{SidebarStatus, SidebarTask};
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogStatus, ItemKind, LoopSpec, MoveVia, Target,
};
use headwork_core::digest::DecidedBy;
use headwork_core::review::{Level, ReviewTrigger};
use headwork_core::usage::{Tokens, UsageLine};
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, Model, PermissionMode, Platform, ProjectName, Resolution,
    ReviewState, Role, SILENT_KIND, SessionState, Slug, TaskRequest, TaskShape, TaskState, Trigger,
};
use headwork_store::{
    BacklogMove, EventFilter, EventRecord, FileMark, ItemShape, NewSession, Store, Task, TaskId,
    UsageBatch, UsageTag,
};
use serde_json::{Value, json};

const EXE: &str = "S:/bin/headwork.exe";

#[derive(Debug)]
struct FixedGit {
    branch: &'static str,
    probed: std::cell::Cell<usize>,
    merged_urls: std::cell::RefCell<Vec<String>>,
    merged_down: bool,
}

impl FixedGit {
    const fn on(branch: &'static str) -> Self {
        Self {
            branch,
            probed: std::cell::Cell::new(0),
            merged_urls: std::cell::RefCell::new(Vec::new()),
            merged_down: false,
        }
    }
}

impl GitProbe for FixedGit {
    fn branch(&self, _dir: &str) -> Option<String> {
        self.probed.set(self.probed.get() + 1);
        Some(self.branch.to_owned())
    }

    fn remotes(&self, _dir: &str) -> Vec<(String, String)> {
        vec![("origin".to_owned(), "Ivan091/demo".to_owned())]
    }

    fn pr_merged(&self, url: &str) -> Result<bool, String> {
        if self.merged_down {
            return Err("gh is down".to_owned());
        }
        Ok(self.merged_urls.borrow().iter().any(|merged| merged == url))
    }
}

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    git: FixedGit,
    prs: FakeGit,
    task: Task,
    session: String,
    slots: FakeSlots,
    /// Whether the last hook had allowed its call before the side effects.
    allowed: std::sync::atomic::AtomicBool,
    exe: &'static str,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world(hooks: &str, keep: bool) -> World {
    world_in(hooks, "", keep)
}

/// A world whose `[hooks]` and project tables get these extra lines, with `@DIR@` standing for its temporary folder.
fn world_in(hooks: &str, project: &str, keep: bool) -> World {
    world_of(hooks, project, keep, "task")
}

/// A world as [`world_in`] whose task is of this kind.
fn world_of(hooks: &str, project: &str, keep: bool, kind: &str) -> World {
    world_flagged(
        hooks,
        project,
        keep,
        kind,
        CloseMode::default_for(kind),
        None,
    )
}

/// A world as [`world_of`] whose task has this close mode and planned review.
fn world_flagged(
    hooks: &str,
    project: &str,
    keep: bool,
    kind: &str,
    close: CloseMode,
    review: Option<Level>,
) -> World {
    world_spawned(hooks, project, keep, kind, close, review, None)
}

/// A world whose task is the exploration of a new backlog item of `shape`: an analyzer of an item, an explorer of an epic.
fn world_explored(hooks: &str, shape: ItemKind) -> World {
    world_spawned(
        hooks,
        "",
        false,
        "explore",
        CloseMode::default_for("explore"),
        None,
        Some(shape),
    )
}

fn link_explored(store: &mut Store, task: TaskId, item: Option<Explored>) {
    let (item, via) = match item {
        Some(Explored::Analysis(item)) => (item, MoveVia::Analyze),
        Some(Explored::Epic(item)) => (item, MoveVia::Spawn),
        None => return,
    };
    let link = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true).with_via(via)
    };
    store.move_backlog_item(item, &link).unwrap();
}

fn world_spawned(
    hooks: &str,
    project: &str,
    keep: bool,
    kind: &str,
    close: CloseMode,
    review: Option<Level>,
    explored: Option<ItemKind>,
) -> World {
    let dir = common::tempdir();
    let dir_text = dir.path().display().to_string().replace('\\', "/");
    let hooks = hooks.replace("@DIR@", &dir_text);
    let project = project.replace("@DIR@", &dir_text);
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[hooks]\npush_settle_ms = 0\n{hooks}\n\n\
         [project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"scripts/ship.sh\"\nmerge = \"deliver\"\nallowed_repos = [\"Ivan091/demo\"]\n\
         user_only = [\"scripts/publish.sh\"]\n{project}\n"
    );
    let mut config = Config::parse_tuned(&text, "test").unwrap();
    if !hooks.contains("push_mode_claude") {
        config.machine.push = headwork_core::config::PushMode::None;
    }
    if hooks.contains("enforce = true") {
        config.hooks.also_enforced = headwork_core::RuleId::ALL.to_vec();
    }
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let brief = dir.path().join("brief.md");
    let brief_text = if kind == "explore" {
        format!("# Task\n\nDo the thing.\n\nWrites: {dir_text}/notes/report.md\n")
    } else {
        "# Task\n\nDo the thing.\n".to_owned()
    };
    std::fs::write(&brief, brief_text).unwrap();
    let host = FakeHost::new();
    let item = explored.map(|shape| {
        let item = new_item(&mut store, shape);
        match shape {
            ItemKind::Epic => Explored::Epic(item),
            ItemKind::Item => Explored::Analysis(item),
        }
    });
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new("sand").unwrap(),
            kind: kind.to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: config
                .project(&ProjectName::new("demo").unwrap())
                .is_some_and(|demo| demo.is_main_only(kind)),
            keep,
            close,
            review,
            decision: None,
            merge: MergeMode::Ask,
        },
        brief: &brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: item,
    };
    let env = Env {
        home: &home,
        config: &config,
        host: &host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let shape = if text.contains("[leads]") {
        TaskShape::Lead
    } else {
        TaskShape::Plain
    };
    let (task, _) = spawn_shaped(&mut store, &env, &request, shape).unwrap();
    let session = store.session_of(task.id).unwrap().unwrap().id;
    link_explored(&mut store, task.id, item);
    World {
        exe: EXE,
        dir,
        home,
        config,
        store,
        host,
        git: FixedGit::on("sand"),
        prs: FakeGit::new(),
        task,
        session,
        slots: FakeSlots::hook_of_claude(false),
        allowed: std::sync::atomic::AtomicBool::new(false),
    }
}

impl World {
    fn worktree(&self) -> PathBuf {
        self.dir.path().join("demo-sand")
    }

    fn hook(&mut self, event: HookEvent, input: &Value) -> HookReply {
        let temp = self.dir.path().join("temp");
        let env = HookEnv {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            git: &self.git,
            prs: &self.prs,
            exe: Path::new(self.exe),
            temp: &temp,
            slots: &self.slots,
        };
        let session = self.session.clone();
        self.allowed = std::sync::atomic::AtomicBool::new(false);
        run_hook_within(&mut self.store, &env, event, &session, input, &self.allowed).unwrap()
    }

    fn start(&mut self) -> HookReply {
        let input = json!({ "session_id": self.session, "source": "startup" });
        self.hook(HookEvent::SessionStart, &input)
    }

    fn pre(&mut self, tool: &str, tool_input: &Value) -> HookReply {
        let cwd = self.worktree().display().to_string();
        let input = json!({ "tool_name": tool, "tool_input": tool_input, "cwd": cwd });
        self.hook(HookEvent::PreToolUse, &input)
    }

    fn reported(&self) {
        self.store
            .append_event(
                Actor::Worker,
                Some(self.task.id),
                Some(&self.session),
                "report",
                &json!({ "status": "done" }),
            )
            .unwrap();
    }

    fn post(&mut self, tool: &str, response: &Value) -> HookReply {
        let input = json!({ "tool_name": tool, "tool_input": {}, "tool_response": response });
        self.hook(HookEvent::PostToolUse, &input)
    }

    fn events(&self) -> Vec<EventRecord> {
        self.store
            .events(EventFilter {
                task: Some(self.task.id),
                limit: 200,
            })
            .unwrap()
    }

    fn denies(&self) -> Vec<(String, String)> {
        self.events()
            .into_iter()
            .filter(|event| event.kind == "deny" || event.kind == "would-deny")
            .map(|event| {
                let rule = event.data["rule"].as_str().unwrap_or_default().to_owned();
                (event.kind, rule)
            })
            .collect()
    }

    fn state(&self) -> TaskState {
        self.store.task(self.task.id).unwrap().state
    }
}

fn context(reply: &HookReply) -> String {
    let body: Value = serde_json::from_str(reply.stdout.as_deref().unwrap()).unwrap();
    body["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn ask_input(options: &[&str], header: &str) -> Value {
    let options: Vec<Value> = options
        .iter()
        .map(|label| json!({ "label": label, "description": "d" }))
        .collect();
    json!({ "questions": [{ "question": "Ship?", "header": header, "options": options, "multiSelect": false }] })
}

#[test]
fn with_the_plugin_the_brief_holds_only_the_task() {
    let w = world("", false);
    let brief = std::fs::read_to_string(w.home.brief_path(&w.task.name)).unwrap();
    assert_eq!(brief, "# Task\n\nDo the thing.\n", "task text only");
}

#[test]
fn session_start_marks_the_task_working_and_injects_the_rules() {
    let mut w = world("", false);
    assert_eq!(w.state(), TaskState::Spawning, "before");
    let reply = w.start();
    assert_eq!(reply.exit, 0, "allowed");
    let text = context(&reply);
    assert!(text.contains("worker session `demo-sand`"), "{text}");
    assert!(
        text.contains(&format!("`\"{EXE}\" close demo-sand`")),
        "{text}"
    );
    assert!(
        text.contains("`scripts/ship.sh` from your folder"),
        "{text}"
    );
    assert!(text.contains("rule by rule"), "{text}");
    assert!(
        text.contains(Platform::current().stray_shells()),
        "this OS's words: {text}"
    );
    assert!(!text.contains("{stray}"), "placeholders filled: {text}");
    assert_eq!(w.state(), TaskState::Working, "after");
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(session.rules_seen, 1, "rules seen");
    assert_eq!(session.state, SessionState::Live, "live");
}

#[test]
fn a_session_whose_start_was_given_up_does_not_take_the_task_over() {
    let mut w = world("", false);
    w.store
        .record_session(
            &NewSession {
                id: "the-second-start".to_owned(),
                task_id: Some(w.task.id),
                role: Role::Worker,
                rc_name: "demo-sand".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Tick,
        )
        .unwrap();
    w.start();
    assert_eq!(w.state(), TaskState::Spawning, "the newest one decides");
}

#[test]
fn hooks_record_the_permission_mode_the_session_is_in() {
    let mut w = world("", false);
    w.start();
    let mode = |w: &World| {
        w.store
            .session(&w.session)
            .unwrap()
            .unwrap()
            .0
            .permission_mode
    };
    assert_eq!(mode(&w), None, "nothing reported yet");
    let cwd = w.worktree().display().to_string();
    for (reported, expected) in [
        ("plan", Some(PermissionMode::Plan)),
        ("bypassPermissions", Some(PermissionMode::Plan)),
        ("auto", Some(PermissionMode::Auto)),
    ] {
        let input = json!({
            "tool_name": "Edit",
            "tool_input": { "file_path": format!("{cwd}/x") },
            "cwd": cwd,
            "permission_mode": reported,
        });
        w.hook(HookEvent::PreToolUse, &input);
        assert_eq!(mode(&w), expected, "after {reported}");
    }
}

#[test]
fn the_built_in_rules_send_reports_with_send_user_file() {
    assert!(
        WORKER_RULES.contains("cannot open a local path"),
        "{WORKER_RULES}"
    );
    assert!(
        WORKER_RULES.contains("Never answer with only a path"),
        "{WORKER_RULES}"
    );
    assert!(
        EXPLORER_RULES.contains("send it with `SendUserFile`"),
        "{EXPLORER_RULES}"
    );
}

#[test]
fn the_worker_rules_say_which_pr_comments_reach_the_agent() {
    for phrase in [
        "Only the user's comments that start with `agent:` reach you",
        "plus replies in such a thread and inline comments of such a review",
        "never guess about others",
    ] {
        assert!(WORKER_RULES.contains(phrase), "{phrase}: {WORKER_RULES}");
    }
}

#[test]
fn the_built_in_rules_name_the_programs_of_their_platform() {
    for rules in [WORKER_RULES] {
        let windows = platform_words(rules, Platform::Windows);
        assert!(windows.contains("`tail.exe` or `bash.exe`"), "{windows}");
        assert!(windows.contains("`taskkill`"), "{windows}");
        for platform in [Platform::MacOs, Platform::Unix] {
            let text = platform_words(rules, platform);
            assert!(text.contains("`tail` or `bash`"), "{text}");
            assert!(text.contains("process-group kill"), "{text}");
            for word in [
                "taskkill",
                "tail.exe",
                "bash.exe",
                "schtasks",
                "scheduled task",
                "{stray}",
                "{kill}",
                "{tick_install}",
            ] {
                assert!(!text.contains(word), "{platform:?} {word}: {text}");
            }
        }
    }
}

fn record_context(w: &mut World, id: &str, at: &str, cache_read: u64) {
    let line = UsageLine {
        message_id: id.to_owned(),
        at: at.to_owned(),
        model: "claude-opus-5-5".to_owned(),
        effort: None,
        speed: None,
        service_tier: None,
        cwd: None,
        tokens: Tokens {
            input: 10,
            cache_read,
            ..Tokens::default()
        },
    };
    let tag = w
        .store
        .usage_tag(&w.session)
        .unwrap()
        .unwrap_or(UsageTag::UNMANAGED);
    w.store
        .record_usage(&UsageBatch {
            path: &format!("{id}.jsonl"),
            session_id: &w.session,
            agent_id: None,
            agent_meta: None,
            tag,
            dir: "S:/Code/x",
            lines: &[line],
            mark: FileMark {
                read_to: 1,
                size: 1,
                mtime_ms: 1,
            },
        })
        .unwrap();
}

#[test]
fn a_long_session_is_nudged_once_per_step_of_the_context_threshold() {
    let mut w = world("", false);
    w.start();
    let prompt = json!({ "prompt": "go" });
    record_context(&mut w, "m1", "2026-11-23T10:00:00Z", 150_000);
    assert_eq!(
        w.hook(HookEvent::UserPromptSubmit, &prompt).stdout,
        None,
        "below"
    );
    record_context(&mut w, "m2", "2026-11-23T10:01:00Z", 250_000);
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &prompt));
    assert!(text.contains("your context is 250k tokens"), "{text}");
    assert!(
        text.contains("`general-purpose` subagent on Sonnet"),
        "{text}"
    );
    assert_eq!(
        w.hook(HookEvent::UserPromptSubmit, &prompt).stdout,
        None,
        "same step"
    );
    record_context(&mut w, "m3", "2026-11-23T10:02:00Z", 420_000);
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &prompt));
    assert!(text.contains("your context is 420k tokens"), "{text}");
    let nudges = w
        .events()
        .iter()
        .filter(|event| event.kind == "context-nudge")
        .count();
    assert_eq!(nudges, 2, "one event per step");
}

#[test]
fn a_line_headwork_typed_is_stored_as_a_neutral_notification() {
    let mut w = world("", false);
    w.start();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "headwork: review 4 finished: read its result, then report and call done." }),
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    let prompts: Vec<_> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "prompt")
        .map(|event| event.data)
        .collect();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0]["notification"], true, "{prompts:?}");
    assert_eq!(prompts[0]["neutral"], true, "{prompts:?}");
    assert_eq!(prompts[1]["notification"], false, "{prompts:?}");
}

#[test]
fn the_context_nudge_is_off_at_zero() {
    let mut w = world("", false);
    w.start();
    w.config.usage.nudge_context_k = 0;
    record_context(&mut w, "m1", "2026-11-23T10:00:00Z", 900_000);
    let reply = w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    assert_eq!(reply.stdout, None, "off");
}

#[test]
fn a_keep_task_gets_no_closing_section() {
    let mut w = world("", true);
    let text = context(&w.start());
    assert!(!text.contains(CLOSING_HEADING), "{text}");
    assert!(!text.contains("close demo-sand"), "{text}");
    assert!(text.contains("## Standing session"), "{text}");
}

const LOOP_GOAL: &str = "fewer process spawns per tick";

fn set_loop_goal(w: &World) {
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE tasks SET loop_goal = ?2, loop_metric = 'bash count.sh' WHERE id = ?1",
            rusqlite::params![w.task.id.0, LOOP_GOAL],
        )
        .unwrap();
}

#[test]
fn a_keep_task_with_a_loop_goal_gets_the_loop_section() {
    let mut w = world("", true);
    set_loop_goal(&w);
    let text = context(&w.start());
    assert!(text.contains(LOOP_HEADING), "{text}");
    assert!(
        text.contains(&format!(
            "Goal: {LOOP_GOAL}\nMetric, lower is better: `bash count.sh`"
        )),
        "{text}"
    );
    assert!(!text.contains("{loop}"), "{text}");
}

#[test]
fn a_task_without_a_kept_loop_has_no_loop_section() {
    for (keep, looped) in [(true, false), (false, true)] {
        let mut w = world("", keep);
        if looped {
            set_loop_goal(&w);
        }
        let text = context(&w.start());
        assert!(!text.contains(LOOP_HEADING), "{keep} {looped}: {text}");
        assert!(!text.contains("{loop}"), "{keep} {looped}: {text}");
    }
}

#[test]
fn a_task_that_is_not_keep_has_no_standing_session_section() {
    let mut w = world("", false);
    let text = context(&w.start());
    assert!(text.contains(CLOSING_HEADING), "{text}");
    assert!(!text.contains("## Standing session"), "{text}");
}

#[test]
fn changed_rules_reach_a_running_session_on_its_next_prompt_once() {
    let mut w = world("", false);
    w.start();
    let prompt = json!({ "prompt": "hello" });
    assert_eq!(
        w.hook(HookEvent::UserPromptSubmit, &prompt).stdout,
        None,
        "unchanged"
    );
    let rules = w.home.root().join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("global.md"), "Global rule PAPAYA.\n").unwrap();
    let message = json!({
        "prompt": "<cross-session-message from=\"uds:x\" from-name=\"root\" from-mode=\"prompting\">hi</cross-session-message>"
    });
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &message));
    assert!(text.contains("rules changed (version 2)"), "{text}");
    assert!(text.contains("PAPAYA"), "{text}");
    assert_eq!(
        w.hook(HookEvent::UserPromptSubmit, &prompt).stdout,
        None,
        "pushed once"
    );
    let from_root = w
        .events()
        .into_iter()
        .any(|event| event.kind == "prompt" && event.data["from"] == "root");
    assert!(from_root, "the message is recorded with its sender");
}

#[test]
fn shadow_mode_logs_what_it_would_deny_and_allows() {
    let mut w = world("", false);
    w.start();
    w.git = FixedGit::on("master");
    let edit = "headwork backlog done 1";
    let reply = w.pre("Bash", &json!({ "command": edit }));
    assert_eq!(reply, HookReply::default(), "allowed in shadow mode");
    let inside = w.worktree().join("src.rs").display().to_string();
    w.pre("Edit", &json!({ "file_path": inside }));
    w.pre("Bash", &json!({ "command": "git status" }));
    assert_eq!(
        w.denies(),
        [("would-deny".to_owned(), "worker-backlog-cli".to_owned())],
        "the log-only rule logged once, allows silent"
    );
}

#[test]
fn a_worker_writes_its_helper_worktrees_and_subagent_worktrees_but_not_others() {
    let mut w = world("", false);
    w.start();
    let helper = w.dir.path().join("demo-sand-part");
    std::fs::create_dir(&helper).unwrap();
    let helper_text = helper.display().to_string().replace('\\', "/");
    w.store
        .record_helper_worktree(w.task.id, &helper_text, "sand-part", Actor::Worker)
        .unwrap();
    let subagent = w
        .dir
        .path()
        .join("demo")
        .join(".claude")
        .join("worktrees")
        .join("agent-1")
        .join("a.rs");
    let other = w.dir.path().join("demo-other").join("a.rs");
    for path in [helper.join("a.rs"), subagent] {
        w.pre(
            "Write",
            &json!({ "file_path": path.display().to_string(), "content": "x" }),
        );
    }
    assert!(w.denies().is_empty(), "both writable: {:?}", w.denies());
    w.pre(
        "Write",
        &json!({ "file_path": other.display().to_string(), "content": "x" }),
    );
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "worker-edit-outside".to_owned())],
        "another folder of the project is not"
    );
}

fn post_bash(w: &mut World, cwd: &Path, command: &str) {
    let input = json!({
        "tool_name": "Bash",
        "tool_input": { "command": command },
        "tool_response": {},
        "cwd": cwd.display().to_string(),
    });
    w.hook(HookEvent::PostToolUse, &input);
}

fn pre_bash_in(w: &mut World, cwd: &Path, command: &str) {
    let input = json!({
        "tool_name": "Bash",
        "tool_input": { "command": command },
        "cwd": cwd.display().to_string(),
    });
    w.hook(HookEvent::PreToolUse, &input);
}

#[test]
fn a_worktree_a_worker_makes_itself_becomes_its_helper_and_is_writable() {
    let mut w = world("", false);
    w.start();
    let main = w.dir.path().join("demo");
    let made = w.dir.path().join("demo-publish-all");
    let probe = w.dir.path().join("wt-timing-probe");
    let other = w.dir.path().join("demo-other");
    let stale = w.dir.path().join("demo-stale");
    git(
        &main,
        &["worktree", "add", "-q", "--detach", stale.to_str().unwrap()],
    );
    std::fs::create_dir(&other).unwrap();
    let edit = |w: &mut World, path: &Path| {
        w.pre(
            "Edit",
            &json!({ "file_path": path.join("a.rs").display().to_string() }),
        );
    };
    edit(&mut w, &made);
    assert_eq!(w.denies().len(), 1, "denied before it is recorded");

    let first = "git worktree add -b publish-all ../demo-publish-all";
    pre_bash_in(&mut w, &main, first);
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "publish-all",
            made.to_str().unwrap(),
        ],
    );
    post_bash(&mut w, &main, first);
    let own = w.worktree();
    let second = "git worktree add --detach ../wt-timing-probe";
    pre_bash_in(&mut w, &own, second);
    git(
        &main,
        &["worktree", "add", "-q", "--detach", probe.to_str().unwrap()],
    );
    post_bash(&mut w, &own, second);
    let aimed_at_existing = "git worktree add ../demo-stale";
    pre_bash_in(&mut w, &main, aimed_at_existing);
    post_bash(&mut w, &main, aimed_at_existing);
    post_bash(&mut w, &main, "git worktree add ../demo-other");
    post_bash(&mut w, &main, "git worktree add ../not-made-at-all");
    post_bash(&mut w, &main, "git worktree add ../demo-sand");
    let recorded: Vec<String> = w
        .store
        .helper_worktrees(w.task.id)
        .unwrap()
        .into_iter()
        .map(|row| row.branch)
        .collect();
    assert_eq!(
        recorded,
        ["publish-all", ""],
        "only fresh real worktrees, none twice, the detached one with no branch"
    );

    let before = w.denies().len();
    edit(&mut w, &made);
    for (dir, command) in [
        (&made, "git checkout -q -b more"),
        (&made, "git mv a.rs b.rs"),
        (&probe, "git checkout master"),
        (&main, "git worktree add ../demo-next"),
        (&main, "git worktree prune"),
    ] {
        pre_bash_in(&mut w, dir, command);
    }
    assert_eq!(w.denies().len(), before, "all allowed: {:?}", w.denies());

    edit(&mut w, &other);
    for command in [
        "git reset --hard origin/master",
        "git rebase master",
        "git tag v1",
        "git add .",
    ] {
        pre_bash_in(&mut w, &main, command);
    }
    let denied = w.denies();
    assert_eq!(denied.len(), before + 5, "{denied:?}");
    let rules: Vec<&str> = denied
        .iter()
        .skip(before)
        .map(|(_, rule)| rule.as_str())
        .collect();
    assert_eq!(
        rules,
        [
            "worker-edit-outside",
            "worker-git-outside",
            "worker-git-outside",
            "worker-git-outside",
            "worker-git-outside"
        ],
        "another task's folder and the main checkout stay refused"
    );
}

#[test]
fn a_worker_closes_only_itself_and_writes_git_only_in_its_folders() {
    let mut w = world("", false);
    w.start();
    let main = w.dir.path().join("demo").display().to_string();
    for command in [
        format!("\"{EXE}\" close demo-sand"),
        "headwork board".to_owned(),
        format!("git -C {main} status"),
        "git commit -m x".to_owned(),
        "headwork close demo-other".to_owned(),
        format!("{EXE} spawn demo x brief.md"),
        format!("git -C {main} commit -m x"),
        format!("cd {main} && git push"),
    ] {
        w.pre("Bash", &json!({ "command": command }));
    }
    let rules: Vec<(String, String)> = [
        ("deny", "worker-admin"),
        ("deny", "worker-admin"),
        ("deny", "worker-git-outside"),
        ("deny", "worker-git-outside"),
    ]
    .iter()
    .map(|(kind, rule)| ((*kind).to_owned(), (*rule).to_owned()))
    .collect();
    assert_eq!(w.denies(), rules, "own close and reads pass");
}

#[test]
fn a_hook_run_by_hand_from_a_worker_shell_is_blocked_by_the_rules_mode_in_code() {
    let forged = "echo '{\"tool_name\":\"AskUserQuestion\"}' | headwork hook post-tool-use";
    let mut w = world("", false);
    w.start();
    w.git = FixedGit::on("sand");
    let reply = w.pre("Bash", &json!({ "command": forged }));
    assert_eq!(reply.exit, 2, "worker-hook-cli is enforced by its mode");
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "worker-hook-cli".to_owned())],
        "logged as a deny"
    );
}

#[test]
fn an_opus_subagent_needs_a_reason_and_one_with_a_reason_goes_through() {
    let mut w = world("", false);
    w.start();
    w.git = FixedGit::on("sand");
    let refused = w.pre(
        "Agent",
        &json!({ "model": "opus", "prompt": "Audit the store." }),
    );
    assert_eq!(refused.exit, 2, "opus without a reason is refused");
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "subagent-opus".to_owned())],
        "logged as a deny"
    );
    let allowed = w.pre(
        "Agent",
        &json!({ "model": "opus", "prompt": "Opus because: security review.\nAudit the store." }),
    );
    assert_eq!(allowed.exit, 0, "opus with a reason passes");
    let sonnet = w.pre("Agent", &json!({ "prompt": "Read the logs." }));
    assert_eq!(sonnet.exit, 0, "the default model passes");
    assert_eq!(w.denies().len(), 1, "only the first call was denied");
}

#[test]
fn a_hook_run_by_hand_from_a_worker_shell_is_blocked_when_its_rule_is_enforced() {
    let forged = "echo '{\"tool_name\":\"AskUserQuestion\"}' | headwork hook post-tool-use";
    let mut w = world("", false);
    w.start();
    w.git = FixedGit::on("sand");
    let reply = w.pre("Bash", &json!({ "command": forged }));
    assert_eq!(
        reply.exit, 2,
        "worker-hook-cli blocks by its mode in code, listed or not"
    );
    let reason = reply.stderr.unwrap();
    assert!(
        reason.starts_with("headwork rule worker-hook-cli: "),
        "{reason}"
    );
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "worker-hook-cli".to_owned())],
        "logged as a deny"
    );
}

#[test]
fn enforced_denies_exit_2_with_the_reason() {
    let mut w = world("enforce = true", false);
    w.start();
    w.git = FixedGit::on("master");
    let reply = w.pre("Bash", &json!({ "command": "git push --force" }));
    assert_eq!(reply.exit, 2, "blocked");
    let reason = reply.stderr.unwrap();
    assert!(
        reason.starts_with("headwork rule worker-default-branch: "),
        "{reason}"
    );
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "worker-default-branch".to_owned())],
        "logged as a deny"
    );
    w.git = FixedGit::on("sand");
    assert_eq!(
        w.pre("Bash", &json!({ "command": "git push -u origin sand" })),
        HookReply::default(),
        "a task branch push passes"
    );
}

#[test]
fn an_ask_opens_blocks_the_pane_and_closes_with_the_answer() {
    let mut w = world("", false);
    w.start();
    w.post("PushNotification", &json!({}));
    let reply = w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    assert_eq!(reply, HookReply::default(), "a good ask");
    assert!(w.denies().is_empty(), "{:?}", w.denies());
    assert_eq!(w.state(), TaskState::NeedsUser, "waiting on the user");
    let surface = w
        .store
        .session_of(w.task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap();
    assert!(
        w.host
            .calls()
            .contains(&format!("blocked {surface} Ship? (2 choices)")),
        "{:?}",
        w.host.calls()
    );
    w.post(
        "AskUserQuestion",
        &json!({ "answers": { "Ship?": "Ship it (Recommended)" } }),
    );
    assert_eq!(w.state(), TaskState::Working, "back to work");
    assert!(
        w.host.calls().contains(&format!("unblocked {surface}")),
        "{:?}",
        w.host.calls()
    );
    assert!(
        w.store.open_ask_of(&w.session).unwrap().is_none(),
        "answered"
    );
    let answer = w
        .events()
        .into_iter()
        .find(|event| event.kind == "ask-answered")
        .map(|event| event.data["answer"].as_str().unwrap_or_default().to_owned());
    assert_eq!(
        answer.as_deref(),
        Some(r#"{"Ship?":"Ship it (Recommended)"}"#),
        "the answer is kept"
    );
}

#[test]
fn ask_checks_name_their_rules() {
    let mut w = world("enforce = true", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    let missing_push = w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    assert_eq!(missing_push.exit, 2, "no push first");
    assert_eq!(w.state(), TaskState::Working, "a denied ask opens nothing");
    w.post("PushNotification", &json!({}));
    let changes = w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it", "Needs changes"], "Ship"),
    );
    assert_eq!(changes.exit, 2, "a needs-changes option");
    let review = w.pre(
        "AskUserQuestion",
        &ask_input(&["Good (Recommended)", "Drop it"], "Review"),
    );
    assert_eq!(review.exit, 2, "no file sent");
    let rules: Vec<String> = w.denies().into_iter().map(|(_, rule)| rule).collect();
    assert_eq!(
        rules,
        ["ask-push", "ask-changes-option", "ask-review-file"],
        "rules"
    );
}

fn age_pushes(w: &World, seconds: u32) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        &format!(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds') WHERE type IN ('tool-used', 'tool-pre')"
        ),
        [],
    )
    .unwrap();
}

fn plain_ask() -> Value {
    ask_input(&["Ship it (Recommended)", "Drop it"], "Ship")
}

#[test]
fn an_ask_keeps_the_header_of_its_first_question() {
    let mut w = world("", false);
    w.start();
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Good (Recommended)", "Drop it"], "Approach"),
    );
    let ask = w.store.open_ask_of(&w.session).unwrap().unwrap();
    assert_eq!(
        w.store.ask_header(ask).unwrap().as_deref(),
        Some("Approach"),
        "the header is stored on the ask row"
    );
}

#[test]
fn a_push_recorded_at_pre_tool_use_just_before_the_ask_counts() {
    let mut w = world(
        "enforce = true\npush_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.pre("PushNotification", &json!({ "message": "Ship?" }));
    assert_eq!(w.pre("AskUserQuestion", &plain_ask()).exit, 0, "same batch");
    assert!(w.denies().is_empty(), "no deny logged");
}

#[test]
fn a_push_recorded_while_the_ask_waits_counts() {
    let mut w = world(
        "enforce = true\npush_window_secs = 0\nstop_presence_secs = 0",
        false,
    );
    w.config.hooks.push_settle_ms = 5000;
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let path = w.home.store_path();
    let task = w.task.id;
    let session = w.session.clone();
    let pusher = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let store = Store::open(&path).unwrap();
        store
            .append_event(
                Actor::Hook,
                Some(task),
                Some(&session),
                headwork_store::EVENT_TOOL_PRE,
                &json!({ "tool": "PushNotification" }),
            )
            .unwrap();
    });
    let started = std::time::Instant::now();
    let reply = w.pre("AskUserQuestion", &plain_ask());
    pusher.join().unwrap();
    assert_eq!(
        reply.exit, 0,
        "the push of the same batch, recorded after the ask's hook looked"
    );
    assert!(w.denies().is_empty(), "no deny logged: {:?}", w.denies());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "allowed once the push lands, not at the end of the wait"
    );
}

#[test]
fn an_ask_with_no_push_waits_the_settle_time_then_is_refused() {
    let mut w = world(
        "enforce = true\npush_window_secs = 0\nstop_presence_secs = 0",
        false,
    );
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.config.hooks.push_settle_ms = 200;
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let started = std::time::Instant::now();
    assert_eq!(w.pre("AskUserQuestion", &plain_ask()).exit, 2, "no push");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(200),
        "looked again for the settle time first"
    );
    assert_eq!(denied_rules(&w), ["ask-push"], "the rule");
}

const LONG_SETTLE: std::time::Duration = std::time::Duration::from_millis(5000);

fn settling_world(hooks: &str) -> World {
    let mut w = world(hooks, false);
    w.config.hooks.push_settle_ms = 5000;
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w
}

#[test]
fn an_ask_that_has_or_needs_no_push_does_not_wait() {
    let mut w = settling_world("enforce = true\npush_window_secs = 0\nstop_presence_secs = 0");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.pre("PushNotification", &json!({ "message": "Ship?" }));
    let started = std::time::Instant::now();
    assert_eq!(w.pre("AskUserQuestion", &plain_ask()).exit, 0, "pushed");
    assert!(started.elapsed() < LONG_SETTLE, "a recorded push: no wait");

    let mut w = settling_world("enforce = true\npush_window_secs = 120\nstop_presence_secs = 0");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let started = std::time::Instant::now();
    assert_eq!(
        w.pre("AskUserQuestion", &plain_ask()).exit,
        0,
        "the user just typed"
    );
    assert!(
        started.elapsed() < LONG_SETTLE,
        "the user at the pane: no wait"
    );
}

fn age_pre_pushes(w: &World, seconds: u32) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        &format!(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds') WHERE type = 'tool-pre'"
        ),
        [],
    )
    .unwrap();
}

#[test]
fn a_push_seen_only_at_pre_tool_use_counts_only_within_the_grace() {
    let mut w = world(
        "enforce = true
push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.pre("PushNotification", &json!({ "message": "Ship?" }));
    age_pre_pushes(&w, 0);
    assert_eq!(
        w.pre("AskUserQuestion", &plain_ask()).exit,
        0,
        "just before"
    );
    age_pre_pushes(&w, 60);
    assert_eq!(
        w.pre("AskUserQuestion", &plain_ask()).exit,
        2,
        "60 s before"
    );
    w.post("PushNotification", &json!({}));
    age_pushes(&w, 132);
    assert_eq!(
        w.pre("AskUserQuestion", &plain_ask()).exit,
        0,
        "completed 132 s before"
    );
    let tools = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "tool-used")
        .count();
    assert_eq!(tools, 1, "one tool-used for one push");
}

#[test]
fn a_push_of_this_turn_counts_up_to_ten_minutes() {
    let mut w = world(
        "enforce = true\npush_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.post("PushNotification", &json!({}));
    age_pushes(&w, 132);
    assert_eq!(w.pre("AskUserQuestion", &plain_ask()).exit, 0, "132 s old");
}

#[test]
fn a_push_of_an_earlier_turn_or_older_than_ten_minutes_does_not_count() {
    let mut w = world(
        "enforce = true\npush_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.post("PushNotification", &json!({}));
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "next" }));
    assert_eq!(
        w.pre("AskUserQuestion", &plain_ask()).exit,
        2,
        "pushed in an earlier turn"
    );
    w.post("PushNotification", &json!({}));
    age_pushes(&w, 601);
    assert_eq!(
        w.pre("AskUserQuestion", &plain_ask()).exit,
        2,
        "pushed over ten minutes ago"
    );
}

#[test]
fn an_identical_re_ask_logs_its_would_deny_once() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.pre("AskUserQuestion", &plain_ask());
    w.pre("AskUserQuestion", &plain_ask());
    assert_eq!(w.denies().len(), 1, "one would-deny");
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Merge (Recommended)", "Wait"], "Plan"),
    );
    assert_eq!(w.denies().len(), 2, "a different ask logs its own");
}

#[test]
fn an_enforced_re_ask_is_still_denied() {
    let mut w = world(
        "enforce = true\npush_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    assert_eq!(w.pre("AskUserQuestion", &plain_ask()).exit, 2, "first");
    assert_eq!(w.pre("AskUserQuestion", &plain_ask()).exit, 2, "again");
    assert_eq!(w.denies().len(), 1, "logged once");
}

fn open_asks(w: &World) -> usize {
    w.events()
        .iter()
        .filter(|event| event.kind == "ask-opened")
        .count()
        - w.events()
            .iter()
            .filter(|event| matches!(event.kind.as_str(), "ask-answered" | "ask-superseded"))
            .count()
}

#[test]
fn a_terminal_reply_typed_into_the_session_answers_no_ask() {
    let mut w = world("", false);
    w.start();
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "[?61;6;7;21;22;23;24;28;32;42c" }),
    );
    assert_eq!(open_asks(&w), 1, "a terminal reply is no answer");
    assert_eq!(w.state(), TaskState::NeedsUser, "still waiting");
    let prompt = w
        .events()
        .into_iter()
        .rfind(|event| event.kind == "prompt")
        .unwrap();
    assert_eq!(prompt.data["notification"], true, "a notification");
    assert_eq!(prompt.data["neutral"], true, "neutral");
}

#[test]
fn a_new_ask_or_a_typed_prompt_supersedes_an_abandoned_one() {
    let mut w = world("", false);
    w.start();
    w.post("PushNotification", &json!({}));
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Merge (Recommended)", "Wait"], "Plan"),
    );
    assert_eq!(
        open_asks(&w),
        1,
        "the abandoned ask is superseded by the next"
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "<cross-session-message from-name=\"orchestrator\">status?</cross-session-message>" }),
    );
    assert_eq!(
        open_asks(&w),
        1,
        "a message from another session answers nothing"
    );
    assert_eq!(w.state(), TaskState::NeedsUser, "still waiting");
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "merge it after CI" }),
    );
    assert_eq!(open_asks(&w), 0, "the user typed past the dialog");
    assert!(
        w.store.open_ask_of(&w.session).unwrap().is_none(),
        "no open ask"
    );
    assert_eq!(w.state(), TaskState::Working, "back to work");
}

#[test]
fn an_ask_in_review_keeps_the_task_in_review() {
    let mut w = world("", false);
    w.start();
    w.store
        .transition(
            w.task.id,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Hook,
        )
        .unwrap();
    w.post("PushNotification", &json!({}));
    w.post("SendUserFile", &json!({}));
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Good (Recommended)", "Drop it"], "Review"),
    );
    assert_eq!(
        w.state(),
        TaskState::InReview,
        "in review while the user looks"
    );
    assert!(
        w.store.open_ask_of(&w.session).unwrap().is_some(),
        "the ask waits"
    );
    w.post(
        "AskUserQuestion",
        &json!({ "answers": "Good (Recommended)" }),
    );
    assert_eq!(w.state(), TaskState::InReview, "still in review");
    assert!(
        !w.events().iter().any(|event| event.kind == "refused"),
        "{:?}",
        w.events()
    );
}

#[test]
fn no_push_is_demanded_right_after_the_user_typed() {
    let mut w = world("enforce = true", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "<cross-session-message from-name=\"orchestrator\">go</cross-session-message>" }),
    );
    let after_message = w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    assert_eq!(
        after_message.exit, 2,
        "a session message does not put the user at the screen"
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let after_prompt = w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    assert_eq!(
        after_prompt,
        HookReply::default(),
        "the user just typed here"
    );
}

fn allow_ask(command: &str) -> Value {
    json!({ "questions": [{
        "question": format!("May this task run `{command}`?"),
        "header": "Allow",
        "options": [
            { "label": "Allow it for this task (Recommended)", "description": "d" },
            { "label": "Keep it mine", "description": "d" },
        ],
        "multiSelect": false,
    }] })
}

fn answer_allow(w: &mut World, command: &str, answer: &str) {
    let asked = allow_ask(command);
    w.post("PushNotification", &json!({}));
    w.pre("AskUserQuestion", &asked);
    let question = format!("May this task run `{command}`?");
    let input = json!({
        "tool_name": "AskUserQuestion",
        "tool_input": asked,
        "tool_response": { "answers": { question: answer } },
    });
    w.hook(HookEvent::PostToolUse, &input);
}

#[test]
fn an_allow_ask_lets_one_task_run_a_user_only_command() {
    let mut w = world("enforce = true", false);
    w.start();
    let publish = json!({ "command": "bash scripts/publish.sh --all" });
    assert_eq!(w.pre("Bash", &publish).exit, 2, "the user's alone");
    answer_allow(&mut w, "scripts/publish.sh --all", "Keep it mine");
    assert_eq!(w.pre("Bash", &publish).exit, 2, "refused stays refused");
    answer_allow(
        &mut w,
        "scripts/publish.sh --all",
        "Allow it for this task (Recommended)",
    );
    assert_eq!(
        w.pre("Bash", &publish),
        HookReply::default(),
        "allowed for this task"
    );
    assert_eq!(
        w.store.user_only_allowed(w.task.id).unwrap(),
        ["scripts/publish.sh"],
        "recorded once, as the configured pattern"
    );
}

#[test]
fn an_allow_ask_for_a_headwork_release_is_recorded_without_config() {
    let mut w = world("enforce = true", false);
    w.start();
    assert!(!w.store.release_allowed(w.task.id).unwrap(), "not yet");
    answer_allow(&mut w, "headwork release", "Keep it mine");
    assert!(!w.store.release_allowed(w.task.id).unwrap(), "refused");
    answer_allow(
        &mut w,
        "headwork release",
        "Allow it for this task (Recommended)",
    );
    assert!(w.store.release_allowed(w.task.id).unwrap(), "allowed");
    let direct = json!({ "command": "headwork release" });
    assert_eq!(w.pre("Bash", &direct).exit, 2, "through the tool only");
    let dry = json!({ "command": "headwork release --dry-run" });
    assert_eq!(w.pre("Bash", &dry), HookReply::default(), "a dry run");
}

#[test]
fn an_allow_ask_lets_one_task_run_a_paid_eval_command_without_config() {
    for (pattern, named) in [
        (
            "headwork eval baseline",
            "headwork --despite-pause eval baseline --release v1",
        ),
        (
            "headwork eval run --tier live",
            "headwork eval run -k 3 --tier=live",
        ),
    ] {
        let mut w = world("enforce = true", false);
        w.start();
        let paid = json!({ "command": named });
        assert_eq!(w.pre("Bash", &paid).exit, 2, "{named}: the user's alone");
        answer_allow(&mut w, named, "Keep it mine");
        assert_eq!(
            w.pre("Bash", &paid).exit,
            2,
            "{named}: refused stays refused"
        );
        answer_allow(&mut w, named, "Allow it for this task (Recommended)");
        assert_eq!(
            w.pre("Bash", &paid),
            HookReply::default(),
            "{named}: allowed"
        );
        assert_eq!(
            w.store.user_only_allowed(w.task.id).unwrap(),
            [pattern],
            "{named}"
        );
    }
}

#[test]
fn a_raw_release_dispatch_is_refused_for_the_update_project_only() {
    for (project, exit) in [("demo", 2), ("headwork", 0)] {
        let hooks = format!("enforce = true\n\n[update]\nproject = \"{project}\"");
        let headwork = format!(
            "\n[project.headwork]\nmain = \"@DIR@/headwork\"\nworktree_new = \"builtin\"\n\
             worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\n\
             merge = \"deliver\"\nallowed_repos = [\"{}\"]\n",
            "Ivan091/headwork"
        );
        let mut w = world_in(&hooks, &headwork, false);
        w.start();
        for command in [
            "gh workflow run release.yml --ref master",
            "gh workflow run release.yml -R Ivan091/demo",
            "gh release create v1",
            "gh release delete-asset v1 a.zip -R Ivan091/demo",
        ] {
            let reply = w.pre("Bash", &json!({ "command": command }));
            assert_eq!(reply.exit, exit, "{project}: {command}");
        }
        if project == "headwork" {
            let main = w.dir.path().join("headwork").display().to_string();
            let line = format!(
                "cd '{}' && gh workflow run release.yml",
                main.replace('\\', "/")
            );
            let moved = w.pre("Bash", &json!({ "command": line }));
            assert_eq!(
                moved.exit, 2,
                "headwork's own checkout is no other project's"
            );
        }
        for other in [
            "gh workflow run release.yml -R Ivan091/elsewhere",
            "gh release create v1 -R Ivan091/elsewhere",
        ] {
            let reply = w.pre("Bash", &json!({ "command": other }));
            assert_eq!(reply.exit, 0, "another repository: {other}");
        }
    }
}

#[test]
fn a_worker_ask_grants_its_command_only_on_allow_it() {
    let mut w = world("enforce = true", false);
    w.start();
    let question = "Allow demo-sand to run `scripts/publish.sh --all`?";
    let asked = json!({ "questions": [{
        "question": question,
        "header": "Allow",
        "options": [
            { "label": "Allow it (Recommended)", "description": "d" },
            { "label": "Do not allow it", "description": "d" },
        ],
        "multiSelect": false,
    }] });
    let publish = json!({ "command": "scripts/publish.sh --all" });
    for (answer, allowed) in [("Do not allow it", false), ("Allow it (Recommended)", true)] {
        w.post("PushNotification", &json!({}));
        assert_eq!(
            w.pre("AskUserQuestion", &asked),
            HookReply::default(),
            "the ask passes the ask checks"
        );
        w.hook(
            HookEvent::PostToolUse,
            &json!({
                "tool_name": "AskUserQuestion",
                "tool_input": asked,
                "tool_response": { "answers": { question: answer } },
            }),
        );
        assert_eq!(
            w.pre("Bash", &publish).exit == 0,
            allowed,
            "after {answer:?}"
        );
    }
}

#[test]
fn the_stop_gate_wants_an_ask_or_a_report() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Shall I merge it?", "stop_hook_active": false }),
    );
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Step 3 done.", "stop_hook_active": true }),
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "finish" }));
    w.reported();
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Reported to root." }),
    );
    let rules: Vec<String> = w.denies().into_iter().map(|(_, rule)| rule).collect();
    assert_eq!(rules, ["stop-plain-question", "stop-unfinished"], "rules");
}

#[test]
fn a_session_message_logs_its_address_and_summary_but_never_its_body() {
    let mut w = world("", false);
    w.start();
    let long = "x".repeat(300);
    let input = json!({
        "tool_name": "SendMessage",
        "tool_input": { "to": " headwork-lead ", "summary": long, "message": "the secret body" },
        "tool_response": {},
    });
    w.hook(HookEvent::PostToolUse, &input);
    let event = w
        .events()
        .into_iter()
        .rev()
        .find(|event| event.kind == "tool-used")
        .unwrap();
    assert_eq!(event.data["to"], "headwork-lead", "the trimmed address");
    assert_eq!(
        event.data["summary"].as_str().map(str::len),
        Some(120),
        "the summary, cut"
    );
    assert!(!event.data.to_string().contains("secret"), "no body");
}

#[test]
fn tool_used_keeps_only_the_tool_for_other_tools_and_drops_empty_or_odd_message_fields() {
    let mut w = world("", false);
    w.start();
    let cases = [
        (
            "PushNotification",
            json!({ "message": "hi" }),
            json!({ "tool": "PushNotification" }),
        ),
        (
            "SendMessage",
            json!({ "to": "  ", "summary": "" }),
            json!({ "tool": "SendMessage", "to": null, "summary": null }),
        ),
        (
            "SendMessage",
            json!({ "to": "lead\u{1b}[2J", "summary": "ž".repeat(130) }),
            json!({ "tool": "SendMessage", "to": "lead[2J", "summary": "ž".repeat(120) }),
        ),
    ];
    for (tool, tool_input, logged) in cases {
        let input = json!({ "tool_name": tool, "tool_input": tool_input, "tool_response": {} });
        w.hook(HookEvent::PostToolUse, &input);
        let event = w
            .events()
            .into_iter()
            .rev()
            .find(|event| event.kind == "tool-used")
            .unwrap();
        assert_eq!(event.data, logged, "{tool}");
    }
}

#[test]
fn a_plain_reply_to_the_user_who_just_typed_is_denied_and_a_plain_question_is_refused() {
    let mut w = world("", false);
    w.start();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "what does the form want?" }),
    );
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "It wants the privacy URL." }),
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "and then?" }),
    );
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Shall I check it?" }),
    );
    let rules: Vec<String> = w.denies().into_iter().map(|(_, rule)| rule).collect();
    assert_eq!(
        rules,
        ["stop-unfinished", "stop-plain-question"],
        "a prose answer to a fresh prompt is no way out, and the plain question is refused"
    );
}

#[test]
fn the_stop_gate_reads_the_transcript_when_needed() {
    let mut w = world("enforce = true", false);
    w.start();
    let transcript = w.dir.path().join("t.jsonl");
    let lines = [
        json!({ "type": "user", "message": { "content": "hi" } }),
        json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "Want me to ship it?" }] } }),
    ];
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(&transcript, text.join("\n")).unwrap();
    let path = transcript.display().to_string();
    let reply = w.hook(HookEvent::Stop, &json!({ "transcript_path": path }));
    assert_eq!(reply.exit, 2, "blocked");
    assert!(
        reply.stderr.unwrap().contains("stop-plain-question"),
        "the rule"
    );
}

#[test]
fn session_end_is_recorded() {
    let mut w = world("", false);
    w.start();
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "reason": "prompt_input_exit" }),
    );
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Ended, "ended");
    assert!(
        w.events()
            .iter()
            .any(|event| event.kind == "session-end" && event.data["reason"] == "prompt_input_exit"),
        "reason kept"
    );
}

#[test]
fn a_keep_worker_whose_session_ends_is_interrupted_not_left_working() {
    let mut w = world("", true);
    w.start();
    assert_eq!(w.state(), TaskState::Working, "started");
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "<cross-session-message from-name=\"root\">go on</cross-session-message>" }),
    );
    w.hook(HookEvent::SessionEnd, &json!({ "reason": "other" }));
    assert_eq!(
        w.state(),
        TaskState::Interrupted,
        "the ended session is not working"
    );
    let task = w.store.task(w.task.id).unwrap();
    assert_eq!(
        task.state_before_park,
        Some(TaskState::Working),
        "resume returns to working"
    );
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(
        session.state,
        SessionState::Ended,
        "the session stays ended"
    );
    assert!(
        w.events().iter().any(|event| event.kind == "transition"
            && event.data["trigger"] == "process-lost"
            && event.data["to"] == "interrupted"),
        "the transition is logged: {:?}",
        w.events()
    );
    assert!(
        w.store.latest_recap(w.task.id).unwrap().is_some(),
        "a recap for the resume"
    );
}

#[test]
fn a_normal_worker_that_exits_without_closing_is_interrupted() {
    let mut w = world("", false);
    w.start();
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "reason": "prompt_input_exit" }),
    );
    assert_eq!(w.state(), TaskState::Interrupted, "interrupted");
}

#[test]
fn clear_and_resume_keep_the_session_and_the_task_running() {
    let mut w = world("", false);
    w.start();
    for reason in ["clear", "resume"] {
        w.hook(HookEvent::SessionEnd, &json!({ "reason": reason }));
        assert_eq!(w.state(), TaskState::Working, "{reason}: still working");
        let session = w.store.hook_session(&w.session).unwrap().unwrap();
        assert_eq!(session.state, SessionState::Live, "{reason}: still live");
    }
}

#[test]
fn a_session_end_during_close_leaves_the_task_closing() {
    let mut w = world("", true);
    w.start();
    w.store
        .transition(w.task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    w.hook(HookEvent::SessionEnd, &json!({ "reason": "other" }));
    assert_eq!(w.state(), TaskState::Closing, "close owns the task");
    assert!(
        !w.events().iter().any(|event| event.kind == "refused"),
        "nothing to refuse: {:?}",
        w.events()
    );
}

#[test]
fn unknown_sessions_are_left_alone() {
    let mut w = world("enforce = true", false);
    w.session = "not-managed".to_owned();
    let reply = w.pre("Bash", &json!({ "command": "git push origin master" }));
    assert_eq!(reply, HookReply::default(), "allowed");
    assert!(w.denies().is_empty(), "nothing logged");
}

/// The longest a start string of a built-in role may be, 3% under Claude Code's limit per string.
const STRING_BUDGET: usize = CONTEXT_LIMIT * 97 / 100;

/// Lets the size cases store tasks in the main checkout, which gives them a folder without a spawn.
const MAIN_KINDS: &str = "main_only = [\"task\", \"explore\"]";

const LIVE_EXE: &str = "C:/Users/User/AppData/Local/Programs/headwork/bin/headwork.exe";

/// The loops and leads roles store their task through the store, since no spawn takes a loop.
fn extra_task(w: &mut World, slug: &str, kind: &str, shape: TaskShape<TaskId>, looping: bool) {
    let goal = "a goal of the length a user writes on a ticket ".repeat(4);
    let new = headwork_store::NewTask {
        loop_spec: looping
            .then(|| LoopSpec::new(&goal, None, Some("bash scripts/count.sh".to_owned())).unwrap()),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: kind.to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: true,
            keep: looping,
            close: CloseMode::default_for(kind),
            review: None,
            decision: None,
            merge: MergeMode::Auto,
        },
        brief_path: w.dir.path().join("brief.md").display().to_string(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let task = w.store.create_task(&w.config, &new, Actor::Worker).unwrap();
    record_role(w, &format!("session-{slug}"), Some(task.id), Role::Worker);
    w.task = task;
}

fn record_role(w: &mut World, id: &str, task: Option<TaskId>, role: Role) {
    w.store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: task,
                role,
                rc_name: id.to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    id.clone_into(&mut w.session);
}

/// The strings the three start hooks of the world's session return, the empty ones left out.
fn start_strings(w: &mut World, source: &str) -> Vec<String> {
    let input = json!({ "session_id": w.session, "source": source });
    [
        HookEvent::SessionStart,
        HookEvent::SessionRules,
        HookEvent::SessionContext,
    ]
    .into_iter()
    .filter_map(|event| {
        let reply = w.hook(event, &input);
        reply.stdout.is_some().then(|| context(&reply))
    })
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SizeRole {
    Worker,
    WorkerMergeAuto,
    Lead,
    WorkerLoop,
    LeadLoop,
    LeadMergeAuto,
    Review,
    Explore,
    Analyzer,
    EpicExplorer,
    ExploreMergeAuto,
    PartOfLead,
    PartOfExploration,
    Desk,
    Console,
}

fn size_world(role: SizeRole) -> (World, &'static str) {
    let explore_leads = format!("{EXPLORE_HOOKS}\n{LEADS}");
    let part = TaskShape::Part { parent: TaskId(0) };
    let (mut w, marker) = match role {
        SizeRole::Worker | SizeRole::WorkerMergeAuto => {
            (world_of("", MAIN_KINDS, false, "task"), "worker session")
        }
        SizeRole::Lead | SizeRole::LeadMergeAuto => (
            world_of(LEADS, MAIN_KINDS, false, "task"),
            "## You are the lead of this task",
        ),
        SizeRole::Review => (
            world_of("", "", false, "review"),
            "## You are a reviewer lead",
        ),
        SizeRole::Explore | SizeRole::ExploreMergeAuto => (
            world_of(&explore_leads, MAIN_KINDS, false, "explore"),
            EXPLORER_REPORT_HEADING,
        ),
        SizeRole::Analyzer => (
            world_explored(&explore_leads, ItemKind::Item),
            ANALYZER_HEADING,
        ),
        SizeRole::EpicExplorer => (
            world_explored(&explore_leads, ItemKind::Epic),
            EPIC_EXPLORER_HEADING,
        ),
        SizeRole::WorkerLoop => {
            let mut w = world_of("", MAIN_KINDS, false, "task");
            extra_task(&mut w, "loop-worker", "task", TaskShape::Plain, true);
            (w, "## Improvement loop")
        }
        SizeRole::LeadLoop => {
            let mut w = world_of(LEADS, MAIN_KINDS, false, "task");
            extra_task(&mut w, "loop-lead", "task", TaskShape::Lead, true);
            (w, "## Improvement loop")
        }
        SizeRole::PartOfLead | SizeRole::PartOfExploration => {
            let explores = role == SizeRole::PartOfExploration;
            let (hooks, kind) = if explores {
                (explore_leads.as_str(), "explore")
            } else {
                (LEADS, "task")
            };
            let mut w = world_of(hooks, MAIN_KINDS, false, kind);
            let shape = if matches!(part, TaskShape::Part { .. }) {
                TaskShape::Part { parent: w.task.id }
            } else {
                part
            };
            extra_task(&mut w, "sand-probe", kind, shape, false);
            let marker = if explores {
                EXPLORER_PART_HEADING
            } else {
                "## You are a part of a lead"
            };
            (w, marker)
        }
        SizeRole::Desk | SizeRole::Console => {
            let mut w = world_of("", MAIN_KINDS, false, "task");
            let (session, marker) = if role == SizeRole::Desk {
                (Role::Desk, "rules for the desk")
            } else {
                (Role::Console, "rules for the console")
            };
            record_role(&mut w, "rootless", None, session);
            return (w, marker);
        }
    };
    if matches!(
        role,
        SizeRole::WorkerMergeAuto | SizeRole::LeadMergeAuto | SizeRole::ExploreMergeAuto
    ) {
        let kind = w.task.kind.clone();
        let shape = w.task.shape;
        extra_task(&mut w, "sand-auto", &kind, shape, false);
    }
    if !matches!(role, SizeRole::Analyzer | SizeRole::EpicExplorer) {
        let task = w.task.id;
        link_item_to(&mut w, task);
    }
    (w, marker)
}

#[test]
fn every_role_text_stays_three_percent_under_the_hook_limit() {
    let mut report = Vec::new();
    let mut over = Vec::new();
    for role in [
        SizeRole::Worker,
        SizeRole::WorkerMergeAuto,
        SizeRole::Lead,
        SizeRole::WorkerLoop,
        SizeRole::LeadLoop,
        SizeRole::LeadMergeAuto,
        SizeRole::Review,
        SizeRole::Explore,
        SizeRole::Analyzer,
        SizeRole::EpicExplorer,
        SizeRole::ExploreMergeAuto,
        SizeRole::PartOfLead,
        SizeRole::PartOfExploration,
        SizeRole::Desk,
        SizeRole::Console,
    ] {
        let (mut w, marker) = size_world(role);
        w.exe = LIVE_EXE;
        let strings = start_strings(&mut w, "startup");
        let all = strings.join("\n");
        assert!(all.contains(marker), "{role:?} lacks {marker:?}: {all}");
        if role == SizeRole::LeadLoop {
            assert!(
                !all.contains(LEAD_HEADING) && !all.contains(PARTS_HEADING),
                "a loop holds no lead scope: {all}"
            );
        }
        assert!(
            !all.contains("longer than hooks may inject"),
            "{role:?} needs the file fallback: {all}"
        );
        if !matches!(role, SizeRole::Desk | SizeRole::Console) {
            assert!(all.contains("backlog item #"), "{role:?} item line: {all}");
            assert!(all.contains("`select:"), "{role:?} tool hint: {all}");
        }
        let sizes: Vec<usize> = strings.iter().map(|text| chars(text)).collect();
        if sizes.iter().any(|size| *size > STRING_BUDGET) {
            over.push(role);
        }
        writeln!(std::io::stderr().lock(), "rules size: {role:?} {sizes:?}").unwrap();
        report.push(format!("{role:?} {sizes:?}"));
    }
    let report = report.join(", ");
    assert!(
        over.is_empty(),
        "a start string is over {STRING_BUDGET} characters for {over:?}: {report}"
    );
}

/// The session-end of a switch and the three start hooks of the conversation it switched to, `session-context` and
/// `session-rules` before or after `session-start`.
fn switched(w: &mut World, source: &str, readers_first: bool) -> (Vec<String>, Vec<String>) {
    let next = "99999999-2222-4333-8444-555555555555";
    w.hook(HookEvent::SessionEnd, &json!({ "reason": source }));
    let input = json!({ "session_id": next, "source": source });
    let mut replies = |events: &[HookEvent]| -> Vec<String> {
        events
            .iter()
            .filter_map(|event| {
                let reply = w.hook(*event, &input);
                reply.stdout.is_some().then(|| context(&reply))
            })
            .collect()
    };
    let readers = [HookEvent::SessionRules, HookEvent::SessionContext];
    if readers_first {
        let read = replies(&readers);
        (replies(&[HookEvent::SessionStart]), read)
    } else {
        let start = replies(&[HookEvent::SessionStart]);
        (start, replies(&readers))
    }
}

#[test]
fn the_reading_start_hooks_know_the_new_conversation_before_and_after_it_is_adopted() {
    for source in ["clear", "resume"] {
        for readers_first in [true, false] {
            let mut w = world(LEADS, false);
            own_global_rules(&w, TWO_PARTS);
            w.start();
            link_item_to_task(&mut w);
            let (start, read) = switched(&mut w, source, readers_first);
            let case = format!("{source}, readers first {readers_first}");
            assert_eq!(start.len(), 1, "{case}");
            assert!(start[0].starts_with(&part_line(1)), "{case}: {start:?}");
            assert_eq!(read.len(), 2, "{case}: {read:?}");
            assert!(read[0].starts_with(&part_line(2)), "{case}: {read:?}");
            assert!(read[1].contains("backlog item #"), "{case}: {read:?}");
            let adopted = w
                .events()
                .iter()
                .filter(|event| event.kind == "conversation-adopted")
                .count();
            assert_eq!(adopted, 1, "{case}: only session-start adopts");
        }
    }
}

#[test]
fn a_nested_claude_gets_nothing_from_any_start_hook() {
    let mut w = world(LEADS, false);
    w.start();
    link_item_to_task(&mut w);
    for source in ["startup", "resume"] {
        let input = json!({ "session_id": "nested-claude", "source": source });
        for event in [
            HookEvent::SessionStart,
            HookEvent::SessionRules,
            HookEvent::SessionContext,
        ] {
            assert_eq!(w.hook(event, &input), HookReply::default(), "{event:?}");
        }
    }
}

#[test]
fn rules_in_two_parts_are_the_whole_rules_and_the_event_says_so() {
    let mut w = world(LEADS, false);
    own_global_rules(&w, TWO_PARTS);
    let strings = start_strings(&mut w, "startup");
    assert_eq!(strings.len(), 3, "{strings:?}");
    let first = strings[0].strip_prefix(&part_line(1)).unwrap();
    let second = strings[1].strip_prefix(&part_line(2)).unwrap();
    assert!(second.starts_with("## "), "{second}");
    let file = rendered_path(&w.home, "demo-sand");
    let named = file.display().to_string().replace('\\', "/");
    assert!(
        first.ends_with(&format!("read all the rules in {named}.)")),
        "part 1 says where part 2 can be read: {first}"
    );
    assert!(std::fs::read_to_string(&file).unwrap().contains("own rule"));
    let files = RuleFiles::load(&w.home, &w.config).unwrap();
    for heading in files
        .render(Role::Worker, &w.config, Path::new(EXE), None)
        .lines()
        .filter(|line| line.starts_with("## ") && *line != PLAIN_LEAD_HEADING)
    {
        assert!(
            first.contains(heading) || second.contains(heading),
            "{heading} is lost"
        );
    }
    let event = w
        .events()
        .into_iter()
        .find(|event| event.kind == "rules-injected")
        .unwrap();
    assert_eq!(event.data["how"], "parts");
    assert_eq!(event.data["start"], true);
    assert_eq!(
        event.data["strings"],
        json!([chars(&strings[0]), chars(&strings[1])])
    );
    assert_eq!(
        event.data["chars"],
        json!(chars(&strings[0]) + chars(&strings[1]))
    );
    assert!(event.data["version"].is_i64(), "{:?}", event.data);
}

/// Own rules long enough that a lead's rules need two strings, short enough that two hold them.
const TWO_PARTS: usize = 4_000;

fn own_global_rules(w: &World, filler: usize) -> PathBuf {
    let dir = w.home.root().join("rules");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("global.md");
    std::fs::write(&path, format!("own rule\n\n{}", "x".repeat(filler))).unwrap();
    path
}

#[test]
fn a_session_on_the_old_hooks_file_gets_everything_from_its_one_start_hook() {
    let mut w = world(LEADS, false);
    own_global_rules(&w, TWO_PARTS);
    link_item_to_task(&mut w);
    let input = json!({ "session_id": w.session, "source": "startup", SINGLE_START: true });
    let text = context(&w.hook(HookEvent::SessionStart, &input));
    for wanted in ["longer than hooks may inject", "backlog item #", "`select:"] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    assert!(chars(&text) <= CONTEXT_LIMIT, "{text}");
    let rendered = std::fs::read_to_string(rendered_path(&w.home, "demo-sand")).unwrap();
    assert!(rendered.contains("own rule"), "{rendered}");
    let event = w
        .events()
        .into_iter()
        .find(|event| event.kind == "rules-injected")
        .unwrap();
    assert_eq!(event.data["how"], "file");
}

#[test]
fn a_change_that_only_the_header_and_waiting_lines_push_over_the_limit_keeps_the_lines() {
    let prompt = |filler: usize| {
        let mut w = world("", false);
        w.start();
        own_global_rules(&w, filler);
        context(&w.hook(
            HookEvent::UserPromptSubmit,
            &json!({ "prompt": "merge auto" }),
        ))
    };
    let base = prompt(0);
    assert!(base.contains("your rules changed"), "{base}");
    let text = prompt(CONTEXT_LIMIT - chars(&base) + 40);
    assert!(text.contains("longer than hooks may inject"), "{text}");
    assert!(
        text.contains("the user set this task to merge auto"),
        "{text}"
    );
    assert!(chars(&text) <= CONTEXT_LIMIT, "{text}");
}

#[test]
fn rules_too_long_for_two_strings_go_to_one_rendered_file() {
    let mut w = world(LEADS, false);
    own_global_rules(&w, 30_000);
    let strings = start_strings(&mut w, "startup");
    let file = rendered_path(&w.home, "demo-sand");
    let named = file.display().to_string().replace('\\', "/");
    assert!(
        strings[0].contains("longer than hooks may inject") && strings[0].ends_with(&named),
        "{strings:?}"
    );
    assert!(
        !strings[0].contains("worker.md"),
        "no pointer to templates: {strings:?}"
    );
    assert_eq!(strings.len(), 2, "no second part: {strings:?}");
    let rendered = std::fs::read_to_string(&file).unwrap();
    for wanted in [
        "own rule",
        "worker session `demo-sand`",
        "## You are the lead of this task",
    ] {
        assert!(rendered.contains(wanted), "{wanted}");
    }
    let files = RuleFiles::load(&w.home, &w.config).unwrap();
    assert!(files.orphans().is_empty(), "{:?}", files.orphans());
    let event = w
        .events()
        .into_iter()
        .find(|event| event.kind == "rules-injected")
        .unwrap();
    assert_eq!(event.data["how"], "file");
    assert_eq!(w.store.rules_file_starts(7).unwrap(), 1);
}

#[test]
fn changed_rules_over_the_limit_reach_a_running_session_as_the_rendered_file() {
    let mut w = world(LEADS, false);
    w.start();
    assert_eq!(
        w.store.rules_file_starts(7).unwrap(),
        0,
        "no file at the start"
    );
    own_global_rules(&w, TWO_PARTS);
    let reply = w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    let text = context(&reply);
    assert!(text.contains("your rules changed"), "{text}");
    assert!(text.contains("longer than hooks may inject"), "{text}");
    assert!(chars(&text) <= CONTEXT_LIMIT, "{text}");
    let rendered = std::fs::read_to_string(rendered_path(&w.home, "demo-sand")).unwrap();
    assert!(rendered.contains("own rule"), "{rendered}");
    let event = w
        .events()
        .into_iter()
        .rev()
        .find(|event| event.kind == "rules-injected" && event.data["start"] == false);
    assert_eq!(event.unwrap().data["how"], "file");
    assert_eq!(w.store.rules_file_starts(7).unwrap(), 0, "not at a start");
}

fn worker_identity(w: &World) -> Identity {
    Identity::recorded(w.session.clone(), Role::Worker)
}

fn orchestrator_identity() -> Identity {
    Identity::recorded("root-session", Role::Worker)
}

impl World {
    fn user_drop(&mut self, name: &str, words: &str) -> (bool, String) {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        let id = self.store.find_task(name).unwrap().unwrap().id;
        match headwork::ops::close::drop_and_close(&mut self.store, &env, id, words) {
            Ok(_) => (false, String::new()),
            Err(error) => (true, error.to_string()),
        }
    }

    fn server(&mut self, identity: Identity) -> Server<'_> {
        let env = Env {
            home: &self.home,
            config: &self.config,
            host: &self.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        };
        Server::new(&mut self.store, env, &self.prs, identity)
    }

    fn rpc(&mut self, identity: Identity, message: &Value) -> Value {
        self.server(identity).handle(message).unwrap()
    }

    fn tool(&mut self, identity: Identity, name: &str, arguments: &Value) -> (bool, String) {
        let message = json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        let result = self.rpc(identity, &message)["result"].clone();
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"].as_bool().unwrap(), text)
    }

    fn tool_names(&mut self, identity: Identity) -> Vec<String> {
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let reply = self.rpc(identity, &message);
        reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn mcp_initialize_is_golden() {
    let mut w = world("", false);
    let message = json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } },
    });
    let identity = worker_identity(&w);
    let reply = w.rpc(identity, &message);
    assert_eq!(
        reply,
        json!({
            "jsonrpc": "2.0", "id": 0,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": "headwork", "version": headwork::version::number() },
            },
        }),
        "initialize"
    );
    let ping = json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" });
    assert_eq!(
        w.rpc(orchestrator_identity(), &ping),
        json!({ "jsonrpc": "2.0", "id": 3, "result": {} }),
        "ping"
    );
    let unknown = json!({ "jsonrpc": "2.0", "id": 4, "method": "nope" });
    assert_eq!(
        w.rpc(orchestrator_identity(), &unknown),
        json!({ "jsonrpc": "2.0", "id": 4, "error": { "code": -32601, "message": "method not found: nope" } }),
        "unknown method"
    );
}

#[test]
fn mcp_notifications_get_no_answer_and_serve_reads_lines() {
    let mut w = world("", false);
    let identity = worker_identity(&w);
    let input = [
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        "not json".to_owned(),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string(),
    ]
    .join("\n");
    let mut out = Vec::new();
    w.server(identity)
        .serve(std::io::Cursor::new(input), &mut out)
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "one parse error and one pong: {lines:?}");
    assert_eq!(lines[0]["error"]["code"], -32700, "parse error");
    assert_eq!(lines[1]["result"], json!({}), "pong");
}

#[test]
fn mcp_tools_follow_the_role() {
    let mut w = world("", false);
    let identity = worker_identity(&w);
    let child = w.tool_names(identity);
    assert_eq!(
        child,
        [
            "board",
            "inbox",
            "item_show",
            "item_output_add",
            "item_output_show",
            "item_output_list",
            "migrate_list",
            "backlog_list",
            "item_block",
            "await_input",
            "item_unblock",
            "report",
            "done",
            "pr_reply",
            "proposals",
            "recap",
            "job_register",
            "job_start",
            "helper_tab",
            "worktree_add",
            "job_status",
            "job_stop",
            "job_forget"
        ],
        "child"
    );
    assert!(w.tool_names(Identity::user()).is_empty(), "unmanaged");
}

fn listed_bytes(w: &mut World, identity: Identity) -> (usize, usize) {
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let reply = w.rpc(identity, &message);
    let tools = &reply["result"]["tools"];
    (tools.to_string().len(), tools.as_array().unwrap().len())
}

#[test]
fn mcp_tool_list_stays_within_its_byte_budget() {
    let mut measured = Vec::new();
    let mut w = world("", false);
    let identity = worker_identity(&w);
    measured.push(("worker", 10_700, listed_bytes(&mut w, identity)));
    let mut w = world(REVIEWS, false);
    w.start();
    let identity = worker_identity(&w);
    measured.push(("lead", 16_550, listed_bytes(&mut w, identity)));
    let mut w = world(REVIEWS, false);
    let (_, identity) = planned_part(&mut w);
    measured.push((
        "worker under review",
        13_000,
        listed_bytes(&mut w, identity),
    ));
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let identity = reviewer(&w, &part);
    measured.push(("reviewer part", 14_750, listed_bytes(&mut w, identity)));
    let mut w = explore_world();
    let identity = worker_identity(&w);
    measured.push(("explorer", 16_550, listed_bytes(&mut w, identity)));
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
fn mcp_report_schema_is_golden() {
    let mut w = world("", false);
    let message = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let identity = worker_identity(&w);
    let reply = w.rpc(identity, &message);
    let report = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "report")
        .unwrap()
        .clone();
    assert_eq!(
        report["inputSchema"],
        json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["progress", "review", "blocked", "done"] },
                "summary": { "type": "string" },
                "links": { "type": "array", "items": { "type": "string" } },
                "pr": {
                    "type": "string",
                    "description": "Pull request URL: one you opened or an existing one you take over as this task's; \
                                    required for status review.",
                },
            },
            "required": ["status", "summary"],
        }),
        "report schema"
    );
}

#[test]
fn mcp_calls_refuse_unknown_tools_and_unmanaged_callers() {
    let mut w = world("", false);
    let child = worker_identity(&w);
    let (is_error, text) = w.tool(child.clone(), "spawn", &json!({}));
    assert!(is_error && text.contains("unknown tool"), "{text}");
    let (is_error, text) = w.tool(Identity::user(), "board", &json!({}));
    assert!(is_error && text.contains("not managed"), "{text}");
    let forged = Identity::recorded("no-such-session", Role::Worker);
    let (is_error, text) = w.tool(
        forged,
        "report",
        &json!({ "status": "progress", "summary": "x" }),
    );
    assert!(is_error && text.contains("no task"), "{text}");
    let (is_error, _) = w.tool(child, "nope", &json!({}));
    assert!(is_error, "unknown tool");
}

#[test]
fn a_progress_or_blocked_report_does_not_let_the_stop_gate_through() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let stop = json!({ "last_assistant_message": "Waiting on the API key." });
    w.hook(HookEvent::Stop, &stop);
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "progress", "summary": "half way" }),
    );
    assert!(!is_error, "{text}");
    w.hook(HookEvent::Stop, &stop);
    let (is_error, text) = w.tool(
        identity,
        "report",
        &json!({ "status": "blocked", "summary": "needs the API key" }),
    );
    assert!(!is_error, "{text}");
    w.hook(HookEvent::Stop, &stop);
    let rules: Vec<String> = w.denies().into_iter().map(|(_, rule)| rule).collect();
    assert_eq!(
        rules,
        ["stop-unfinished", "stop-unfinished", "stop-unfinished"],
        "neither progress nor blocked counts"
    );
    let last = w.store.task(w.task.id).unwrap().last_report;
    assert_eq!(last.as_deref(), Some("needs the API key"), "last report");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "again" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(w.denies().len(), 4, "a new turn is gated again");
}

#[test]
fn a_review_report_with_an_allowed_pull_request_moves_the_task() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "review", "summary": "ready" }),
    );
    assert!(is_error && text.contains("needs `pr`"), "{text}");
    let (is_error, text) = w.tool(
        identity,
        "report",
        &json!({ "status": "review", "summary": "ready", "pr": "https://github.com/Ivan091/demo/pull/12" }),
    );
    assert!(!is_error && text.contains("in_review"), "{text}");
    assert_eq!(w.state(), TaskState::InReview, "state");
    let board = w.store.board(false).unwrap();
    let pr = board.tasks[0].pr.clone().unwrap();
    assert_eq!(pr.url, "https://github.com/Ivan091/demo/pull/12", "pr");
}

#[test]
fn a_review_report_naming_a_foreign_repository_is_refused_by_the_lifecycle() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity,
        "report",
        &json!({ "status": "review", "summary": "ready", "pr": "https://github.com/Other/repo/pull/1" }),
    );
    assert!(!is_error && text.contains("note"), "{text}");
    assert_eq!(w.state(), TaskState::Working, "state");
}

#[test]
fn done_refuses_an_open_ask_then_closes_after_the_response() {
    let mut w = world("", false);
    w.start();
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship (Recommended)", "Drop"], "Ship"),
    );
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({}));
    assert!(is_error && text.contains("still open"), "{text}");
    w.post("AskUserQuestion", &json!({ "answers": "Ship" }));
    w.reported();
    let mut server = w.server(identity);
    let message = json!({
        "jsonrpc": "2.0", "id": 9, "method": "tools/call",
        "params": { "name": "done", "arguments": { "summary": "built it" } },
    });
    let reply = server.handle(&message).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    server.finish_pending().unwrap();
    let state = w.state();
    assert!(
        matches!(state, TaskState::Closing | TaskState::Closed),
        "closing after done: {state}"
    );
    let last = w.store.task(w.task.id).unwrap().last_report;
    assert_eq!(last.as_deref(), Some("built it"), "report");
    let moves = w.transitions();
    assert!(
        moves.contains(&("finish".to_owned(), Actor::Worker)),
        "a task without a pull request finishes through the checked path, by the worker: {moves:?}"
    );
    assert!(
        !moves.iter().any(|(trigger, _)| trigger == "force-close"),
        "no force-close: {moves:?}"
    );
}

const PR_URL: &str = "https://github.com/Ivan091/demo/pull/5";

fn pr(state: PrState) -> PrInfo {
    PrInfo {
        repo: "Ivan091/demo".to_owned(),
        number: 5,
        url: PR_URL.to_owned(),
        state,
        created_at: None,
        facts: headwork_core::PrFacts::default(),
    }
}

impl World {
    fn transitions(&self) -> Vec<(String, Actor)> {
        let mut out: Vec<(String, Actor)> = self
            .events()
            .into_iter()
            .filter(|event| event.kind == "transition")
            .map(|event| {
                (
                    event.data["trigger"].as_str().unwrap().to_owned(),
                    event.actor,
                )
            })
            .collect();
        out.retain(|(trigger, _)| trigger != "start");
        out
    }
}

#[test]
fn done_closes_a_merged_task_through_in_review_and_merged() {
    let mut w = world("", false);
    w.start();
    w.reported();
    w.prs.set("sand", pr(PrState::Merged));
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "merged" }));
    assert!(!is_error, "{text}");
    assert_eq!(w.state(), TaskState::Closing, "closing");
    let moves: Vec<String> = w.transitions().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        moves,
        ["session-started", "review-opened", "merged", "close"],
        "in_review and merged are reached"
    );
    assert!(
        w.transitions()
            .iter()
            .skip(1)
            .all(|(_, actor)| *actor == Actor::Worker),
        "every step after the session start is the worker's: {:?}",
        w.transitions()
    );
    let recorded = w.events().into_iter().any(|event| {
        event.kind == "pr-state" && event.data["to"] == "merged" && event.data["url"] == PR_URL
    });
    assert!(recorded, "the pull request is recorded");
}

#[test]
fn done_refuses_a_missing_report_or_an_open_pull_request_and_leaves_the_task() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({}));
    assert!(is_error && text.contains("report"), "{text}");
    assert_eq!(w.state(), TaskState::Working, "still working");
    w.reported();
    w.prs.set("sand", pr(PrState::Open));
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(is_error && text.contains("still open"), "{text}");
    assert_eq!(w.state(), TaskState::Working, "still working");
    let refusals = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "close-refused" && event.actor == Actor::Worker)
        .count();
    assert_eq!(refusals, 2, "each refusal is logged");
    assert_eq!(
        w.store.task(w.task.id).unwrap().last_report,
        None,
        "a refused done records no report"
    );
}

fn open_pr_world() -> World {
    let mut w = world("", false);
    w.start();
    w.reported();
    w.prs.set("sand", pr(PrState::Open));
    w
}

fn closed_or_closing(w: &World) -> bool {
    matches!(w.state(), TaskState::Closing | TaskState::Closed)
}

fn left_open_events(w: &World) -> usize {
    w.events()
        .iter()
        .filter(|event| event.kind == "pr-left-open")
        .count()
}

#[test]
fn done_partial_while_the_item_waits_on_an_event_leaves_the_pull_request_open() {
    let mut w = open_pr_world();
    let item = link_item_to_task(&mut w);
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({ "outcome": "partial" }));
    assert!(
        is_error
            && text.contains("block your item with reason event")
            && text.contains("ask the user to close"),
        "the refusal names the way out: {text}"
    );
    assert_eq!(w.state(), TaskState::Working, "still working");
    let (is_error, text) = w.tool(
        identity.clone(),
        "item_block",
        &json!({ "reason": "event", "note": "a teammate must merge" }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(identity, "done", &json!({ "outcome": "partial" }));
    assert!(!is_error && text.contains("partial"), "{text}");
    assert!(closed_or_closing(&w), "closed: {}", w.state());
    assert_eq!(
        left_open_events(&w),
        1,
        "the left-open pull request is logged"
    );
    assert!(
        w.store
            .recorded_prs(w.task.id)
            .unwrap()
            .iter()
            .all(|pr| pr.state == "open"),
        "the pull request is still recorded open"
    );
    assert_eq!(
        w.store.backlog_item(item).unwrap().draft.status.kind(),
        headwork_core::backlog::ItemStatus::Blocked,
        "the item stays blocked"
    );
    assert!(
        !w.events()
            .iter()
            .any(|event| event.kind == "changes-requested"),
        "no changes-requested transition"
    );
}

#[test]
fn done_partial_is_refused_without_an_event_block_or_for_another_reason() {
    let mut w = open_pr_world();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({ "outcome": "partial" }));
    assert!(is_error && text.contains("still open"), "no item: {text}");
    link_item_to_task(&mut w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({ "outcome": "partial" }));
    assert!(
        is_error && text.contains("still open"),
        "item in progress: {text}"
    );
    let (is_error, text) = w.tool(
        identity.clone(),
        "item_block",
        &json!({ "reason": "decision", "note": "which engine" }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(identity, "done", &json!({ "outcome": "partial" }));
    assert!(
        is_error && text.contains("still open"),
        "decision block: {text}"
    );
    assert_eq!(w.state(), TaskState::Working, "still working");
    assert_eq!(left_open_events(&w), 0, "nothing left open");
}

fn other_plain_task(w: &mut World) -> TaskId {
    let new = headwork_store::NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new("elsewhere").unwrap(),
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
        brief_path: w.dir.path().join("brief.md").display().to_string(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    w.store
        .create_task(&w.config, &new, Actor::Worker)
        .unwrap()
        .id
}

fn block_item_on_event(w: &mut World, item: i64) {
    use headwork_core::backlog::{BacklogActor, BlockReason, Target};
    use headwork_store::BacklogMove;
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::Event,
            note: Some("the release".to_owned()),
        },
        BacklogActor::User,
        Actor::User,
        true,
    );
    w.store.move_backlog_item(item, &block).unwrap();
}

#[test]
fn an_event_blocked_item_of_another_task_does_not_let_done_partial_leave_the_pull_request_open() {
    let mut w = open_pr_world();
    let other = other_plain_task(&mut w);
    let foreign = link_item_to(&mut w, other);
    block_item_on_event(&mut w, foreign);
    link_item_to_task(&mut w);
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "done", &json!({ "outcome": "partial" }));
    assert!(is_error && text.contains("still open"), "{text}");
    assert_eq!(w.state(), TaskState::Working, "still working");
}

#[test]
fn one_event_blocked_item_among_several_is_enough_to_leave_the_pull_request_open() {
    let mut w = open_pr_world();
    let first = link_item_to_task(&mut w);
    link_item_to_task(&mut w);
    block_item_on_event(&mut w, first);
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "done", &json!({ "outcome": "partial" }));
    assert!(!is_error, "{text}");
    assert!(closed_or_closing(&w), "closed: {}", w.state());
    assert_eq!(left_open_events(&w), 1, "logged");
}

#[test]
fn done_without_partial_still_refuses_an_open_pull_request_for_a_blocked_item() {
    let mut w = open_pr_world();
    link_item_to_task(&mut w);
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "item_block",
        &json!({ "reason": "event", "note": "a teammate must merge" }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(is_error && text.contains("still open"), "{text}");
    assert_eq!(w.state(), TaskState::Working, "still working");
}

#[test]
fn a_close_ask_answered_close_leaves_the_pull_request_open_until_something_changes() {
    let mut w = open_pr_world();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({}));
    assert!(is_error && text.contains("still open"), "{text}");
    give_close_go(&mut w, "Close it (Recommended)");
    assert!(
        w.store.close_go_current(w.task.id).unwrap(),
        "the go stands"
    );
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(!is_error, "{text}");
    assert!(closed_or_closing(&w), "closed: {}", w.state());
    assert_eq!(left_open_events(&w), 1, "logged");
}

#[test]
fn a_keep_it_open_answer_or_a_later_pull_request_state_voids_the_go() {
    let mut w = open_pr_world();
    let identity = worker_identity(&w);
    give_close_go(&mut w, "Close it (Recommended)");
    give_close_go(&mut w, "Keep it open");
    assert!(w.store.close_kept(w.task.id).unwrap(), "kept");
    assert!(
        !w.store.close_go_current(w.task.id).unwrap(),
        "voided by keep"
    );
    give_close_go(&mut w, "Close it (Recommended)");
    assert!(
        w.store.close_go_current(w.task.id).unwrap(),
        "a new go stands"
    );
    w.store
        .append_event(Actor::Tick, Some(w.task.id), None, "pr-state", &json!({}))
        .unwrap();
    assert!(!w.store.close_go_current(w.task.id).unwrap(), "voided");
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(is_error && text.contains("still open"), "{text}");
}

#[test]
fn a_lead_with_the_users_go_leaves_its_open_pull_request_open() {
    let mut w = world_flagged(LEADS, "", false, "task", CloseMode::Confirm, None);
    w.start();
    w.reported();
    w.prs.set("sand", pr(PrState::Open));
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({}));
    assert!(is_error, "{text}");
    give_close_go(&mut w, "Close it (Recommended)");
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(!is_error, "{text}");
    assert!(closed_or_closing(&w), "closed: {}", w.state());
}

#[test]
fn done_after_a_pull_request_closed_unmerged_returns_to_working_and_finishes() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "review", "summary": "please review", "pr": PR_URL }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(w.state(), TaskState::InReview, "in review");
    w.reported();
    w.prs.set("other-branch", pr(PrState::Closed));
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(!is_error, "{text}");
    let moves: Vec<String> = w.transitions().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        moves,
        [
            "session-started",
            "review-opened",
            "changes-requested",
            "finish"
        ],
        "the recorded pull request is checked by its URL"
    );
}

#[test]
fn an_enterprise_host_pull_request_is_recorded_and_seen_merged_by_its_url() {
    let url = "https://ghe.example.com/Ivan091/demo/pull/5";
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "review", "summary": "please review", "pr": url }),
    );
    assert!(!is_error && text.contains("in_review"), "{text}");
    let board = w.store.board(false).unwrap();
    assert_eq!(
        board.tasks[0].pr.clone().unwrap().url,
        url,
        "the host is kept"
    );
    w.reported();
    w.prs.set(
        "renamed-branch",
        PrInfo {
            url: url.to_owned(),
            ..pr(PrState::Merged)
        },
    );
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(!is_error, "{text}");
    assert_eq!(w.state(), TaskState::Closing, "closing");
    let moves: Vec<String> = w.transitions().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        moves,
        ["session-started", "review-opened", "merged", "close"],
        "the merge is seen through the recorded enterprise URL"
    );
}

#[test]
fn a_review_report_matches_the_allowed_repository_whatever_its_case() {
    let mut w = world("", false);
    w.start();
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "report",
        &json!({ "status": "review", "summary": "ready", "pr": "https://github.com/ivan091/DEMO/pull/12" }),
    );
    assert!(!is_error && text.contains("in_review"), "{text}");
    assert_eq!(w.state(), TaskState::InReview, "state");
}

#[test]
fn a_new_pull_request_reported_while_in_review_is_recorded_without_a_refusal() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    for number in [12, 13] {
        let (is_error, text) = w.tool(
            identity.clone(),
            "report",
            &json!({ "status": "review", "summary": "ready", "pr": format!("https://github.com/Ivan091/demo/pull/{number}") }),
        );
        assert!(!is_error && text.contains("in_review"), "{text}");
    }
    assert_eq!(w.state(), TaskState::InReview, "state");
    assert_eq!(
        w.store.recorded_prs(w.task.id).unwrap().len(),
        2,
        "both are recorded"
    );
    let refusals = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "refused")
        .count();
    assert_eq!(refusals, 0, "no transition is tried");
}

#[test]
fn done_ignores_an_earlier_tasks_merged_pull_request_on_a_reused_branch() {
    let mut w = world("", false);
    w.start();
    w.reported();
    w.prs.set(
        "sand",
        PrInfo {
            created_at: Some("2020-01-01T00:00:00Z".to_owned()),
            ..pr(PrState::Merged)
        },
    );
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({}));
    assert!(!is_error, "{text}");
    let moves: Vec<String> = w.transitions().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        moves,
        ["session-started", "finish"],
        "the older pull request does not count as this task's merge"
    );
    assert!(
        w.store.recorded_prs(w.task.id).unwrap().is_empty(),
        "and is not recorded for it"
    );
}

fn teammate_pr(state: PrState) -> PrInfo {
    PrInfo {
        created_at: Some("2020-01-01T00:00:00Z".to_owned()),
        ..pr(state)
    }
}

#[test]
fn an_adopted_pull_request_opened_before_the_task_closes_it_through_the_merged_path() {
    let mut w = world(LEADS, false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "review", "summary": "taking it over", "pr": PR_URL }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(w.state(), TaskState::InReview, "reported into review");
    w.prs.set("teammate-branch", teammate_pr(PrState::Open));
    w.prs.set("teammate-branch", teammate_pr(PrState::Merged));
    w.reported();
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "merged" }));
    assert!(!is_error && !text.contains("lead-close-unasked"), "{text}");
    let moves: Vec<String> = w.transitions().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        moves,
        ["session-started", "review-opened", "merged", "close"],
        "no Close ask"
    );
    assert_eq!(
        w.store.recorded_prs(w.task.id).unwrap().len(),
        1,
        "kept although the host says it predates the task"
    );
}

#[test]
fn an_adopted_pull_request_reported_after_a_closed_duplicate_decides_the_end() {
    let own = "https://github.com/Ivan091/demo/pull/6";
    let mut w = world(LEADS, false);
    w.start();
    let identity = worker_identity(&w);
    for url in [own, PR_URL] {
        let (is_error, text) = w.tool(
            identity.clone(),
            "report",
            &json!({ "status": "review", "summary": "please review", "pr": url }),
        );
        assert!(!is_error, "{text}");
    }
    w.prs.set(
        "sand",
        PrInfo {
            number: 6,
            url: own.to_owned(),
            ..pr(PrState::Closed)
        },
    );
    w.prs.set("teammate-branch", teammate_pr(PrState::Merged));
    w.reported();
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "merged" }));
    assert!(!is_error && !text.contains("lead-close-unasked"), "{text}");
    let moves: Vec<String> = w.transitions().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        moves,
        ["session-started", "review-opened", "merged", "close"],
        "the adopted merged pull request decides, no Close ask"
    );
}

#[test]
fn a_report_notes_a_pull_request_link_that_is_not_tracked() {
    let own = "https://github.com/Ivan091/demo/pull/6";
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "progress", "summary": "looking", "links": [PR_URL, "https://example.com/x"] }),
    );
    assert!(!is_error, "{text}");
    assert!(
        text.contains(&format!(
            "{PR_URL} is not tracked as this task's pull request"
        )),
        "{text}"
    );
    assert!(!text.contains("example.com"), "{text}");
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "review", "summary": "mine", "pr": own, "links": [own] }),
    );
    assert!(
        !is_error && !text.contains("not tracked"),
        "the pr itself: {text}"
    );
    let (is_error, text) = w.tool(
        identity,
        "report",
        &json!({ "status": "progress", "summary": "again", "links": [own] }),
    );
    assert!(
        !is_error && !text.contains("not tracked"),
        "a recorded one: {text}"
    );
}

#[test]
fn done_after_a_later_pull_request_closed_unmerged_does_not_read_as_merged() {
    let second = "https://github.com/Ivan091/demo/pull/6";
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    for url in [PR_URL, second] {
        let (is_error, text) = w.tool(
            identity.clone(),
            "report",
            &json!({ "status": "review", "summary": "please review", "pr": url }),
        );
        assert!(!is_error, "{text}");
    }
    w.reported();
    w.prs.set("first", pr(PrState::Merged));
    w.prs.set(
        "second",
        PrInfo {
            number: 6,
            url: second.to_owned(),
            ..pr(PrState::Closed)
        },
    );
    let (is_error, text) = w.tool(identity, "done", &json!({}));
    assert!(!is_error, "{text}");
    let moves: Vec<String> = w.transitions().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        moves,
        [
            "session-started",
            "review-opened",
            "changes-requested",
            "finish"
        ],
        "the newest pull request, closed unmerged, decides"
    );
}

#[test]
fn only_the_user_force_closes() {
    let mut w = world("", false);
    w.start();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    let refused = headwork::ops::close::close(&mut w.store, &env, w.task.id, None);
    assert!(
        refused.is_err_and(|error| error.to_string().contains("does not force-close")),
        "a worker never force-closes"
    );
    assert_eq!(w.state(), TaskState::Working, "untouched");
    let user = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    headwork::ops::close::close(&mut w.store, &user, w.task.id, None).unwrap();
    assert!(
        w.transitions()
            .contains(&("force-close".to_owned(), Actor::User)),
        "the orchestrator's force-close is recorded as its own: {:?}",
        w.transitions()
    );
}

#[test]
fn drop_records_the_users_words_and_closes() {
    let mut w = world("", false);
    w.start();
    let (is_error, text) = w.user_drop("demo-sand", "not needed any more");
    assert!(!is_error, "{text}");
    let state = w.state();
    assert!(
        matches!(state, TaskState::Closing | TaskState::Closed),
        "{state}"
    );
    let words = w.events().into_iter().any(|event| {
        event.kind == "drop-reason" && event.data["user_words"] == "not needed any more"
    });
    assert!(words, "the user's words are logged");
}

#[test]
fn a_child_writes_a_recap_and_registers_a_job_that_blocks_done() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "recap", &json!({ "text": "  " }));
    assert!(is_error && text.contains("empty"), "{text}");
    let (is_error, text) = w.tool(
        identity.clone(),
        "recap",
        &json!({ "text": "Halfway through the render." }),
    );
    assert!(!is_error, "{text}");
    let recap = w.store.latest_recap(w.task.id).unwrap().unwrap();
    assert_eq!(recap.body, "Halfway through the render.", "stored");
    assert_eq!(recap.park_id, None, "not a park");
    let (is_error, text) = w.tool(
        identity.clone(),
        "job_register",
        &json!({ "label": "train", "argv": ["node", "-e", "0"], "park_policy": "checkpoint" }),
    );
    assert!(is_error && text.contains("checkpoint file"), "{text}");
    let (is_error, text) = w.tool(
        identity.clone(),
        "job_register",
        &json!({
            "label": "train", "argv": ["node", "-e", "0"], "park_policy": "checkpoint",
            "checkpoint_path": "C:/out/checkpoint.json", "pid": std::process::id(),
        }),
    );
    assert!(!is_error, "{text}");
    let job: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(job["state"], "running", "{job}");
    let (_, status) = w.tool(identity.clone(), "job_status", &json!({}));
    assert!(status.contains("train"), "{status}");
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "x" }));
    assert!(is_error && text.contains("still runs"), "{text}");
}

#[test]
fn job_start_runs_the_command_detached_and_logs_to_the_job_log() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let cwd = w.dir.path().display().to_string();
    let (is_error, text) = w.tool(
        identity,
        "job_start",
        &json!({ "label": "version check", "argv": ["git", "--version"], "cwd": cwd }),
    );
    assert!(!is_error, "{text}");
    let job: Value = serde_json::from_str(&text).unwrap();
    assert!(job["pid"].as_u64().is_some(), "started: {job}");
    assert_eq!(job["park_policy"], "rerun", "default policy: {job}");
    let log = job["log_path"].as_str().unwrap().to_owned();
    let start = std::time::Instant::now();
    while std::fs::read_to_string(&log).unwrap_or_default().is_empty()
        && start.elapsed().as_secs() < 10
    {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("git version"),
        "output in the log"
    );
}

#[test]
fn waiting_on_background_work_lets_the_stop_gate_through() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    let stop = json!({ "last_assistant_message": "Waiting for the build." });
    let post = |w: &mut World, tool: &str, input: &Value, response: &Value| {
        let input = json!({ "tool_name": tool, "tool_input": input, "tool_response": response });
        w.hook(HookEvent::PostToolUse, &input)
    };
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    post(
        &mut w,
        "Bash",
        &json!({ "command": "cargo build" }),
        &json!({ "stdout": "ok", "backgroundTaskId": null }),
    );
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(w.denies().len(), 1, "a foreground Bash is not waiting");
    for (tool, input, response) in [
        (
            "Bash",
            json!({ "command": "sleep 99", "run_in_background": true }),
            json!({}),
        ),
        ("Monitor", json!({}), json!({})),
        ("Workflow", json!({}), json!({})),
        ("Agent", json!({ "run_in_background": true }), json!({})),
        ("Agent", json!({}), json!({ "status": "async_launched" })),
    ] {
        w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "again" }));
        post(&mut w, tool, &input, &response);
        w.hook(HookEvent::Stop, &stop);
        assert_eq!(w.denies().len(), 1, "{tool} {input} lets the stop through");
    }
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "next" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        w.denies().len(),
        2,
        "a turn without background work is denied again"
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "ship" }));
    post(
        &mut w,
        "Bash",
        &json!({ "command": "scripts/ship.sh -m x" }),
        &json!({ "stdout": "", "backgroundTaskId": "bje2sgi00", "timedOutAfterMs": 600_000 }),
    );
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        w.denies().len(),
        2,
        "a keyed background start lets the stop through"
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "next" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        w.denies().len(),
        2,
        "a keyed start stays live across a user prompt"
    );
}

fn post_tool(w: &mut World, tool: &str, input: &Value, response: &Value) {
    let input = json!({ "tool_name": tool, "tool_input": input, "tool_response": response });
    w.hook(HookEvent::PostToolUse, &input);
}

fn notification(id: &str, body: &str) -> Value {
    json!({ "prompt": format!("<task-notification>\n<task-id>{id}</task-id>\n{body}\n</task-notification>") })
}

const STOP_PROSE: &str = "Waiting for the build.";

fn stop_in_new_turn(w: &mut World, prompt: &Value) -> usize {
    w.hook(HookEvent::UserPromptSubmit, prompt);
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": STOP_PROSE }),
    );
    w.denies().len()
}

#[test]
fn a_stop_that_ends_the_turn_closes_it_for_the_desk_reload() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    assert!(!w.store.turn_open(&w.session).unwrap(), "no prompt yet");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    assert!(w.store.turn_open(&w.session).unwrap(), "inside a turn");
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": STOP_PROSE }),
    );
    assert_eq!(w.denies().len(), 1, "the stop gate refused the prose");
    assert!(
        w.store.turn_open(&w.session).unwrap(),
        "a refused stop does not end the turn"
    );
}

#[test]
fn an_allowed_stop_ends_the_turn_for_the_desk_reload() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(
        HookEvent::PostToolUse,
        &json!({ "tool_name": "Monitor", "tool_input": {}, "tool_response": {} }),
    );
    let reply = w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": STOP_PROSE }),
    );
    assert_eq!(reply.exit, 0, "background work lets the stop through");
    assert!(!w.store.turn_open(&w.session).unwrap(), "the turn is over");
}

#[test]
fn a_keyed_background_start_is_live_across_a_prompt_until_its_final_notification() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    post_tool(
        &mut w,
        "Bash",
        &json!({ "command": "sleep 99", "run_in_background": true }),
        &json!({ "backgroundTaskId": "b1" }),
    );
    assert_eq!(
        stop_in_new_turn(&mut w, &json!({ "prompt": "status?" })),
        0,
        "live across a prompt"
    );
    let done = notification("b1", "<status>completed</status>");
    assert_eq!(
        stop_in_new_turn(&mut w, &done),
        1,
        "the final notification closes it"
    );
}

#[test]
fn a_monitor_event_does_not_end_the_monitor_and_a_task_stop_does() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    post_tool(
        &mut w,
        "Monitor",
        &json!({ "command": "tail -f log" }),
        &json!({ "taskId": "m1" }),
    );
    let event = notification("m1", "<event>line one</event>");
    assert_eq!(
        stop_in_new_turn(&mut w, &event),
        0,
        "an event leaves the monitor running"
    );
    assert_eq!(
        stop_in_new_turn(&mut w, &json!({ "prompt": "again" })),
        0,
        "and across a prompt"
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "stop it" }));
    post_tool(&mut w, "TaskStop", &json!({ "task_id": "m1" }), &json!({}));
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": STOP_PROSE }),
    );
    assert_eq!(
        w.denies().len(),
        1,
        "a TaskStop closes it: {:?}",
        w.denies()
    );
}

#[test]
fn task_notifications_close_background_work_one_by_one() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    let stop = json!({ "last_assistant_message": "Waiting for the agents." });
    let notice = json!({ "prompt": "<task-notification>
<status>completed</status>
</task-notification>" });
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    for _ in 0..2 {
        w.hook(
            HookEvent::PostToolUse,
            &json!({ "tool_name": "Agent", "tool_input": { "run_in_background": true }, "tool_response": {} }),
        );
    }
    w.hook(HookEvent::UserPromptSubmit, &notice);
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(w.denies().len(), 0, "one agent still runs");
    w.hook(HookEvent::UserPromptSubmit, &notice);
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(w.denies().len(), 1, "both reported, nothing else done");
    let marked = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "prompt" && event.data["notification"] == true)
        .count();
    assert_eq!(marked, 2, "notifications are marked");
}

#[test]
fn a_task_notice_after_a_reminder_closes_background_work_without_a_new_turn() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    let stop = json!({ "last_assistant_message": "Waiting for the agent." });
    let notice = json!({ "prompt": "<system-reminder>
Tools used before the summary.
</system-reminder>
<task-notification>
<task-id>a1</task-id>
<status>completed</status>
</task-notification>" });
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    for _ in 0..2 {
        w.hook(
            HookEvent::PostToolUse,
            &json!({ "tool_name": "Agent", "tool_input": { "run_in_background": true }, "tool_response": {} }),
        );
    }
    w.hook(HookEvent::UserPromptSubmit, &notice);
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        w.denies().len(),
        0,
        "the turn did not restart and one agent still runs"
    );
}

#[test]
fn subagent_hand_backs_close_background_work_one_by_one() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    let stop = json!({ "last_assistant_message": "Waiting for the agents." });
    let handback = |agent: &str| {
        json!({ "prompt": format!(
            "Another Claude session sent a message:
<agent-message from=\"{agent}\">
[Subagent hand-back] report
</agent-message>"
        ) })
    };
    let reminder = json!({ "prompt": "<system-reminder>
<tools-used-before-summary>Bash</tools-used-before-summary>
</system-reminder>" });
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    for _ in 0..2 {
        w.hook(
            HookEvent::PostToolUse,
            &json!({ "tool_name": "Agent", "tool_input": { "run_in_background": true }, "tool_response": {} }),
        );
    }
    w.hook(HookEvent::UserPromptSubmit, &reminder);
    w.hook(HookEvent::UserPromptSubmit, &handback("a1"));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(w.denies().len(), 0, "one agent still runs");
    w.hook(HookEvent::UserPromptSubmit, &handback("a2"));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(w.denies().len(), 1, "both reported, nothing else done");
}

fn prompt_event(text: &str) -> Value {
    let mut w = world("", false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": text }));
    w.events()
        .into_iter()
        .rev()
        .find(|event| event.kind == "prompt")
        .map(|event| event.data)
        .unwrap_or_default()
}

#[test]
fn a_bare_agent_message_is_a_notice_that_ends_its_subagent() {
    let data = prompt_event("<agent-message from=\"a1\">\nreport\n</agent-message>");
    assert_eq!(data["notification"], true, "a notice");
    assert_eq!(data["ended"], json!(["a1"]), "ended");
}

#[test]
fn a_prefixed_agent_message_is_a_notice_that_ends_its_subagent() {
    let data = prompt_event(
        "Another Claude session sent a message:\n<agent-message from=\"a1\">\nreport\n</agent-message>",
    );
    assert_eq!(data["notification"], true, "a notice");
    assert_eq!(data["ended"], json!(["a1"]), "ended");
}

#[test]
fn an_agent_message_with_a_task_notification_ends_both() {
    let data = prompt_event(
        "<agent-message from=\"a1\">\nreport\n</agent-message>\n<agent-message from=\"a2\">\nreport\n</agent-message>\n\
         <task-notification>\n<task-id>t9</task-id>\n<status>completed</status>\n</task-notification>",
    );
    assert_eq!(data["notification"], true, "a notice");
    assert_eq!(data["ended"], json!(["a1", "a2", "t9"]), "ended");
}

#[test]
fn a_task_notification_followed_by_an_agent_message_ends_both() {
    let data = prompt_event(
        "<task-notification>\n<task-id>t9</task-id>\n<status>completed</status>\n</task-notification>\n\
         <agent-message from=\"a1\">\nreport\n</agent-message>",
    );
    assert_eq!(data["notification"], true, "a notice");
    assert_eq!(data["ended"], json!(["t9", "a1"]), "ended");
}

#[test]
fn a_reminder_before_a_hand_back_is_a_notice_that_ends_its_subagent() {
    let data = prompt_event(
        "<system-reminder>\n<tools-used-before-summary>Bash</tools-used-before-summary>\n</system-reminder>\n\
         <agent-message from=\"a1\">\nreport\n</agent-message>",
    );
    assert_eq!(data["notification"], true, "a notice");
    assert_eq!(data["ended"], json!(["a1"]), "ended");
}

#[test]
fn an_unknown_angle_prompt_records_its_head() {
    let data = prompt_event("<something-new>text</something-new>");
    assert_eq!(data["notification"], false, "not a notice");
    assert_eq!(data["head"], "<something-new>text</something-new>", "head");
}

#[test]
fn the_retired_enforce_rules_key_changes_no_rule_mode() {
    let mut w = world(
        "enforce_rules = [\"worker-default-branch\", \"worker-hook-cli\"]",
        false,
    );
    w.start();
    w.git = FixedGit::on("master");
    let forged = "echo '{}' | headwork hook post-tool-use";
    let listed = w.pre("Bash", &json!({ "command": forged }));
    assert_eq!(
        listed.exit, 2,
        "worker-hook-cli blocks by its mode in code, listed or not"
    );
    let add = "headwork backlog done 1";
    let logged = w.pre("Bash", &json!({ "command": add }));
    assert_eq!(
        logged,
        HookReply::default(),
        "a rule logging in code only logs"
    );
    let blocked = w.pre("Skill", &json!({ "skill": "ship" }));
    assert_eq!(
        blocked.exit, 2,
        "a rule enforcing in code blocks without a list"
    );
    assert_eq!(
        w.denies(),
        [
            ("deny".to_owned(), "worker-hook-cli".to_owned()),
            ("would-deny".to_owned(), "worker-backlog-cli".to_owned()),
            ("deny".to_owned(), "worker-global-skill".to_owned())
        ],
        "events"
    );
}

fn age_prompts(w: &World, seconds: u32) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        &format!(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds') WHERE type = 'prompt'"
        ),
        [],
    )
    .unwrap();
}

fn stop_after_prompt_aged(extra: &str, seconds: u32) -> u8 {
    let mut w = world(extra, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    age_prompts(&w, seconds);
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Step done." }),
    )
    .exit
}

#[test]
fn a_user_who_typed_recently_does_not_excuse_the_stop() {
    assert_eq!(stop_after_prompt_aged("", 10), 2, "just typed");
    assert_eq!(stop_after_prompt_aged("", 250), 2, "within the old window");
    assert_eq!(stop_after_prompt_aged("", 400), 2, "past the old window");
    assert_eq!(
        stop_after_prompt_aged("stop_presence_secs = 600", 400),
        2,
        "a configured window changes nothing"
    );
}

#[test]
fn extra_writable_paths_follow_the_project_the_kind_and_the_brief() {
    let mut w = world_in(
        "brief_writable = [\"@DIR@/notes\"]",
        "extra_writable = [{ path = \"@DIR@/notes/handoff.md\", kinds = [\"task\"] }, \
         { path = \"@DIR@/notes/night\", kinds = [\"car-training\"] }]",
        false,
    );
    w.start();
    let notes = w.dir.path().join("notes");
    let write = |w: &mut World, name: &str| {
        let path = notes.join(name).display().to_string();
        w.pre("Write", &json!({ "file_path": path, "content": "x" }));
        w.denies().len()
    };
    assert_eq!(write(&mut w, "handoff.md"), 0, "granted to this kind");
    assert_eq!(
        write(&mut w, "night/a.md"),
        1,
        "granted to another kind only"
    );
    assert_eq!(write(&mut w, "plan.md"), 2, "not named yet");
    let brief = format!("# Task\n\nWrites: `{}`\n", notes.join("plan.md").display());
    std::fs::write(&w.task.brief_path, brief).unwrap();
    assert_eq!(
        write(&mut w, "plan.md"),
        2,
        "named on the brief's Writes: line"
    );
    assert_eq!(write(&mut w, "other.md"), 3, "a sibling stays refused");
    let notes_text = notes.display().to_string().replace('\\', "/");
    w.pre("Bash", &json!({ "command": format!("cd {notes_text} && git add plan.md handoff.md && git commit -m x && git push") }));
    assert_eq!(w.denies().len(), 3, "commits its granted files");
    w.pre(
        "Bash",
        &json!({ "command": format!("git -C {notes_text} add -A") }),
    );
    assert_eq!(w.denies().len(), 4, "not the whole repository");
    let logged = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "deny" || event.kind == "would-deny")
        .all(|event| {
            event.data["cwd"]
                .as_str()
                .is_some_and(|cwd| !cwd.is_empty())
        });
    assert!(
        logged,
        "each deny records the session's folder for a replay"
    );
}

#[test]
fn the_home_ideas_folder_is_granted_only_for_the_files_the_brief_names_with_no_notes_root() {
    let mut w = world_in("", "", false);
    w.start();
    let ideas = w.home.root().join("ideas");
    let write = |w: &mut World, path: &Path| {
        w.pre(
            "Write",
            &json!({ "file_path": path.display().to_string(), "content": "x" }),
        );
        w.denies().len()
    };
    let plan = ideas.join("7-plan.md");
    assert_eq!(write(&mut w, &plan), 1, "not named yet");
    std::fs::write(
        &w.task.brief_path,
        format!("# Task\n\nWrites: {}\n", plan.display()),
    )
    .unwrap();
    assert_eq!(write(&mut w, &plan), 1, "named on the brief's Writes: line");
    assert_eq!(
        write(&mut w, &ideas.join("8-other.md")),
        2,
        "a sibling stays refused"
    );
    let state = w.home.root().join("state.db");
    assert_eq!(
        write(&mut w, &state),
        3,
        "the rest of the home stays refused"
    );
}

#[test]
fn the_home_reports_and_epics_folders_are_granted_only_for_the_files_the_brief_names_with_no_notes_root()
 {
    let mut w = world_in("", "", false);
    w.start();
    let write = |w: &mut World, path: &Path| {
        w.pre(
            "Write",
            &json!({ "file_path": path.display().to_string(), "content": "x" }),
        );
        w.denies().len()
    };
    let report = w.home.root().join("reports").join("7-report.md");
    let plan = w.home.root().join("epics").join("8-plan.md");
    assert_eq!(write(&mut w, &report), 1, "not named yet");
    std::fs::write(
        &w.task.brief_path,
        format!(
            "# Task\n\nWrites: {}\nWrites: {}\n",
            report.display(),
            plan.display()
        ),
    )
    .unwrap();
    assert_eq!(write(&mut w, &report), 1, "the report is named");
    assert_eq!(write(&mut w, &plan), 1, "the epic plan is named");
    let other = w.home.root().join("reports").join("9-other.md");
    assert_eq!(write(&mut w, &other), 2, "a sibling stays refused");
}

const EXPLORE_HOOKS: &str = "brief_writable = [\"@DIR@\", \"C:/\", \"/\", \"\\\\\"]";

const LEADS: &str = "\n[leads]\nenabled = true\n";

impl World {
    fn part(&mut self, part: &str) -> Task {
        let new = headwork_store::NewTask {
            loop_spec: None,
            request: TaskRequest {
                project: ProjectName::new("demo").unwrap(),
                slug: Slug::new(format!("sand-{part}")).unwrap(),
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
            brief_path: self.dir.path().join("brief.md").display().to_string(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: TaskShape::Part {
                parent: self.task.id,
            },
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        self.store
            .create_task(&self.config, &new, Actor::Worker)
            .unwrap()
    }
}

#[test]
fn a_lead_may_not_finish_while_a_part_is_not_closed() {
    let mut w = world_flagged(LEADS, "", false, "task", CloseMode::Confirm, None);
    w.start();
    w.reported();
    let part = w.part("review");
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({ "summary": "built" }));
    assert!(is_error && text.contains("lead-parts-live"), "{text}");
    assert_eq!(w.state(), TaskState::Working, "the lead keeps working");
    let (is_error, text) = w.user_drop(&part.name.to_string(), "not needed");
    assert!(!is_error, "{text}");
    assert_eq!(
        w.store.task(part.id).unwrap().state,
        TaskState::Closed,
        "the dropped part closed"
    );
    assert_eq!(
        w.state(),
        TaskState::Working,
        "dropping a part leaves its lead"
    );
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({ "summary": "built" }));
    assert!(is_error && text.contains("lead-close-unasked"), "{text}");
    assert!(
        text.contains("Close it (Recommended)"),
        "the refusal names the ask: {text}"
    );
    give_close_go(&mut w, "Close it (Recommended)");
    let mut server = w.server(identity);
    let message = json!({
        "jsonrpc": "2.0", "id": 9, "method": "tools/call",
        "params": { "name": "done", "arguments": { "summary": "built" } },
    });
    let reply = server.handle(&message).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    server.finish_pending().unwrap();
    assert!(
        matches!(w.state(), TaskState::Closing | TaskState::Closed),
        "the lead closes once its parts are closed"
    );
}

fn give_close_go(w: &mut World, answer: &str) {
    let asked = ask_input(&["Close it (Recommended)", "Keep it open"], "Close");
    w.pre("AskUserQuestion", &asked);
    let input = json!({
        "tool_name": "AskUserQuestion",
        "tool_input": asked,
        "tool_response": { "answers": { "Ship?": answer } },
    });
    w.hook(HookEvent::PostToolUse, &input);
}

#[test]
fn a_lead_closes_only_after_the_users_go_unless_ask_before_close_is_off() {
    let mut w = world_flagged(LEADS, "", false, "task", CloseMode::Confirm, None);
    w.start();
    w.reported();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({ "summary": "built" }));
    assert!(is_error && text.contains("lead-close-unasked"), "{text}");
    give_close_go(&mut w, "Keep it open");
    let (is_error, text) = w.tool(identity.clone(), "done", &json!({ "summary": "built" }));
    assert!(
        is_error && text.contains("lead-close-unasked"),
        "keep it open is no go: {text}"
    );
    assert_eq!(w.state(), TaskState::Working, "the lead keeps working");
    give_close_go(&mut w, "Close it (Recommended)");
    assert!(
        w.events().iter().any(|event| event.kind == "close-go"),
        "the go is recorded"
    );
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "built" }));
    assert!(!is_error, "{text}");

    let mut off = world(&format!("{LEADS}ask_before_close = false\n"), false);
    off.start();
    off.reported();
    let identity = worker_identity(&off);
    let (is_error, text) = off.tool(identity, "done", &json!({ "summary": "built" }));
    assert!(
        !is_error,
        "with the setting off a lead closes without asking: {text}"
    );

    let mut plain = world("", false);
    plain.start();
    plain.reported();
    let identity = worker_identity(&plain);
    let (is_error, text) = plain.tool(identity, "done", &json!({ "summary": "built" }));
    assert!(!is_error, "a plain worker never asks: {text}");
}

#[test]
fn a_clean_lead_closes_without_the_users_go_and_the_digest_says_so() {
    let mut w = world(LEADS, false);
    w.start();
    w.reported();
    w.prs.set("sand", pr(PrState::Merged));
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "merged" }));
    assert!(!is_error, "a clean lead closes without asking: {text}");
    assert_eq!(w.state(), TaskState::Closing, "closing");
    assert!(
        !w.events().iter().any(|event| event.kind == "close-go"),
        "no go was needed"
    );
    let closed: Vec<_> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "auto-closed")
        .collect();
    assert_eq!(closed.len(), 1, "recorded once");
    assert_eq!(closed[0].data["prs"][0], PR_URL, "with its pull request");
    let digest = headwork::ops::digest::digest(&w.store, &w.config).unwrap();
    assert!(
        digest
            .lines
            .iter()
            .any(|line| line.starts_with("merged for you demo-sand: ") && line.contains(PR_URL)),
        "{digest:?}"
    );
}

#[test]
fn an_unclean_auto_lead_still_waits_for_the_users_go() {
    let mut w = world(LEADS, false);
    w.start();
    w.reported();
    w.prs.set("sand", pr(PrState::Open));
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "done",
        &json!({ "summary": "unmerged pull request" }),
    );
    assert!(
        is_error && text.contains("lead-close-unasked"),
        "not merged: {text}"
    );
    w.prs.set("sand", pr(PrState::Merged));
    let ask = ask_input(&["Which engine?", "Another"], "Pick");
    w.pre("AskUserQuestion", &ask);
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "merged" }));
    assert!(is_error, "an open ask refuses the close: {text}");
    assert!(
        !w.events().iter().any(|event| event.kind == "auto-closed"),
        "nothing was closed for the user"
    );
}

fn assert_report_missing_then_closes(w: &mut World, done_args: &Value) {
    let identity = worker_identity(w);
    let (is_error, text) = w.tool(identity.clone(), "done", done_args);
    assert!(
        is_error && text.contains("has not sent its report"),
        "{text}"
    );
    assert!(!text.contains("lead-close-unasked"), "{text}");
    assert_eq!(w.state(), TaskState::Working, "still working");
    let (is_error, text) = w.tool(
        identity.clone(),
        "report",
        &json!({ "status": "done", "summary": "finished" }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(identity, "done", done_args);
    assert!(!is_error, "the report was the only thing missing: {text}");
    assert_eq!(w.state(), TaskState::Closing, "closing");
    assert_eq!(
        w.events()
            .iter()
            .filter(|event| event.kind == "auto-closed")
            .count(),
        1,
        "closed on its own"
    );
}

#[test]
fn a_lead_without_a_report_is_told_to_report_and_then_closes_on_its_own() {
    let mut w = world(LEADS, false);
    w.start();
    assert_report_missing_then_closes(&mut w, &json!({ "summary": "finished" }));
}

#[test]
fn a_lead_blocked_on_an_event_reports_and_closes_partial_without_a_close_ask() {
    let mut w = world(LEADS, false);
    w.start();
    let item = w
        .store
        .add_backlog_item(&digest_backlog_item("Wait for the release"), Actor::User)
        .unwrap()
        .id;
    let start = BacklogMove {
        link: Some(w.task.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(item, &start).unwrap();
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "item_block",
        &json!({ "reason": "event", "note": "the release is out Friday" }),
    );
    assert!(!is_error, "{text}");
    assert_report_missing_then_closes(
        &mut w,
        &json!({ "summary": "waiting for the release", "outcome": "partial" }),
    );
}

fn clean_now(w: &World) -> bool {
    let task = w.store.task(w.task.id).unwrap();
    headwork::ops::close::is_clean(&w.store, &task, true).unwrap()
}

#[test]
fn a_merged_auto_lead_is_clean_until_something_is_left_open() {
    let mut w = world(LEADS, false);
    w.start();
    assert!(clean_now(&w), "nothing open");
    let part = w.part("review");
    assert!(!clean_now(&w), "a live part");
    drop(part);
    let mut kept = world(LEADS, false);
    kept.start();
    kept.store
        .append_event(
            Actor::Hook,
            Some(kept.task.id),
            None,
            "close-kept",
            &json!({}),
        )
        .unwrap();
    assert!(!clean_now(&kept), "the user kept it open");
    kept.store
        .append_event(
            Actor::Hook,
            Some(kept.task.id),
            None,
            "close-go",
            &json!({}),
        )
        .unwrap();
    assert!(clean_now(&kept), "a later go clears it");
    let mut broken = world(LEADS, false);
    broken.start();
    broken
        .store
        .append_event(
            Actor::Worker,
            Some(broken.task.id),
            None,
            "review-planned",
            &json!({ "error": "no flow" }),
        )
        .unwrap();
    assert!(!clean_now(&broken), "its planned review never ran");
}

fn clean_unmerged(w: &World) -> bool {
    let task = w.store.task(w.task.id).unwrap();
    headwork::ops::close::is_clean(&w.store, &task, false).unwrap()
}

fn record_pr(w: &mut World) {
    let pr = headwork_store::NewPr {
        repo: "o/r".to_owned(),
        number: 1,
        url: "https://github.com/o/r/pull/1".to_owned(),
    };
    w.store
        .record_report(w.task.id, "s", "review", "pr", &[], Some(&pr))
        .unwrap();
}

#[test]
fn a_task_without_a_pull_request_is_clean_once_its_report_reached_its_parent() {
    let mut w = world(LEADS, false);
    w.start();
    assert!(!clean_unmerged(&w), "no report yet");
    w.reported();
    assert!(clean_unmerged(&w), "report sent, no pull request");
}

#[test]
fn a_task_without_a_pull_request_stays_unclean_while_something_is_left() {
    let keep = world(LEADS, true);
    keep.reported();
    assert!(!clean_unmerged(&keep), "keep");
    let kept = world(LEADS, false);
    kept.reported();
    kept.store
        .append_event(
            Actor::Hook,
            Some(kept.task.id),
            None,
            "close-kept",
            &json!({}),
        )
        .unwrap();
    assert!(!clean_unmerged(&kept), "close-kept");
    let mut asking = world(LEADS, false);
    asking.start();
    asking.reported();
    asking.pre(
        "AskUserQuestion",
        &ask_input(&["Which engine?", "Another"], "Pick"),
    );
    assert!(!clean_unmerged(&asking), "a waiting ask");
    let mut parted = world(LEADS, false);
    parted.start();
    parted.reported();
    let _part = parted.part("review");
    assert!(!clean_unmerged(&parted), "a live part");
    let mut unmerged = world(LEADS, false);
    unmerged.start();
    unmerged.reported();
    record_pr(&mut unmerged);
    assert!(!clean_unmerged(&unmerged), "an unmerged pull request");
    assert!(clean_now(&unmerged), "the same pull request merged");
}

#[test]
fn a_pull_request_closed_unmerged_does_not_make_a_task_unclean() {
    let mut w = world(LEADS, false);
    w.start();
    w.reported();
    record_pr(&mut w);
    assert!(!clean_unmerged(&w), "an open pull request");
    w.store
        .record_pr(
            w.task.id,
            &headwork_store::PrSeen {
                repo: "o/r",
                number: 1,
                url: "https://github.com/o/r/pull/1",
                state: "closed",
            },
            Actor::Tick,
        )
        .unwrap();
    assert!(clean_unmerged(&w), "the pull request was closed");
    for state in ["open", "merged"] {
        w.store
            .record_pr(
                w.task.id,
                &headwork_store::PrSeen {
                    repo: "o/r",
                    number: 2,
                    url: "https://github.com/o/r/pull/2",
                    state,
                },
                Actor::Tick,
            )
            .unwrap();
        assert_eq!(
            clean_unmerged(&w),
            state == "merged",
            "{state} beside a closed one"
        );
    }
    assert!(clean_unmerged(&w), "a merged one beside a closed one");
}

#[test]
fn a_task_with_a_running_job_is_unclean_whatever_else_holds() {
    let mut w = world(LEADS, false);
    w.start();
    w.reported();
    assert!(clean_unmerged(&w), "nothing runs");
    let argv = ["render".to_owned()];
    w.store
        .register_job(
            &headwork_store::NewJob {
                task_id: Some(w.task.id),
                session_id: None,
                project: "demo",
                label: "render",
                park_policy: headwork_core::config::ParkPolicy::Rerun,
                argv: &argv,
                cwd: "S:/w",
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: "S:/w/render.log",
            },
            Actor::Worker,
        )
        .unwrap();
    assert!(!clean_unmerged(&w), "a running job");
    assert!(!clean_now(&w), "a running job, merged");
}

#[test]
fn a_task_without_a_pull_request_follows_the_review_rules_too() {
    let mut w = world_flagged(REVIEWS, "", false, "task", CloseMode::AutoWhenClean, None);
    w.start();
    w.reported();
    assert!(clean_unmerged(&w), "no review");
    let review = w
        .store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    assert!(!clean_unmerged(&w), "an open review");
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "UPDATE reviews SET state = 'cancelled' WHERE id = ?1",
        [review.id],
    )
    .unwrap();
    assert!(clean_unmerged(&w), "cancelled");
    db.execute(
        "UPDATE reviews SET state = 'failed' WHERE id = ?1",
        [review.id],
    )
    .unwrap();
    assert!(!clean_unmerged(&w), "failed");
}

#[test]
fn a_merged_task_whose_newest_review_was_cancelled_is_clean_but_a_failed_one_is_not() {
    let mut w = world_flagged(REVIEWS, "", false, "task", CloseMode::AutoWhenClean, None);
    w.start();
    let review = w
        .store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "UPDATE reviews SET state = 'cancelled' WHERE id = ?1",
        [review.id],
    )
    .unwrap();
    assert!(clean_now(&w), "cancelled review of a merged task");
    db.execute(
        "UPDATE reviews SET state = 'failed' WHERE id = ?1",
        [review.id],
    )
    .unwrap();
    assert!(!clean_now(&w), "failed review");
}

#[test]
fn a_merged_task_whose_planned_review_never_started_is_clean() {
    let w = world_flagged(
        REVIEWS,
        "",
        false,
        "task",
        CloseMode::AutoWhenClean,
        Some(Level::Standard),
    );
    assert!(clean_now(&w), "planned, no review row, merged");
    let task = w.store.task(w.task.id).unwrap();
    let go = headwork::ops::close::close_go(&w.store, &w.config, &task, true).unwrap();
    assert_eq!(go, headwork_core::lifecycle::CloseGo::Clear, "no go needed");
}

#[test]
fn a_merged_task_with_an_open_review_is_not_clean() {
    let mut w = world_flagged(
        REVIEWS,
        "",
        false,
        "task",
        CloseMode::AutoWhenClean,
        Some(Level::Standard),
    );
    w.start();
    w.store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    assert!(!clean_now(&w), "open review");
}

#[test]
fn confirm_mode_still_awaits_the_go_for_a_merged_task() {
    let w = world_flagged(
        REVIEWS,
        "",
        false,
        "task",
        CloseMode::Confirm,
        Some(Level::Standard),
    );
    let task = w.store.task(w.task.id).unwrap();
    let go = headwork::ops::close::close_go(&w.store, &w.config, &task, true).unwrap();
    assert_eq!(
        go,
        headwork_core::lifecycle::CloseGo::Awaiting,
        "confirm asks"
    );
}

#[test]
fn note_auto_close_records_only_a_lead_closing_by_its_mode() {
    let count = |w: &World| {
        w.events()
            .iter()
            .filter(|event| event.kind == "auto-closed")
            .count()
    };
    let note = |w: &World| {
        let task = w.store.task(w.task.id).unwrap();
        let env = Env {
            home: &w.home,
            config: &w.config,
            host: &w.host,
            exe: Path::new(EXE),
            actor: Actor::Worker,
        };
        headwork::ops::close::note_auto_close(&w.store, &env, &task).unwrap();
    };
    let auto = world(LEADS, false);
    note(&auto);
    assert_eq!(count(&auto), 1, "an auto lead");
    let confirm = world_flagged(LEADS, "", false, "task", CloseMode::Confirm, None);
    note(&confirm);
    assert_eq!(count(&confirm), 0, "confirm");
    let silent = world_flagged(LEADS, "", false, "task", CloseMode::Silent, None);
    note(&silent);
    assert_eq!(count(&silent), 0, "silent");
    let given = world(LEADS, false);
    given
        .store
        .append_event(
            Actor::Hook,
            Some(given.task.id),
            None,
            "close-go",
            &json!({}),
        )
        .unwrap();
    note(&given);
    assert_eq!(count(&given), 0, "the user's go was given");
    let plain = world("", false);
    note(&plain);
    assert_eq!(count(&plain), 0, "no lead");
}

#[test]
fn an_open_ask_makes_the_go_awaiting_and_a_refused_close_logs_nothing() {
    let mut w = world(LEADS, false);
    w.start();
    let task = w.store.task(w.task.id).unwrap();
    let go = |w: &World| headwork::ops::close::close_go(&w.store, &w.config, &task, true).unwrap();
    assert_eq!(go(&w), headwork_core::lifecycle::CloseGo::Clear, "clean");
    let ask = ask_input(&["Which engine?", "Another"], "Pick");
    w.pre("AskUserQuestion", &ask);
    assert_eq!(
        go(&w),
        headwork_core::lifecycle::CloseGo::Awaiting,
        "open ask"
    );
    w.reported();
    let (is_error, _) = w.tool(worker_identity(&w), "done", &json!({ "summary": "x" }));
    assert!(is_error, "refused");
    assert!(
        !w.events().iter().any(|event| event.kind == "auto-closed"),
        "a refused close logs nothing"
    );
}

#[test]
fn an_open_review_makes_the_task_unclean() {
    let mut w = world_flagged(REVIEWS, "", false, "task", CloseMode::AutoWhenClean, None);
    let _part = started_review(&mut w, 1);
    assert!(!clean_now(&w), "a review is open");
}

#[test]
fn a_part_less_open_review_and_a_newest_review_not_done_make_the_task_unclean() {
    let mut w = world_flagged(REVIEWS, "", false, "task", CloseMode::AutoWhenClean, None);
    w.start();
    assert!(clean_now(&w), "nothing open");
    let review = w
        .store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    assert!(!clean_now(&w), "a requested review is open");
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "UPDATE reviews SET state = 'failed' WHERE id = ?1",
        [review.id],
    )
    .unwrap();
    assert!(!clean_now(&w), "the newest review failed");
    db.execute(
        "UPDATE reviews SET state = 'done' WHERE id = ?1",
        [review.id],
    )
    .unwrap();
    assert!(clean_now(&w), "the newest review is done");
}

#[test]
fn note_auto_close_skips_a_dropped_task() {
    let mut w = world(LEADS, false);
    w.start();
    w.store
        .transition(w.task.id, &Trigger::Drop, Actor::User)
        .unwrap();
    let task = w.store.task(w.task.id).unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    headwork::ops::close::note_auto_close(&w.store, &env, &task).unwrap();
    assert!(
        !w.events().iter().any(|event| event.kind == "auto-closed"),
        "dropped"
    );
}

#[test]
fn a_kept_auto_lead_is_never_clean() {
    let w = world(LEADS, true);
    let task = w.store.task(w.task.id).unwrap();
    let clean = headwork::ops::close::is_clean(&w.store, &task, true).unwrap();
    assert!(!clean, "a keep task asks");
}

#[test]
fn a_silent_lead_closes_without_the_users_go() {
    let mut w = world_of(LEADS, "", false, SILENT_KIND);
    let rules = context(&w.start());
    assert!(
        rules.contains("You are the lead of this task")
            && !rules.contains(ASK_BEFORE_CLOSE_HEADING),
        "a silent lead is not told to ask: {rules}"
    );
    w.reported();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "built" }));
    assert!(!is_error, "a silent lead closes without asking: {text}");
    assert!(
        !w.events().iter().any(|event| event.kind == "close-go"),
        "no go was needed"
    );
}

#[test]
fn a_leads_own_headwork_close_waits_for_the_users_go() {
    let mut w = world_flagged(LEADS, "", false, "task", CloseMode::Confirm, None);
    w.start();
    w.reported();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    let refused = headwork::ops::close::begin_own_close(&mut w.store, &env, &w.prs, w.task.id);
    assert!(
        refused.is_err_and(|error| error.to_string().contains("lead-close-unasked")),
        "the self-close is refused without a go"
    );
    assert_eq!(w.state(), TaskState::Working, "the lead keeps working");
    assert!(
        w.events().iter().any(|event| event.kind == "close-refused"),
        "the refusal is logged"
    );
    give_close_go(&mut w, "Close it (Recommended)");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    headwork::ops::close::begin_own_close(&mut w.store, &env, &w.prs, w.task.id).unwrap();
    assert_eq!(w.state(), TaskState::Closing, "closing after the go");
}

#[test]
fn dropping_a_lead_drops_and_closes_its_parts_first() {
    let mut w = world(LEADS, false);
    w.start();
    let running = w.part("review");
    let second = w.part("render");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let pumped = headwork::ops::spawn::pump(&mut w.store, &env).unwrap();
    assert_eq!(pumped.len(), 2, "{pumped:?}");
    assert!(
        matches!(
            pumped[0].outcome,
            headwork::ops::spawn::Outcome::Started { .. }
        ),
        "the first part starts: {pumped:?}"
    );
    assert!(
        matches!(
            pumped[1].outcome,
            headwork::ops::spawn::Outcome::Started { .. }
        ),
        "the second part starts too: {pumped:?}"
    );
    let (is_error, text) = w.user_drop(&w.task.name.to_string(), "stop it all");
    assert!(!is_error, "{text}");
    for (id, what) in [
        (running.id, "running part"),
        (second.id, "second part"),
        (w.task.id, "lead"),
    ] {
        assert_eq!(w.store.task(id).unwrap().state, TaskState::Closed, "{what}");
    }
    let cascaded = w
        .store
        .events(EventFilter {
            task: Some(running.id),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .any(|event| event.kind == "drop-cascade");
    assert!(cascaded, "the part's drop is logged as the lead's cascade");
}

fn part_spawn(w: &mut World, arguments: &Value) -> (bool, String) {
    let identity = worker_identity(w);
    w.tool(identity, "part_spawn", arguments)
}

fn part_named(w: &World, slug: &str) -> Task {
    w.store.find_task(&format!("demo-{slug}")).unwrap().unwrap()
}

#[test]
fn only_a_lead_sees_and_calls_the_part_tools() {
    let mut w = world(LEADS, false);
    let names = w.tool_names(worker_identity(&w));
    assert!(
        names.contains(&"part_spawn".to_owned()) && names.contains(&"part_drop".to_owned()),
        "{names:?}"
    );
    let mut plain = world("", false);
    let names = plain.tool_names(worker_identity(&plain));
    assert!(
        !names.iter().any(|name| name.starts_with("part_")),
        "{names:?}"
    );
    let (is_error, text) = part_spawn(
        &mut plain,
        &json!({ "slug": "review", "brief": "Review it." }),
    );
    assert!(is_error && text.contains("not a lead"), "{text}");
}

#[test]
fn a_part_is_linked_to_its_leads_item_so_it_stores_its_report_there() {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, MoveVia, Target,
    };
    use headwork_store::{BacklogMove, ItemShape};
    let mut w = world(LEADS, false);
    w.start();
    let draft = BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: "Lead item".to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let item = w
        .store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id;
    let start = BacklogMove {
        link: Some(w.task.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(item, &start).unwrap();
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-review");
    assert_eq!(
        w.store.task_items(part.id.0).unwrap().single(),
        Some(item),
        "the part works on the lead's item"
    );
}

#[test]
fn part_spawn_names_the_part_after_its_lead_in_the_leads_project() {
    let mut w = world(LEADS, false);
    w.start();
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-review");
    assert_eq!(
        part.shape,
        TaskShape::Part { parent: w.task.id },
        "a part of the lead"
    );
    assert_eq!(part.project().as_str(), "demo", "the lead's project");
    assert_eq!(part.state, TaskState::Spawning, "it starts: {text}");
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "sand-render", "brief": "Render it." }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(
        part_named(&w, "sand-render").state,
        TaskState::Spawning,
        "an already prefixed slug is kept, and the second part starts too"
    );
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "port", "brief": "Port it.", "project": "other" }),
    );
    assert!(is_error && text.contains("new task"), "{text}");
}

#[test]
fn a_part_of_a_worktree_lead_carries_no_user_only_command() {
    let mut w = world("enforce = true\n[leads]\nenabled = true\n", false);
    w.start();
    answer_allow(
        &mut w,
        "scripts/publish.sh --all",
        "Allow it for this task (Recommended)",
    );
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "ship", "brief": "Run `scripts/publish.sh --all`." }),
    );
    assert!(
        is_error && text.contains("main checkout"),
        "publishing runs in the main checkout: {text}"
    );
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "fix", "brief": "Fix it. Never run `scripts/publish.sh`." }),
    );
    assert!(!is_error, "a forbidden command names nothing: {text}");
    assert!(
        !part_named(&w, "sand-fix").in_main,
        "a part without a go stays in a worktree"
    );
}

#[test]
fn a_part_carries_only_the_user_only_commands_its_lead_was_allowed() {
    let mut w = world_of(LEADS, "main_only = [\"publish\"]", false, "publish");
    assert!(w.task.in_main, "the lead runs in the main checkout");
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "ship", "brief": "Then run `scripts/publish.sh --all`." }),
    );
    assert!(
        is_error && text.contains("has not allowed its lead"),
        "nothing allowed yet: {text}"
    );
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "fix", "brief": "Fix it. Never run `scripts/publish.sh`." }),
    );
    assert!(!is_error, "a forbidden command names nothing: {text}");
    answer_allow(
        &mut w,
        "scripts/publish.sh --all",
        "Allow it for this task (Recommended)",
    );
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "ship", "brief": "Publish with `scripts/publish.sh --all`." }),
    );
    assert!(!is_error, "the lead was allowed it: {text}");
    let part = part_named(&w, "sand-ship");
    assert!(
        part.in_main && part.kind == "publish",
        "it runs in the main checkout under its lead's kind"
    );
    assert!(
        w.store.user_only_allowed(part.id).unwrap().is_empty(),
        "the lead's go is not the part's"
    );
}

#[test]
fn part_spawn_refuses_the_removed_allow_ask_argument() {
    let mut w = world(LEADS, false);
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "ship", "brief": "Ship it.", "allow_ask": ["scripts/publish.sh --all"] }),
    );
    assert!(
        is_error && text.contains("`allow_ask` is removed: the part asks the user itself"),
        "{text}"
    );
    assert!(
        w.store.find_task("demo-sand-ship").unwrap().is_none(),
        "no part was made"
    );
}

#[test]
fn part_spawn_on_fable_waits_for_the_users_approval() {
    let mut w = world(LEADS, false);
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "render", "brief": "Render it.", "model": "fable" }),
    );
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-render");
    assert!(
        part.fable_ask.is_some(),
        "Fable raises the user's approval ask"
    );
    assert_eq!(part.state, TaskState::Queued, "and waits for it");
    assert!(text.contains("approval"), "{text}");
}

fn answered(w: &mut World, header: &str, question: &str, options: &[&str], answer: &str) {
    let options: Vec<Value> = options
        .iter()
        .map(|label| json!({ "label": label, "description": "d" }))
        .collect();
    let asked = json!({ "questions": [{
        "question": question, "header": header, "options": options, "multiSelect": false,
    }] });
    w.post("PushNotification", &json!({}));
    w.post("SendUserFile", &json!({}));
    let reply = w.pre("AskUserQuestion", &asked);
    assert_eq!(reply.exit, 0, "the ask passes: {:?}", reply.stderr);
    w.hook(
        HookEvent::PostToolUse,
        &json!({
            "tool_name": "AskUserQuestion",
            "tool_input": asked,
            "tool_response": { "answers": { question: answer } },
        }),
    );
}

fn answer_fable(w: &mut World, named: &str) {
    answered(
        w,
        "Allow",
        &format!("May this task use `{named}`?"),
        &["Allow it for this task (Recommended)", "Keep it mine"],
        "Allow it for this task (Recommended)",
    );
}

fn fable_agent() -> Value {
    json!({ "model": "fable", "prompt": "Audit the store." })
}

fn assert_refused(w: &mut World, tool: &str, input: &Value, rule: &str) {
    let reply = w.pre(tool, input);
    assert_eq!(reply.exit, 2, "{rule}: refused, not only logged");
    let reason = reply.stderr.unwrap_or_default();
    assert!(
        reason.starts_with(&format!("headwork rule {rule}: ")),
        "{reason}"
    );
    assert_eq!(
        w.denies().first(),
        Some(&("deny".to_owned(), rule.to_owned())),
        "logged as a deny"
    );
}

#[test]
fn the_seven_promoted_rules_refuse_the_call() {
    let merge = json!({ "command": "gh pr merge 5 --squash" });
    for rule in [
        "worker-edit-outside",
        "worker-default-branch",
        "reset-soft-moving",
        "merge-ask-unanswered",
        "merge-auto-comment",
        "worker-fable",
        "worker-force-push",
    ] {
        let mut w = world("", false);
        w.start();
        let (tool, input) = match rule {
            "worker-edit-outside" => {
                let outside = w.dir.path().join("demo").join("src.rs");
                let path = outside.display().to_string();
                ("Write", json!({ "file_path": path, "content": "x" }))
            }
            "worker-force-push" => ("Bash", json!({ "command": "git push -f origin sand" })),
            "worker-default-branch" => {
                w.git = FixedGit::on("master");
                ("Bash", json!({ "command": "git commit -m x" }))
            }
            "reset-soft-moving" => (
                "Bash",
                json!({ "command": "git reset --soft origin/master" }),
            ),
            "merge-ask-unanswered" => ("Bash", merge.clone()),
            "merge-auto-comment" => {
                w.store
                    .set_task_merge(
                        w.task.id,
                        MergeMode::Auto,
                        headwork_core::DecidedBy::User,
                        Actor::User,
                    )
                    .unwrap();
                user_comment(&mut w, "IC_1", None);
                ("Bash", merge.clone())
            }
            _ => ("Agent", fable_agent()),
        };
        assert_refused(&mut w, tool, &input, rule);
    }
}

#[test]
fn a_session_on_master_commits_on_a_new_branch_or_in_a_temp_repository() {
    let mut w = world("", false);
    w.start();
    w.git = FixedGit::on("master");
    let repo = w.dir.path().join("temp").join("probe");
    std::fs::create_dir_all(&repo).unwrap();
    common::new_repo(&repo);
    let repo = repo.display().to_string().replace('\\', "/");
    for command in [
        "git switch -c a-b && git commit -m x".to_owned(),
        format!("cd {repo} && git commit -m x"),
        format!("git -C {repo} commit -m x"),
    ] {
        let reply = w.pre("Bash", &json!({ "command": command }));
        assert_eq!(reply, HookReply::default(), "{command}");
    }
    assert!(w.denies().is_empty(), "{:?}", w.denies());
}

#[test]
fn a_merge_ask_task_merges_after_the_users_merge_answer() {
    let mut w = world("", false);
    w.start();
    let merge = json!({ "command": "gh pr merge 5 --squash" });
    assert_eq!(w.pre("Bash", &merge).exit, 2, "not asked yet");
    answered(
        &mut w,
        "Merge",
        "Merge the pull request?",
        &["Merge (Recommended)", "Drop it"],
        "Merge (Recommended)",
    );
    assert_eq!(w.pre("Bash", &merge), HookReply::default(), "answered");
}

#[test]
fn an_auto_task_merges_once_every_comment_has_its_reply() {
    let mut w = world("", false);
    w.start();
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let ids = [
        user_comment(&mut w, "IC_1", None),
        user_comment(&mut w, "PRRC_2", Some("PRRT_2")),
    ];
    let merge = json!({ "command": "gh pr merge 5 --squash" });
    for id in ids {
        assert_eq!(w.pre("Bash", &merge).exit, 2, "comment {id} waits");
        let identity = worker_identity(&w);
        let (is_error, text) = w.tool(
            identity,
            "pr_reply",
            &json!({ "comment_id": id, "body": "Done." }),
        );
        assert!(!is_error, "{text}");
    }
    assert_eq!(w.pre("Bash", &merge), HookReply::default(), "all answered");
}

#[test]
fn a_fable_subagent_goes_after_an_allow_answer_that_names_fable() {
    let mut w = world("", false);
    w.start();
    answer_fable(&mut w, "opus");
    assert_eq!(
        w.pre("Agent", &fable_agent()).exit,
        2,
        "an answer naming something else opens nothing"
    );
    answered(
        &mut w,
        "Allow",
        "May this task use `Fable`?",
        &["Allow it for this task (Recommended)", "Keep it mine"],
        "Keep it mine",
    );
    assert_eq!(w.pre("Agent", &fable_agent()).exit, 2, "kept");
    answer_fable(&mut w, "git push origin e12-fable-audit");
    assert_eq!(
        w.pre("Agent", &fable_agent()).exit,
        2,
        "a command that only holds the word opens nothing"
    );
    answered(
        &mut w,
        "Review",
        "May this task use `Fable`?",
        &["Allow it for this task (Recommended)", "Keep it mine"],
        "Allow it for this task (Recommended)",
    );
    assert_eq!(w.pre("Agent", &fable_agent()).exit, 2, "another header");
    answer_fable(&mut w, "Fable");
    assert_eq!(
        w.pre("Agent", &fable_agent()),
        HookReply::default(),
        "allowed for this task"
    );
}

#[test]
fn a_fable_part_keeps_its_own_approval_after_its_lead_was_allowed() {
    let mut w = world(LEADS, false);
    w.start();
    answer_fable(&mut w, "Fable");
    assert!(w.store.fable_allowed(w.task.id).unwrap(), "the lead");
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "render", "brief": "Render it.", "model": "fable" }),
    );
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-render");
    assert!(part.fable_ask.is_some(), "the part raises its own ask");
    assert_eq!(part.state, TaskState::Queued, "and waits for it");
    assert!(!w.store.fable_allowed(part.id).unwrap(), "not opened");
}

#[test]
fn a_part_on_opus_needs_a_reason_and_it_is_recorded() {
    let mut w = world(LEADS, false);
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "audit", "brief": "Audit it.", "model": "opus" }),
    );
    assert!(is_error && text.contains("reason"), "{text}");
    assert!(
        w.store.find_task("demo-sand-audit").unwrap().is_none(),
        "no part without a reason"
    );
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "audit", "brief": "Audit it.", "model": "opus", "opus_reason": "security audit" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(
        part_named(&w, "sand-audit").model,
        Model::Opus,
        "the model is kept"
    );
}

#[test]
fn part_spawn_after_names_another_part_of_the_same_lead() {
    let mut w = world(LEADS, false);
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "render", "brief": "Render it.", "after": "review" }),
    );
    assert!(is_error && text.contains("not a part"), "{text}");
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "render", "brief": "Render it.", "after": "demo-sand" }),
    );
    assert!(
        is_error && text.contains("not a part"),
        "the lead itself: {text}"
    );
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    let review = part_named(&w, "sand-review");
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "render", "brief": "Render it.", "after": "review" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(
        part_named(&w, "sand-render").depends_on,
        Some(review.id),
        "after becomes the dependency"
    );
}

#[test]
fn part_drop_drops_only_the_leads_own_parts() {
    let mut w = world(LEADS, false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "part_drop",
        &json!({ "name": "demo-sand" }),
    );
    assert!(
        is_error && text.contains("not a part"),
        "the lead itself: {text}"
    );
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(
        identity,
        "part_drop",
        &json!({ "name": "review", "reason": "not needed" }),
    );
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-review");
    assert_eq!(part.state, TaskState::Closed, "the part closed");
    assert_eq!(w.state(), TaskState::Working, "the lead goes on");
    for state in ["closed", "closing"] {
        set_task_state(&w, &part, state);
        let identity = worker_identity(&w);
        let events = w.events().len();
        let (is_error, text) = w.tool(identity, "part_drop", &json!({ "name": "review" }));
        assert!(
            !is_error && text.contains(&format!("already {state}")),
            "{text}"
        );
        assert_eq!(
            w.store.task(part.id).unwrap().state.to_string(),
            state,
            "the part stays as it was"
        );
        assert!(w.events().len() <= events + 1, "nothing is dropped again");
    }
}

/// Makes `link` a symlink (a junction on Windows) to the folder `target`.
fn link_folder(target: &Path, link: &Path) {
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(target, link).is_ok();
    #[cfg(windows)]
    let linked = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .is_ok_and(|status| status.success());
    assert!(linked, "the link was made");
}

#[test]
fn a_path_only_output_reads_the_tasks_own_worktree_and_nothing_a_link_leads_to() {
    let mut w = world("", false);
    w.start();
    let id = link_item_to_task(&mut w);
    let tree = w.dir.path().join("demo-sand");
    let outside = w.dir.path().join("outside");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(tree.join("report.md"), "from the worktree\n").unwrap();
    std::fs::write(outside.join("secret.md"), "secret\n").unwrap();
    let forward = |path: &Path| path.display().to_string().replace('\\', "/");
    let add = |w: &mut World, path: String| {
        let identity = worker_identity(w);
        w.tool(
            identity,
            "item_output_add",
            &json!({ "kind": "report", "title": "Report", "path": path }),
        )
    };
    let inside = forward(&tree.join("report.md"));
    let (is_error, text) = add(&mut w, inside.clone());
    assert!(!is_error, "{text}");
    assert_eq!(
        w.store.item_outputs(id).unwrap().current[0].body,
        "from the worktree\n",
        "the file's text is the body"
    );
    assert!(
        w.store.output_export_hash(&inside).unwrap().is_none(),
        "the file is only read, not counted as written"
    );
    let mut refused = vec![
        forward(&outside.join("secret.md")),
        format!("{}/../outside/secret.md", forward(&tree)),
    ];
    link_folder(&outside, &tree.join("link"));
    refused.push(forward(&tree.join("link").join("secret.md")));
    for path in refused {
        let (is_error, text) = add(&mut w, path.clone());
        assert!(
            is_error && text.contains("is not under your task's worktree"),
            "{path}: {text}"
        );
    }
    let (is_error, text) = add(&mut w, forward(&tree.join("reprot.md")));
    assert!(
        is_error && text.contains("reading") && !text.contains("is not under"),
        "a missing file is named as one: {text}"
    );
    let main = w.dir.path().join("demo");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::write(main.join("report.md"), "from the main checkout\n").unwrap();
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE tasks SET in_main = 1 WHERE id = ?1",
            rusqlite::params![w.task.id.0],
        )
        .unwrap();
    let (is_error, text) = add(&mut w, forward(&main.join("report.md")));
    assert!(
        is_error && text.contains("is not under"),
        "a main-only task has no worktree of its own: {text}"
    );
}

#[test]
fn a_leads_board_lists_only_its_own_project() {
    let mut w = world_in(
        LEADS,
        "
[project.other]
main = \"@DIR@/other\"
worktree_new = \"builtin\"
worktree_remove = \"builtin\"
worktree_path = \"{main}-{slug}\"
deliver = \"scripts/ship.sh\"
merge = \"deliver\"
",
        false,
    );
    w.start();
    let projects = |text: &str| -> Vec<String> {
        let board: Value = serde_json::from_str(text).unwrap();
        board["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|project| project["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, text) = w.tool(worker_identity(&w), "board", &json!({}));
    assert_eq!(projects(&text), ["demo"], "the lead's board");
}

#[test]
fn a_lead_with_a_live_part_may_stop_and_wait() {
    let mut w = world(LEADS, false);
    w.start();
    let stop = json!({ "last_assistant_message": "The part runs." });
    w.hook(HookEvent::Stop, &stop);
    assert!(
        w.denies().iter().any(|(_, rule)| rule == "stop-unfinished"),
        "without a part the silent stop is unfinished"
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    let before = w.denies().len();
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        w.denies().len(),
        before,
        "a lead waiting on its part may stop"
    );
}

fn reviewed_by_part(w: &mut World, state: &str) -> (i64, Task) {
    let part = w.part("review");
    (review_by(w, &part, state), part)
}

/// Opens a review of the world's task in this state with `part` as its reviewer and returns its id.
fn review_by(w: &mut World, part: &Task, state: &str) -> i64 {
    let review = w
        .store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    w.store
        .set_review_target(review.id, Some(part.id), "base", "head", Actor::Tick)
        .unwrap();
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "UPDATE reviews SET state = ?1 WHERE id = ?2",
        rusqlite::params![state, review.id],
    )
    .unwrap();
    review.id
}

fn set_task_state(w: &World, task: &Task, state: &str) {
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE tasks SET state = ?1 WHERE id = ?2",
            rusqlite::params![state, task.id.0],
        )
        .unwrap();
}

fn refused_stop(w: &mut World) -> Option<String> {
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    let before = w.denies().len();
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "The part runs." }),
    );
    (w.denies().len() > before).then(|| {
        w.events()
            .into_iter()
            .rfind(|event| event.kind == "deny" || event.kind == "would-deny")
            .and_then(|event| event.data["reason"].as_str().map(str::to_owned))
            .unwrap()
    })
}

#[test]
fn a_lead_whose_review_delivered_may_not_sit_and_wait() {
    let mut w = world(LEADS, false);
    w.start();
    let (review, part) = reviewed_by_part(&mut w, "delivered");
    let reason = refused_stop(&mut w).unwrap();
    assert!(
        reason.contains(&format!(
            "{} will not wake you: review {review} delivered its findings",
            part.name
        )) && reason.contains("review_resolve"),
        "{reason}"
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    w.hook(
        HookEvent::PostToolUse,
        &json!({
            "tool_name": "Agent",
            "tool_input": { "run_in_background": true, "prompt": "fix the findings" },
            "tool_response": { "agentId": "a1" },
        }),
    );
    let before = w.denies().len();
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "The subagents fix them." }),
    );
    assert_eq!(
        w.denies().len(),
        before,
        "fixing subagents in the background wake the lead"
    );
}

#[test]
fn a_failed_part_is_named_and_its_lead_may_drop_it() {
    let mut w = world(LEADS, false);
    w.start();
    let part = w.part("review");
    set_task_state(&w, &part, "failed");
    let reason = refused_stop(&mut w).unwrap();
    assert!(
        reason.contains(&format!("{} will not wake you: it failed", part.name))
            && reason.contains("part_drop"),
        "{reason}"
    );
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "part_drop",
        &json!({ "name": "review" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(w.store.task(part.id).unwrap().state, TaskState::Closed);
}

#[test]
fn a_closing_reviewer_does_not_excuse_a_lead_with_an_open_pull_request() {
    let mut w = world(LEADS, false);
    w.start();
    let (_, part) = reviewed_by_part(&mut w, "done");
    set_task_state(&w, &part, "closing");
    w.store
        .record_pr(
            w.task.id,
            &headwork_store::PrSeen {
                repo: "acme/demo",
                number: 9,
                url: "https://github.com/acme/demo/pull/9",
                state: "open",
            },
            Actor::Worker,
        )
        .unwrap();
    set_task_state(&w, &w.task, "in_review");
    let reason = refused_stop(&mut w).unwrap();
    assert!(
        reason.contains("headwork wait") && !reason.contains("will not wake you"),
        "{reason}"
    );
    set_task_state(&w, &w.task, "merged");
    assert!(
        refused_stop(&mut w).is_none(),
        "a merged lead waits for its closing part"
    );
}

/// Gives `part` a live session of the fake `claude` and returns the session's id.
fn live_session(w: &mut World, part: &Task) -> String {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    headwork::ops::spawn::pump(&mut w.store, &env).unwrap();
    let session = w.store.session_of(part.id).unwrap().unwrap().id;
    w.store
        .session_launched(
            &session,
            std::process::id(),
            headwork::ops::waiting::FAKE_CLAUDE,
            "job",
        )
        .unwrap();
    w.store
        .transition(
            part.id,
            &Trigger::SessionStarted(headwork_core::lifecycle::SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Hook,
        )
        .unwrap();
    session
}

fn quiet_for(w: &World, session: &str, minutes: u32) {
    let changed = rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE sessions SET last_event_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?1) WHERE id = ?2",
            rusqlite::params![format!("-{minutes} minutes"), session],
        )
        .unwrap();
    assert_eq!(changed, 1, "the session is aged");
}

#[test]
fn a_quiet_reviewer_no_longer_excuses_its_lead() {
    let mut w = world(LEADS, false);
    w.start();
    let (_, part) = reviewed_by_part(&mut w, "rechecking");
    let session = live_session(&mut w, &part);
    quiet_for(&w, &session, 5);
    assert_eq!(
        refused_stop(&mut w),
        None,
        "the reviewer will wake the lead"
    );
    quiet_for(&w, &session, 21);
    let reason = refused_stop(&mut w).unwrap();
    assert!(
        reason.contains(&format!(
            "{} will not wake you: it has been quiet with nothing running; message it or drop it with `part_drop`.",
            part.name
        )),
        "{reason}"
    );
}

#[test]
fn a_part_under_its_own_review_is_excused_only_while_the_reviewer_wakes_it() {
    let mut w = world(LEADS, false);
    w.start();
    let author = w.part("build");
    let reviewer = w.part("review");
    let session = live_session(&mut w, &author);
    w.task = w.store.task(author.id).unwrap();
    w.session = session;
    w.start();
    let review = review_by(&mut w, &reviewer, "rechecking");
    assert_eq!(
        refused_stop(&mut w),
        None,
        "the reviewer will wake the part"
    );
    set_task_state(&w, &reviewer, "failed");
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE reviews SET state = 'delivered' WHERE id = ?1",
            rusqlite::params![review],
        )
        .unwrap();
    let reason = refused_stop(&mut w).unwrap();
    assert!(
        reason.contains(&format!(
            "{} will not wake you: review {review} delivered its findings",
            reviewer.name
        )) && reason.contains("review_resolve"),
        "{reason}"
    );
}

#[test]
fn the_rules_follow_the_tasks_shape() {
    let mut w = world(LEADS, false);
    let lead_rules = context(&w.start());
    assert!(
        lead_rules.contains("You are the lead of this task"),
        "{lead_rules}"
    );
    assert!(
        !lead_rules.contains(PLAIN_LEAD_HEADING),
        "a lead drops the plain section"
    );
    assert!(
        !lead_rules.contains("{parent}") && !lead_rules.contains("{orchestrator}"),
        "{lead_rules}"
    );
    assert!(
        lead_rules.contains(CLOSE_WHEN_CLEAN_HEADING)
            && !lead_rules.contains(ASK_BEFORE_CLOSE_HEADING),
        "a lead closes when clean by default"
    );
    let mut confirm = world_flagged(LEADS, "", false, "task", CloseMode::Confirm, None);
    let confirm_rules = context(&confirm.start());
    assert!(
        confirm_rules.contains(ASK_BEFORE_CLOSE_HEADING)
            && !confirm_rules.contains(CLOSE_WHEN_CLEAN_HEADING),
        "a confirm lead asks before it closes"
    );
    let mut off = world(&format!("{LEADS}ask_before_close = false\n"), false);
    let off_rules = context(&off.start());
    assert!(
        off_rules.contains("You are the lead of this task")
            && !off_rules.contains(ASK_BEFORE_CLOSE_HEADING)
            && !off_rules.contains(CLOSE_WHEN_CLEAN_HEADING),
        "with ask_before_close off both sections are gone: {off_rules}"
    );
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-review");
    w.session = w.store.session_of(part.id).unwrap().unwrap().id;
    let part_rules = context(&w.start());
    assert!(
        part_rules.contains("Your lead is the session `sand`"),
        "a part reports to its lead: {part_rules}"
    );
    assert!(
        !part_rules.contains("You are the lead"),
        "a part is no lead"
    );
    assert!(
        !part_rules.contains(PLAIN_LEAD_HEADING),
        "a part drops the plain section"
    );
    let mut plain = world("", false);
    let plain_rules = context(&plain.start());
    assert!(
        plain_rules.contains(PLAIN_LEAD_HEADING),
        "a plain worker keeps it"
    );
    assert!(
        !plain_rules.contains("You are the lead"),
        "a plain worker is no lead"
    );
    for text in [&lead_rules, &part_rules, &plain_rules] {
        assert!(text.len() < 12_000, "{}", text.len());
    }
}

#[test]
fn a_lead_hears_on_its_next_prompt_which_part_waits_for_the_user() {
    let mut w = world(LEADS, false);
    w.start();
    let part = w.part("review");
    let prompt = json!({ "prompt": "how is it going" });
    assert_eq!(
        w.hook(HookEvent::UserPromptSubmit, &prompt).stdout,
        None,
        "no part waits"
    );
    let ask = headwork_store::NewAsk {
        task_id: Some(part.id),
        session_id: None,
        kind: headwork_core::AskKind::Review,
        question: "Ship it?".to_owned(),
        options: vec!["Ship it".to_owned(), "Drop it".to_owned()],
        header: None,
    };
    w.store.open_ask(&ask, Actor::Hook).unwrap();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &prompt));
    assert!(
        text.contains("part `demo-sand-review` waits for the user in its tab"),
        "{text}"
    );
    assert!(
        !w.tool_names(worker_identity(&w))
            .contains(&"status".to_owned()),
        "not a worker's"
    );
}

fn all_events(w: &World, kind: &str) -> Vec<Value> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .map(|event| event.data)
        .collect()
}

#[test]
fn the_update_tools_dry_run_starts_nothing() {
    let mut w = world("", false);
    w.tool(
        orchestrator_identity(),
        "update",
        &json!({ "dry_run": true }),
    );
    assert!(
        all_events(&w, "update-triggered").is_empty(),
        "a dry run answers in-process"
    );
}

fn ask_and_board(w: &mut World) -> (u32, u32) {
    w.pre("AskUserQuestion", &ask_input(&["Ship", "Hold"], "Ship"));
    let board = w.store.board(false).unwrap();
    (board.live_workers, board.waiting_workers)
}

#[test]
fn a_worker_waiting_on_the_user_with_nothing_running_frees_its_slot() {
    let mut w = world("", false);
    w.start();
    assert_eq!(w.store.board(false).unwrap().live_workers, 1, "working");
    assert_eq!(ask_and_board(&mut w), (0, 1), "the ask frees the slot");
    w.post("AskUserQuestion", &json!({ "answers": "Ship" }));
    let board = w.store.board(false).unwrap();
    assert_eq!(
        (board.live_workers, board.waiting_workers),
        (1, 0),
        "the answer takes it back"
    );
    let marks: Vec<bool> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "session-waiting")
        .map(|event| event.data["waiting"].as_bool().unwrap())
        .collect();
    assert_eq!(marks, [true, false], "marked, then cleared");
}

#[test]
fn a_worker_typed_past_its_ask_takes_its_slot_back() {
    let mut w = world("", false);
    w.start();
    assert_eq!(ask_and_board(&mut w), (0, 1), "waiting");
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "do it another way" }),
    );
    let board = w.store.board(false).unwrap();
    assert_eq!(
        (board.live_workers, board.waiting_workers),
        (1, 0),
        "working again"
    );
}

#[test]
fn a_hook_call_clears_the_idle_mark() {
    let mut w = world("", false);
    w.start();
    let task = w.store.tasks_in(TaskState::Working).unwrap()[0];
    let session = w.store.session_of(task).unwrap().unwrap().id;
    assert!(
        w.store
            .set_session_idle(&session, true, Actor::Tick)
            .unwrap(),
        "marked"
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "back again" }),
    );
    assert!(
        !w.store
            .set_session_idle(&session, false, Actor::Tick)
            .unwrap(),
        "the hook call already cleared it"
    );
    let cleared = w
        .store
        .events(EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .iter()
        .any(|event| {
            event.kind == headwork_store::EVENT_SESSION_IDLE && event.data["idle"] == false
        });
    assert!(cleared, "a session-idle event with idle false was written");
}

#[test]
fn a_worker_running_a_shell_or_a_background_agent_keeps_its_slot() {
    let mut w = world("", false);
    w.start();
    w.slots.set_shell(true);
    assert_eq!(ask_and_board(&mut w), (1, 0), "a background shell is work");
    w.post("AskUserQuestion", &json!({ "answers": "Ship" }));
    w.slots.set_shell(false);
    w.post(
        "Agent",
        &json!({ "status": "async_launched", "agentId": "a1" }),
    );
    assert_eq!(
        ask_and_board(&mut w),
        (1, 0),
        "a background agent this turn is work"
    );
}

#[test]
fn the_tick_frees_the_slot_once_the_shell_ends() {
    let mut w = world("", false);
    w.start();
    w.slots.set_shell(true);
    assert_eq!(ask_and_board(&mut w), (1, 0), "busy");
    w.slots.set_shell(false);
    let freed = headwork::ops::waiting::recheck_all(&mut w.store, &w.slots, Actor::Tick)
        .unwrap()
        .freed;
    assert_eq!(freed, 1, "one session freed");
    let board = w.store.board(false).unwrap();
    assert_eq!(
        (board.live_workers, board.waiting_workers),
        (0, 1),
        "waiting now"
    );
}

fn response(id: &str, input: u64) -> String {
    json!({
        "type": "assistant",
        "timestamp": "2026-11-22T10:00:00.000Z",
        "message": { "id": id, "model": "claude-haiku-5-5", "usage": { "input_tokens": input, "output_tokens": 1 } }
    })
    .to_string()
        + "\n"
}

#[test]
fn stop_and_session_end_read_the_sessions_usage() {
    let mut w = world("", false);
    w.start();
    let folder = w.dir.path().join(".claude/projects/S--demo");
    let subagents = folder.join(&w.session).join("subagents");
    std::fs::create_dir_all(&subagents).unwrap();
    let transcript = folder.join(format!("{}.jsonl", w.session));
    std::fs::write(&transcript, response("m1", 10)).unwrap();
    std::fs::write(subagents.join("agent-a1.jsonl"), response("m2", 20)).unwrap();
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "done", "transcript_path": transcript.display().to_string() }),
    );
    let board = w.store.board(false).unwrap();
    assert_eq!(
        board.tasks[0].tokens, 32,
        "the session and its subagent after one turn"
    );

    let mut more = std::fs::read_to_string(&transcript).unwrap();
    more.push_str(&response("m3", 100));
    std::fs::write(&transcript, more).unwrap();
    w.hook(HookEvent::SessionEnd, &json!({ "reason": "other" }));
    let board = w.store.board(true).unwrap();
    assert_eq!(board.tasks[0].tokens, 133, "found by session id at the end");
}

#[test]
fn a_helper_claude_gets_a_session_id_and_counts_under_the_task() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (error, text) = w.tool(
        identity,
        "helper_tab",
        &json!({ "argv": ["claude", "--model", "haiku"] }),
    );
    assert!(!error, "{text}");
    let spawn = headwork_adapters::host::TerminalHost::panes(&w.host)
        .unwrap()
        .into_iter()
        .find(|pane| pane.label == "headwork:helper")
        .unwrap()
        .command;
    assert!(
        spawn.contains("--session-id"),
        "the helper is named: {spawn}"
    );
    assert!(
        spawn.contains("--plugin-dir") && spawn.contains("/plugin"),
        "the helper loads the plugin: {spawn}"
    );
    let events = w
        .store
        .events(EventFilter {
            task: Some(w.task.id),
            limit: 50,
        })
        .unwrap();
    let helper = events
        .iter()
        .find(|event| event.kind == "helper-session")
        .unwrap();
    let id = helper.session_id.clone().unwrap();
    assert!(
        spawn.contains(&id),
        "the recorded id is the one passed: {spawn}"
    );
    assert_eq!(
        w.store.usage_tag(&id).unwrap(),
        Some(UsageTag {
            task: Some(w.task.id),
            role: headwork_core::UsageRole::Helper
        }),
        "its transcript counts under the task"
    );

    let identity = worker_identity(&w);
    let (error, text) = w.tool(
        identity,
        "helper_tab",
        &json!({ "argv": ["claude", "--resume", "x", "--plugin-dir", "p"] }),
    );
    assert!(!error, "{text}");
    let helpers = w
        .store
        .events(EventFilter {
            task: Some(w.task.id),
            limit: 50,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "helper-session")
        .count();
    assert_eq!(helpers, 1, "a resumed claude keeps its own session");
}

const REVIEWS: &str =
    "\n[leads]\nenabled = true\n\n[reviews]\nenabled = true\nlead_model = \"haiku\"\n";

#[test]
fn the_user_s_review_command_in_a_lead_s_tab_requests_a_review() {
    let mut w = world(REVIEWS, false);
    w.start();
    let reply = w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review 2 the park path" }),
    );
    let text = context(&reply);
    assert!(
        text.contains("level-2 review") && text.contains("`review_start`"),
        "{text}"
    );
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(
        (review.state, review.flow.as_str(), review.focus.as_str()),
        (ReviewState::Requested, "code", "the park path"),
        "{review:?}"
    );

    let again = context(&w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review 1" }),
    ));
    assert!(again.contains("still requested"), "{again}");
    let near = context(&w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review 4" }),
    ));
    assert!(near.contains("no review started"), "{near}");
    let unknown = context(&w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review nosuch 1" }),
    ));
    assert!(unknown.contains("no flow `nosuch`"), "{unknown}");
    assert_eq!(
        w.store.reviews_of(w.task.id).unwrap().len(),
        1,
        "only the first request is stored"
    );
}

#[test]
fn a_review_command_from_another_session_does_nothing() {
    let mut w = world(REVIEWS, false);
    w.start();
    let message = json!({
        "prompt": concat!(
            "<cross-session-message from=\"uds:x\" from-name=\"orchestrator\" from-mode=\"prompting\">",
            "review 3</cross-session-message>",
        )
    });
    w.hook(HookEvent::UserPromptSubmit, &message);
    assert!(
        w.store.open_review(w.task.id).unwrap().is_none(),
        "a message is not the user's word"
    );
}

#[test]
fn review_start_needs_the_user_s_request_and_a_clean_tree_then_starts_the_reviewer_lead() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0\n[leads]\nenabled = true\n\n[reviews]\nenabled = true\nlead_model = \"haiku\"\n",
        false,
    );
    w.start();
    let (is_error, text) = w.tool(worker_identity(&w), "review_start", &json!({}));
    assert!(is_error && text.contains("review-unrequested"), "{text}");

    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review 2" }),
    );
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Working on it." }),
    );
    let rules: Vec<String> = w.denies().into_iter().map(|(_, rule)| rule).collect();
    assert_eq!(
        rules,
        ["stop-unfinished"],
        "the lead may not stop before it starts the review"
    );

    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "new").unwrap();
    let (is_error, text) = w.tool(worker_identity(&w), "review_start", &json!({}));
    assert!(is_error && text.contains("review-dirty"), "{text}");
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);

    let (is_error, text) = w.tool(worker_identity(&w), "review_start", &json!({}));
    assert!(
        !is_error
            && text.contains("Fix or dispute every finding")
            && text.contains("exactly `sand-review`"),
        "{text}"
    );
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(review.state, ReviewState::Running, "{review:?}");
    let part = part_named(&w, "sand-review");
    assert_eq!(part.kind, "review", "a part of kind review");
    assert_eq!(review.part_id, Some(part.id), "the review knows its part");
    assert_eq!(
        part.close,
        CloseMode::Silent,
        "a reviewer part never asks to be closed"
    );
    let head = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&tree)
            .output_logged()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(
        review.head_sha.as_deref(),
        Some(head.trim()),
        "the lead's HEAD is pinned"
    );
    let checkout = w.dir.path().join("demo-sand-review");
    assert!(
        checkout.join("change.txt").is_file(),
        "the review worktree is at the head"
    );
    let branch = Command::new("git")
        .args(["symbolic-ref", "-q", "HEAD"])
        .current_dir(&checkout)
        .output_logged()
        .unwrap();
    assert!(!branch.status.success(), "the review worktree is detached");
    let brief = std::fs::read_to_string(w.home.brief_path(&part.name)).unwrap();
    for wanted in [
        "level 2",
        "- `correctness`, model opus",
        "- `verify`, model sonnet, after",
        "`review_next`",
        "`demo-sand`",
        "- The implementing lead: `sand` (your `SendMessage` address for it).",
    ] {
        assert!(
            brief.contains(wanted),
            "{wanted} missing from the brief:\n{brief}"
        );
    }
    let (is_error, text) = w.tool(worker_identity(&w), "review_start", &json!({}));
    assert!(is_error && text.contains("started already"), "{text}");
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "part_drop", &json!({ "name": "review" }));
    assert!(!is_error, "{text}");
    assert!(
        !checkout.exists(),
        "the review worktree goes with its part: {text}"
    );
}

#[test]
fn reviewer_rules_reach_a_review_part_and_no_one_else() {
    let mut lead = world(REVIEWS, false);
    let text = context(&lead.start());
    assert!(
        !text.contains("You are a reviewer lead")
            && !text.contains("longer than a hook may inject"),
        "a lead gets its full rules and no reviewer rules: {text}"
    );
    let mut reviewer = world_of("\n[reviews]\nenabled = true\n", "", false, "review");
    let text = context(&reviewer.start());
    assert!(
        text.contains("## You are a reviewer lead")
            && !text.contains("longer than a hook may inject"),
        "a review task gets its full rules with the reviewer rules: {text}"
    );
}

/// A lead world with a review of `level` started on a committed change; returns the reviewer lead's part.
fn started_review(w: &mut World, level: u8) -> Task {
    w.start();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": format!("review {level}") }),
    );
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "new").unwrap();
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);
    let (is_error, text) = w.tool(worker_identity(w), "review_start", &json!({}));
    assert!(!is_error, "{text}");
    part_named(w, "sand-review")
}

fn reviewer(w: &World, part: &Task) -> Identity {
    Identity::recorded(
        w.store.session_of(part.id).unwrap().unwrap().id,
        Role::Worker,
    )
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn finding(summary: &str) -> Value {
    json!({ "file": "change.txt", "line": 1, "severity": "important", "summary": summary, "scenario": "it breaks" })
}

fn node_done(node: &str, extra: &Value) -> Value {
    let mut args = json!({ "node": node });
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    args
}

const REVIEWS_TWO_AT_ONCE: &str = "
[leads]
enabled = true

[reviews]
enabled = true
lead_model = \"haiku\"
parallel = 2
";

/// The reviewer lead's would-denies of `review-unfinished`.
fn review_unfinished(w: &World, part: &Task) -> usize {
    w.store
        .events(EventFilter {
            task: Some(part.id),
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "deny" && event.data["rule"] == "review-unfinished")
        .count()
}

#[test]
fn a_reviewers_first_review_next_logs_one_connection_per_session() {
    let mut w = world(REVIEWS_TWO_AT_ONCE, false);
    let part = started_review(&mut w, 1);
    let me = reviewer(&w, &part);
    let connections = |w: &World| {
        w.store
            .events(EventFilter {
                task: Some(part.id),
                limit: 500,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "reviewer-connected")
            .collect::<Vec<_>>()
    };
    assert!(connections(&w).is_empty(), "nothing before the first call");
    let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(!is_error, "{text}");
    let first = connections(&w);
    assert_eq!(first.len(), 1, "one event");
    assert_eq!(
        first[0].session_id.as_deref(),
        me.session(),
        "on the session"
    );
    assert_eq!(first[0].data["session"].as_str(), me.session());
    w.tool(me, "review_next", &json!({}));
    assert_eq!(connections(&w).len(), 1, "a second call adds none");
}

#[test]
fn a_reviewer_lead_waiting_on_its_nodes_may_stop() {
    let mut w = world(REVIEWS_TWO_AT_ONCE, false);
    let part = started_review(&mut w, 1);
    let me = reviewer(&w, &part);
    let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(!is_error, "{text}");
    assert_eq!(
        json_of(&text)["nodes"].as_array().unwrap().len(),
        2,
        "two slots, two nodes; the third waits for a slot"
    );
    w.session = me.session().unwrap().to_owned();
    let stop =
        json!({ "last_assistant_message": "Two nodes are running; the third waits for a slot." });
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        review_unfinished(&w, &part),
        0,
        "a ready node with no free slot does not hold the lead"
    );

    let (is_error, text) = w.tool(
        me,
        "review_node_done",
        &node_done("correctness", &json!({ "findings": [] })),
    );
    assert!(!is_error, "{text}");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        review_unfinished(&w, &part),
        1,
        "a ready node with a free slot holds the lead"
    );

    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" }));
    w.hook(
        HookEvent::PostToolUse,
        &json!({ "tool_name": "Agent", "tool_input": { "run_in_background": true }, "tool_response": {} }),
    );
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(
        review_unfinished(&w, &part),
        1,
        "a lead that waits on its background node subagents may stop"
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one level-1 review walked from start to finish"
)]
fn a_level_one_review_runs_its_nodes_delivers_rechecks_the_fix_and_finishes() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let me = reviewer(&w, &part);
    let names = w.tool_names(me.clone());
    assert!(
        names.contains(&"review_next".to_owned()) && !names.contains(&"review_resolve".to_owned()),
        "{names:?}"
    );
    let lead_names = w.tool_names(worker_identity(&w));
    assert!(
        !lead_names.contains(&"review_next".to_owned()),
        "{lead_names:?}"
    );

    let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(!is_error, "{text}");
    let next = json_of(&text);
    let nodes: Vec<&str> = next["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["node"].as_str().unwrap())
        .collect();
    assert_eq!(
        nodes,
        ["correctness", "tests", "rules", "challenge-scope"],
        "level 1 runs four reviewers"
    );
    let prompt = next["nodes"][0]["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("demo-sand-review") && prompt.contains("Answer with a JSON array"),
        "{prompt}"
    );
    assert_eq!(
        next["nodes"][0]["model"], "sonnet",
        "the node's model at level 1"
    );

    let (is_error, text) = w.tool(me.clone(), "review_deliver", &json!({}));
    assert!(is_error && text.contains("review-nodes-open"), "{text}");
    for args in [
        node_done(
            "correctness",
            &json!({ "findings": [finding("off by one")] }),
        ),
        node_done("tests", &json!({ "findings": [] })),
        node_done("rules", &json!({ "failed": "the subagent timed out" })),
        node_done("challenge-scope", &json!({ "findings": [] })),
    ] {
        let (is_error, text) = w.tool(me.clone(), "review_node_done", &args);
        assert!(!is_error, "{text}");
    }
    let (_, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(
        json_of(&text)["next"]
            .as_str()
            .unwrap()
            .contains("review_deliver"),
        "{text}"
    );
    let (is_error, text) = w.tool(me.clone(), "review_deliver", &json!({}));
    assert!(!is_error, "{text}");
    let delivered = json_of(&text);
    assert_eq!(delivered["tell"], "sand", "the implementing lead is told");
    let id = delivered["findings"][0]["id"].as_i64().unwrap();
    assert_eq!(delivered["findings"].as_array().unwrap().len(), 1, "{text}");

    let lead = worker_identity(&w);
    let (is_error, text) = w.tool(lead.clone(), "review_resolve", &json!({ "items": [] }));
    assert!(is_error && text.contains("missing"), "{text}");
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "fixed").unwrap();
    let fix =
        json!({ "items": [{ "id": id, "action": "fixed", "note": "fixed in the next commit" }] });
    let (is_error, text) = w.tool(lead.clone(), "review_resolve", &fix);
    assert!(is_error && text.contains("review-dirty"), "{text}");
    git(&tree, &["commit", "-q", "-am", "fix"]);
    let (is_error, text) = w.tool(lead.clone(), "review_resolve", &fix);
    assert!(!is_error, "{text}");
    assert_eq!(
        json_of(&text)["tell"],
        "sand-review",
        "the reviewer lead is told"
    );
    let checkout = w.dir.path().join("demo-sand-review");
    assert_eq!(
        std::fs::read_to_string(checkout.join("change.txt")).unwrap(),
        "fixed",
        "the review worktree follows"
    );

    let (is_error, text) = w.tool(lead, "done", &json!({ "summary": "x" }));
    assert!(is_error && text.contains("review-open"), "{text}");

    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "dispute": "kept" }] }),
    );
    assert!(is_error && text.contains("give `fix`"), "{text}");
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "fix": "accepted" }] }),
    );
    assert!(
        !is_error
            && json_of(&text)["next"]
                .as_str()
                .unwrap()
                .contains("review_finish"),
        "{text}"
    );
    let (is_error, text) = w.tool(me, "review_finish", &json!({}));
    assert!(!is_error && text.contains("1 fixed"), "{text}");
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(review.state, ReviewState::Done, "{review:?}");
}

/// Ends the `challenge-scope` reviewer that waited for a slot and returns the other nodes of `answer`.
fn finish_waiting_scope_reviewer<'a>(
    w: &mut World,
    me: &Identity,
    answer: &'a Value,
) -> Vec<&'a Value> {
    let (waited, others): (Vec<&Value>, Vec<&Value>) = answer["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .partition(|node| node["node"] == "challenge-scope");
    assert_eq!(waited.len(), 1, "the seventh reviewer takes a freed slot");
    let (is_error, said) = w.tool(
        me.clone(),
        "review_node_done",
        &node_done("challenge-scope", &json!({ "findings": [] })),
    );
    assert!(!is_error, "{said}");
    others
}

fn level_two_review_with_a_dispute(w: &mut World) -> (Identity, i64) {
    let part = started_review(w, 2);
    let me = reviewer(w, &part);
    let (_, text) = w.tool(me.clone(), "review_next", &json!({}));
    let nodes: Vec<String> = json_of(&text)["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["node"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        nodes.len(),
        6,
        "six of the seven reviewers fit the slots: {nodes:?}"
    );
    for node in &nodes {
        let findings = if node == "design" {
            json!([finding("wrong layer"), finding("not a bug")])
        } else {
            json!([])
        };
        let (is_error, text) = w.tool(
            me.clone(),
            "review_node_done",
            &json!({ "node": node, "findings": findings }),
        );
        assert!(!is_error, "{text}");
    }
    let (_, text) = w.tool(me.clone(), "review_next", &json!({}));
    let verify = json_of(&text);
    let nodes = finish_waiting_scope_reviewer(w, &me, &verify);
    assert_eq!(nodes.len(), 1, "one verifier for design's findings: {text}");
    let item = nodes[0]["item"].as_i64().unwrap();
    let items: Vec<i64> = nodes[0]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_i64().unwrap())
        .collect();
    assert_eq!(
        (items.len(), items[0]),
        (2, item),
        "it checks both, keyed by the first: {text}"
    );
    let prompt = nodes[0]["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("wrong layer") && prompt.contains("not a bug"),
        "the verifier sees both findings"
    );
    let refused = [
        json!({ "node": "verify", "item": item, "verdict": "confirmed" }),
        json!({ "node": "verify", "item": item, "verdicts": [{ "id": items[0], "verdict": "confirmed" }] }),
        json!({ "node": "verify", "item": item, "verdicts": [
            { "id": items[0], "verdict": "confirmed" },
            { "id": items[1], "verdict": "rejected" },
            { "id": items[1] + 100, "verdict": "rejected" },
        ] }),
        json!({ "node": "verify", "item": items[1], "verdicts": [{ "id": items[1], "verdict": "rejected" }] }),
        json!({ "node": "verify", "item": item, "verdicts": [
            { "id": items[0], "verdict": "confirmed" },
            { "id": items[0], "verdict": "rejected" },
            { "id": items[1], "verdict": "rejected" },
        ] }),
        json!({ "node": "verify", "item": item, "verdict": "confirmed", "verdicts": [
            { "id": items[0], "verdict": "confirmed" },
            { "id": items[1], "verdict": "rejected" },
        ] }),
        json!({ "node": "verify", "item": items[1], "failed": "the subagent died" }),
    ];
    for args in refused {
        let (is_error, text) = w.tool(me.clone(), "review_node_done", &args);
        assert!(is_error, "refused: {args} -> {text}");
    }
    let args = json!({ "node": "verify", "item": item, "verdicts": [
        { "id": items[0], "verdict": "confirmed", "evidence": "line 1 shows it" },
        { "id": items[1], "verdict": "rejected", "evidence": "no" },
    ] });
    let (is_error, text) = w.tool(me.clone(), "review_node_done", &args);
    assert!(!is_error, "{text}");
    let (_, text) = w.tool(me.clone(), "review_deliver", &json!({}));
    let delivered = json_of(&text);
    assert_eq!(
        delivered["findings"].as_array().unwrap().len(),
        1,
        "the rejected finding stays back: {text}"
    );
    let id = items[0];
    let dispute = json!({ "items": [{ "id": id, "action": "disputed", "note": "the layer is right: docs/design.md 3.2" }] });
    let (is_error, text) = w.tool(worker_identity(w), "review_resolve", &dispute);
    assert!(!is_error, "{text}");
    (me, id)
}

#[test]
fn a_level_two_dispute_the_reviewer_keeps_stays_a_finding_the_lead_fixes_and_asks_nobody() {
    let mut w = world(REVIEWS, false);
    let (me, id) = level_two_review_with_a_dispute(&mut w);
    for _ in 0..2 {
        let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
        assert!(!is_error, "{text}");
        let listed = json_of(&text);
        assert_eq!(listed["waiting"].as_array().unwrap().len(), 1, "{text}");
        assert_eq!(listed["waiting"][0]["id"], id, "{text}");
        assert!(
            listed["next"].as_str().unwrap().contains("review_verdict"),
            "{text}"
        );
    }
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "dispute": "keeps", "note": "the layer is wrong" }] }),
    );
    assert!(!is_error, "{text}");
    let next = json_of(&text)["next"].as_str().unwrap().to_owned();
    assert!(
        next.contains("fixed, not disputed again") && !next.contains("AskUserQuestion"),
        "{text}"
    );
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(review.state, ReviewState::Delivered, "{review:?}");
    let row = w
        .store
        .review_findings(review.id)
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!(row.resolution, Some(Resolution::ReviewerKept));
    assert_eq!(open_asks(&w), 0, "nobody is asked");
    let events = w.store.digest_decided(1).unwrap();
    assert_eq!(events.len(), 1, "one event: {events:?}");
    assert_eq!(events[0].by, DecidedBy::Reviewer);
    assert_eq!(events[0].finding, id);

    let dispute = json!({ "items": [{ "id": id, "action": "disputed", "note": "still right" }] });
    let (is_error, text) = w.tool(worker_identity(&w), "review_resolve", &dispute);
    assert!(
        is_error && text.contains("the reviewer kept finding") && text.contains("fixed"),
        "{text}"
    );
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "fixed").unwrap();
    git(&tree, &["commit", "-q", "-am", "fix"]);
    let fix =
        json!({ "items": [{ "id": id, "action": "fixed", "note": "fixed in the next commit" }] });
    let (is_error, text) = w.tool(worker_identity(&w), "review_resolve", &fix);
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(!is_error, "{text}");
    let waiting = json_of(&text)["waiting"].clone();
    assert_eq!(waiting.as_array().unwrap().len(), 1, "{text}");
    assert_eq!(waiting[0]["resolution"], "fixed", "{text}");
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "fix": "accepted" }] }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(me, "review_finish", &json!({}));
    assert!(!is_error && text.contains("1 fixed"), "{text}");
}

#[test]
fn a_cited_dispute_is_accepted_with_its_citation_and_logged() {
    let mut w = world(REVIEWS, false);
    let (me, id) = level_two_review_with_a_dispute(&mut w);
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "dispute": "cited" }] }),
    );
    assert!(is_error && text.contains("citation"), "{text}");
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "dispute": "cited", "citation": "  " }] }),
    );
    assert!(is_error && text.contains("citation"), "{text}");
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "dispute": "keeps", "citation": "brief.md:4" }] }),
    );
    assert!(is_error && text.contains("citation"), "{text}");
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "dispute": "cited", "citation": "brief.md:4" }] }),
    );
    assert!(!is_error, "{text}");
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    let row = w
        .store
        .review_findings(review.id)
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!(row.resolution, Some(Resolution::CitedAccepted));
    assert_eq!(row.note.as_deref(), Some("brief.md:4"));
    let events = w.store.digest_decided(1).unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].by, DecidedBy::Cited);
    assert_eq!(events[0].citation.as_deref(), Some("brief.md:4"));
    assert_eq!(open_asks(&w), 0, "nobody is asked");
    let (is_error, text) = w.tool(me, "review_finish", &json!({}));
    assert!(
        !is_error && text.contains("1 disputes accepted (1 on a citation)"),
        "{text}"
    );
}

#[test]
fn closing_the_reviewer_lead_s_part_cancels_its_review() {
    let mut w = world(REVIEWS, false);
    let _part = started_review(&mut w, 1);
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "part_drop",
        &json!({ "name": "review" }),
    );
    assert!(!is_error, "{text}");
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(review.state, ReviewState::Cancelled, "{review:?}");
}

#[test]
fn kind_silent_still_means_a_silent_close() {
    let w = world_of(LEADS, "", false, SILENT_KIND);
    assert_eq!(w.task.close, CloseMode::Silent);
    let plain = world(LEADS, false);
    assert_eq!(plain.task.close, CloseMode::AutoWhenClean);
}

#[test]
fn a_silent_flag_on_an_ordinary_kind_closes_without_the_users_go() {
    let mut w = world_flagged(LEADS, "", false, "task", CloseMode::Silent, None);
    w.start();
    w.reported();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "built" }));
    assert!(!is_error, "a silent lead closes without asking: {text}");
}

fn planned_world(level: Level) -> World {
    let mut w = world_flagged(REVIEWS, "", false, "task", CloseMode::Silent, Some(level));
    w.start();
    w
}

#[test]
fn done_with_a_planned_review_starts_it_and_is_refused() {
    let mut w = planned_world(Level::Standard);
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "committed").unwrap();
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);
    assert_eq!(
        w.store.task(w.task.id).unwrap().review_plan,
        Some(Level::Standard)
    );
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "built" }));
    assert!(
        is_error && text.contains("review-planned") && text.contains("`done` waits for it"),
        "{text}"
    );
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(
        (review.state, review.level, review.flow.as_str()),
        (ReviewState::Running, Level::Standard, "code"),
        "{review:?}"
    );
    assert_eq!(
        w.store.task(w.task.id).unwrap().review_plan,
        None,
        "the plan is spent"
    );
    assert!(
        w.events()
            .iter()
            .any(|event| event.kind == "review-planned"),
        "the request is logged"
    );
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "built" }));
    assert!(is_error && text.contains("review-open"), "{text}");
}

#[test]
fn done_with_a_planned_review_and_nothing_to_review_closes() {
    let mut w = planned_world(Level::Standard);
    w.reported();
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "done",
        &json!({ "summary": "nothing to change" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(w.store.task(w.task.id).unwrap().review_plan, None);
    assert!(w.store.open_review(w.task.id).unwrap().is_none());
    assert!(
        w.events()
            .iter()
            .any(|event| event.kind == "review-empty-dropped"),
        "the reason is logged"
    );
}

#[test]
fn done_with_a_requested_review_and_nothing_to_review_cancels_it_and_closes() {
    let mut w = planned_world(Level::Standard);
    w.store
        .request_review(w.task.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    w.reported();
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "done",
        &json!({ "summary": "nothing to change" }),
    );
    assert!(!is_error, "{text}");
    assert!(w.store.open_review(w.task.id).unwrap().is_none());
    assert!(
        w.events()
            .iter()
            .any(|event| event.kind == "review-empty-dropped"),
        "the reason is logged"
    );
}

fn dropped_empty_review(w: &World) -> bool {
    w.events()
        .iter()
        .any(|event| event.kind == "review-empty-dropped")
}

#[test]
fn done_keeps_the_plan_of_an_empty_task_that_has_a_recorded_pull_request() {
    let mut w = planned_world(Level::Standard);
    record_pr(&mut w);
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "built" }));
    assert!(is_error && text.contains("review-planned"), "{text}");
    assert!(
        !dropped_empty_review(&w),
        "a task with a pull request keeps its review"
    );
    assert!(w.store.open_review(w.task.id).unwrap().is_some());
}

#[test]
fn done_keeps_a_requested_review_when_there_are_commits_to_review() {
    let mut w = planned_world(Level::Standard);
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "committed").unwrap();
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);
    w.store
        .request_review(w.task.id, "code", Level::Standard, "", Actor::Hook)
        .unwrap();
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "built" }));
    assert!(is_error, "{text}");
    assert!(!dropped_empty_review(&w), "real commits keep the review");
    assert!(w.store.open_review(w.task.id).unwrap().is_some());
}

#[test]
fn done_with_a_planned_review_that_cannot_start_asks_for_review_start() {
    let mut w = planned_world(Level::Standard);
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "committed").unwrap();
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);
    std::fs::create_dir_all(w.dir.path().join("demo-sand-review")).unwrap();
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "built" }));
    assert!(
        is_error && text.contains("`review_start`") && text.contains("automatic start failed"),
        "{text}"
    );
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(review.state, ReviewState::Requested, "{review:?}");
}

#[test]
fn done_with_a_planned_review_whose_flow_is_broken_goes_on_without_a_review() {
    let mut w = planned_world(Level::Standard);
    let flows = w.home.root().join("flows");
    std::fs::create_dir_all(&flows).unwrap();
    std::fs::write(flows.join("code.toml"), "not a flow = [").unwrap();
    w.reported();
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "built" }));
    assert!(!is_error, "no user answer is needed: {text}");
    assert_eq!(w.store.task(w.task.id).unwrap().review_plan, None);
    assert!(w.store.open_review(w.task.id).unwrap().is_none());
}

#[test]
fn a_review_report_starts_a_planned_review_on_the_committed_head_even_with_a_dirty_tree() {
    let mut w = planned_world(Level::Light);
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "committed").unwrap();
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);
    std::fs::write(tree.join("change.txt"), "still being fixed").unwrap();
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "report",
        &json!({ "status": "review", "summary": "ready", "pr": PR_URL }),
    );
    assert!(
        !is_error && text.contains("sand-review") && text.contains("Keep working"),
        "{text}"
    );
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(review.state, ReviewState::Running, "{review:?}");
    let head = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&tree)
            .output_logged()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(review.head_sha.as_deref(), Some(head.trim()));
    assert_eq!(
        part_named(&w, "sand-review").kind,
        "review",
        "the reviewer lead runs"
    );
}

#[test]
fn a_review_report_falls_back_to_review_start_when_the_automatic_start_fails() {
    let mut w = planned_world(Level::Light);
    std::fs::create_dir_all(w.dir.path().join("demo-sand-review")).unwrap();
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "report",
        &json!({ "status": "review", "summary": "ready", "pr": PR_URL }),
    );
    assert!(
        !is_error && text.contains("`review_start`") && text.contains("automatic start failed"),
        "{text}"
    );
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(review.state, ReviewState::Requested, "{review:?}");
}

/// The pull request a part reports, besides its lead's [`PR_URL`].
const PART_PR_URL: &str = "https://github.com/Ivan091/demo/pull/6";

/// A lead on [`REVIEWS`] with a started part `sand-fix` planned for a level-1 review, a commit in the part's worktree,
/// and the part's identity.
fn planned_part(w: &mut World) -> (Task, Identity) {
    w.start();
    let (is_error, text) = part_spawn(
        w,
        &json!({ "slug": "fix", "brief": "Fix it.", "review": 1 }),
    );
    assert!(!is_error, "{text}");
    let part = part_named(w, "sand-fix");
    assert_eq!(
        part.review_plan,
        Some(Level::Light),
        "the part keeps its plan"
    );
    let session = w.store.session_of(part.id).unwrap().unwrap().id;
    let lead_session = std::mem::replace(&mut w.session, session.clone());
    w.start();
    w.session = lead_session;
    let tree = w.dir.path().join("demo-sand-fix");
    std::fs::write(tree.join("fix.txt"), "fixed").unwrap();
    git(&tree, &["add", "fix.txt"]);
    git(&tree, &["commit", "-q", "-m", "fix"]);
    (part, Identity::recorded(session, Role::Worker))
}

fn report_review(w: &mut World, identity: Identity, url: &str) -> String {
    let (is_error, text) = w.tool(
        identity,
        "report",
        &json!({ "status": "review", "summary": "ready", "pr": url }),
    );
    assert!(!is_error, "{text}");
    text
}

fn tick_opens_review(w: &mut World, task: &Task) {
    w.store
        .transition(
            task.id,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        TaskState::InReview,
        "the tick moved it first"
    );
}

/// The part's one review is running, its reviewer is a part of the lead beside it, and the plan is spent.
fn assert_part_reviewed_once(w: &World, part: &Task) {
    let reviews = w.store.reviews_of(part.id).unwrap();
    assert_eq!(reviews.len(), 1, "one review, never two: {reviews:?}");
    assert_eq!(reviews[0].state, ReviewState::Running, "{reviews:?}");
    let reviewer = part_named(w, "sand-fix-review");
    assert_eq!(reviewer.kind, "review", "the reviewer lead runs");
    assert_eq!(
        reviewer.shape,
        TaskShape::Part { parent: w.task.id },
        "a part's reviewer is another part of the lead"
    );
    assert_eq!(reviews[0].part_id, Some(reviewer.id), "{reviews:?}");
    assert_eq!(
        w.store.task(part.id).unwrap().review_plan,
        None,
        "the plan is spent"
    );
}

#[test]
fn a_parts_planned_review_starts_at_its_review_report_beside_it() {
    let mut w = world(REVIEWS, false);
    let (part, me) = planned_part(&mut w);
    let text = report_review(&mut w, me.clone(), PART_PR_URL);
    assert!(
        text.contains("sand-fix-review") && text.contains("Keep working"),
        "{text}"
    );
    assert_eq!(w.store.task(part.id).unwrap().state, TaskState::InReview);
    assert_part_reviewed_once(&w, &part);
    let text = report_review(&mut w, me.clone(), PART_PR_URL);
    assert!(
        !text.contains("sand-fix-review"),
        "a second report starts nothing: {text}"
    );
    let (is_error, text) = w.tool(me, "done", &json!({ "summary": "fixed" }));
    assert!(
        is_error && text.contains("review-open"),
        "done waits for the review: {text}"
    );
    assert_part_reviewed_once(&w, &part);
}

#[test]
fn a_parts_planned_review_starts_when_the_tick_moved_it_to_in_review_first() {
    let mut w = world(REVIEWS, false);
    let (part, me) = planned_part(&mut w);
    tick_opens_review(&mut w, &part);
    let text = report_review(&mut w, me.clone(), PART_PR_URL);
    assert!(text.contains("sand-fix-review"), "{text}");
    assert_part_reviewed_once(&w, &part);
    let (is_error, text) = w.tool(me, "done", &json!({ "summary": "fixed" }));
    assert!(is_error && text.contains("review-open"), "{text}");
    assert_part_reviewed_once(&w, &part);
}

#[test]
fn a_parts_planned_review_starts_at_done_when_it_never_reported_a_review() {
    let mut w = world(REVIEWS, false);
    let (part, me) = planned_part(&mut w);
    let (is_error, text) = w.tool(me.clone(), "done", &json!({ "summary": "fixed" }));
    assert!(
        is_error && text.contains("review-planned") && text.contains("sand-fix-review"),
        "{text}"
    );
    assert_part_reviewed_once(&w, &part);
    let text = report_review(&mut w, me, PART_PR_URL);
    assert!(
        !text.contains("review-planned") && !text.contains("planned review"),
        "{text}"
    );
    assert_part_reviewed_once(&w, &part);
}

#[test]
fn a_part_sees_the_review_tools_and_its_reviewer_does_not() {
    let mut w = world(REVIEWS, false);
    let (_, me) = planned_part(&mut w);
    let names = w.tool_names(me);
    assert!(
        names.contains(&"review_start".to_owned()) && names.contains(&"review_resolve".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"part_spawn".to_owned()),
        "a part starts no parts: {names:?}"
    );
    let part = started_review(&mut w, 1);
    let names = w.tool_names(reviewer(&w, &part));
    assert!(!names.contains(&"review_start".to_owned()), "{names:?}");
}

#[test]
fn a_part_answers_its_reviewer_and_its_review_finishes() {
    let mut w = world(REVIEWS, false);
    let (part, me) = planned_part(&mut w);
    report_review(&mut w, me.clone(), PART_PR_URL);
    let reviewer_part = part_named(&w, "sand-fix-review");
    let them = reviewer(&w, &reviewer_part);
    let tree = w.dir.path().join("demo-sand-fix");
    std::fs::write(tree.join("ci.txt"), "ci fix").unwrap();
    git(&tree, &["add", "ci.txt"]);
    git(&tree, &["commit", "-q", "-m", "ci fix"]);
    let (delivered, _) = run_round(&mut w, &them, &[], &[]);
    assert!(
        delivered["next"]
            .as_str()
            .unwrap()
            .contains("review_resolve"),
        "{delivered}"
    );
    let (is_error, text) = w.tool(me.clone(), "review_resolve", &json!({ "items": [] }));
    assert!(!is_error, "the part answers its own review: {text}");
    let (is_error, text) = w.tool(them.clone(), "review_verdict", &json!({ "items": [] }));
    assert!(!is_error, "{text}");
    run_round(&mut w, &them, &[], &[]);
    let (is_error, text) = w.tool(me, "review_resolve", &json!({ "items": [] }));
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(them.clone(), "review_verdict", &json!({ "items": [] }));
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(them, "review_finish", &json!({}));
    assert!(!is_error, "{text}");
    let review = w.store.reviews_of(part.id).unwrap().pop().unwrap();
    assert_eq!(review.state, ReviewState::Done, "{review:?}");
}

#[test]
fn a_leads_planned_review_starts_when_the_tick_moved_it_to_in_review_first() {
    let mut w = planned_world(Level::Light);
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "committed").unwrap();
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);
    let lead = w.task.clone();
    tick_opens_review(&mut w, &lead);
    let identity = worker_identity(&w);
    let text = report_review(&mut w, identity, PR_URL);
    assert!(text.contains("sand-review"), "{text}");
    assert_eq!(w.store.reviews_of(lead.id).unwrap().len(), 1, "one review");
    let (is_error, text) = w.tool(worker_identity(&w), "done", &json!({ "summary": "built" }));
    assert!(is_error && text.contains("review-open"), "{text}");
    assert_eq!(w.store.reviews_of(lead.id).unwrap().len(), 1, "never two");
}

#[test]
fn commits_landing_during_a_level_one_round_earn_one_fix_scoped_round() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let me = reviewer(&w, &part);
    let tree = w.worktree();
    std::fs::write(tree.join("ci.txt"), "ci fix").unwrap();
    git(&tree, &["add", "ci.txt"]);
    git(&tree, &["commit", "-q", "-m", "ci fix"]);
    let (delivered, _) = run_round(&mut w, &me, &[], &[]);
    assert!(
        delivered["next"]
            .as_str()
            .unwrap()
            .contains("review_resolve"),
        "{delivered}"
    );
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert!(review.late_commits, "{review:?}");
    let (is_error, text) = w.tool(me.clone(), "review_finish", &json!({}));
    assert!(is_error, "a late round is still due: {text}");
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "review_resolve",
        &json!({ "items": [] }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(me.clone(), "review_verdict", &json!({ "items": [] }));
    assert!(!is_error, "{text}");
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(
        (review.round, review.state, review.late_commits),
        (2, ReviewState::Running, false),
        "{review:?}"
    );
    assert_ne!(review.round_base_sha, review.reviewed_sha, "{review:?}");
    run_round(&mut w, &me, &[], &[]);
    let (is_error, text) = w.tool(
        worker_identity(&w),
        "review_resolve",
        &json!({ "items": [] }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(me.clone(), "review_verdict", &json!({ "items": [] }));
    assert!(!is_error, "{text}");
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(
        (review.round, review.state),
        (2, ReviewState::Rechecking),
        "no second extra round: {review:?}"
    );
    let (is_error, text) = w.tool(me, "review_finish", &json!({}));
    assert!(!is_error, "{text}");
}

#[test]
fn a_level_one_round_without_late_commits_ends_after_one_round() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let me = reviewer(&w, &part);
    let (delivered, _) = run_round(&mut w, &me, &[], &[]);
    assert!(
        delivered["next"]
            .as_str()
            .unwrap()
            .contains("review_finish"),
        "{delivered}"
    );
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert!(!review.late_commits, "{review:?}");
    let (is_error, text) = w.tool(me, "review_finish", &json!({}));
    assert!(!is_error, "{text}");
}

#[test]
fn the_user_s_flag_words_in_a_lead_s_tab_change_its_flags() {
    let mut w = world_flagged(
        REVIEWS,
        "",
        false,
        "task",
        CloseMode::Confirm,
        Some(Level::Standard),
    );
    w.start();
    let prompt = |w: &mut World, text: &str| {
        context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": text })))
    };
    let text = prompt(&mut w, "Silent.");
    assert!(text.contains("the user set this task to silent"), "{text}");
    assert_eq!(w.store.task(w.task.id).unwrap().close, CloseMode::Silent);
    let text = prompt(&mut w, "confirm");
    assert!(text.contains("the user set this task to confirm"), "{text}");
    assert_eq!(w.store.task(w.task.id).unwrap().close, CloseMode::Confirm);
    let text = prompt(&mut w, "no review");
    assert!(
        text.contains("the user set this task to no review"),
        "{text}"
    );
    assert_eq!(w.store.task(w.task.id).unwrap().review_plan, None);
    assert!(
        w.events()
            .iter()
            .filter(|event| event.kind == "flags-set")
            .count()
            >= 3,
        "each change is logged"
    );
}

#[test]
fn the_user_s_review_command_clears_the_plan() {
    let mut w = world_flagged(
        REVIEWS,
        "",
        false,
        "task",
        CloseMode::Confirm,
        Some(Level::Light),
    );
    w.start();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review 3" }),
    );
    assert_eq!(w.store.task(w.task.id).unwrap().review_plan, None);
}

#[test]
fn the_merge_section_reaches_only_tasks_set_to_merge_auto() {
    let mut w = world("", false);
    let default_rules = context(&w.start());
    assert!(
        !default_rules.contains(MERGE_WHEN_CLEAN_HEADING),
        "a task on merge ask keeps the Merge ask: {default_rules}"
    );
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let auto_rules = context(&w.start());
    assert!(
        auto_rules.contains(MERGE_WHEN_CLEAN_HEADING),
        "{auto_rules}"
    );
    assert!(auto_rules.len() < 10_000, "{}", auto_rules.len());
    assert!(auto_rules.len() > default_rules.len());
    for close in [CloseMode::AutoWhenClean, CloseMode::Confirm] {
        let mut lead = world_flagged(LEADS, "", false, "task", close, None);
        lead.store
            .set_task_merge(
                lead.task.id,
                MergeMode::Auto,
                headwork_core::DecidedBy::User,
                Actor::User,
            )
            .unwrap();
        let lead_rules = context(&lead.start());
        assert!(
            lead_rules.contains("You are the lead of this task")
                && lead_rules.contains(MERGE_WHEN_CLEAN_HEADING),
            "a {close} lead set to merge auto gets its full rules: {lead_rules}"
        );
        assert!(lead_rules.len() < 12_000, "{close}: {}", lead_rules.len());
    }
}

fn merge_prompt(w: &mut World, text: &str) -> String {
    context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": text })))
}

fn merge_of(w: &World) -> MergeMode {
    w.store.task(w.task.id).unwrap().merge
}

fn merge_world(level: Option<Level>) -> World {
    world_flagged(REVIEWS, "", false, "task", CloseMode::Confirm, level)
}

fn refusals(w: &World) -> Vec<EventRecord> {
    w.events()
        .into_iter()
        .filter(|event| event.kind == "flags-refused")
        .collect()
}

#[test]
fn the_user_s_merge_words_set_the_merge_mode_and_carry_the_section() {
    let mut w = merge_world(Some(Level::Light));
    w.start();
    let text = merge_prompt(&mut w, "Merge auto.");
    assert!(
        text.contains("the user set this task to merge auto")
            && text.contains(MERGE_WHEN_CLEAN_HEADING)
            && text.contains("without the `Merge` ask"),
        "the reply carries the conditions: {text}"
    );
    assert_eq!(merge_of(&w), MergeMode::Auto);
    let text = merge_prompt(&mut w, "merge ask");
    assert!(
        text.contains("the user set this task to merge ask")
            && text.contains("no longer apply")
            && !text.contains(MERGE_WHEN_CLEAN_HEADING),
        "{text}"
    );
    assert_eq!(merge_of(&w), MergeMode::Ask);
}

#[test]
fn merge_auto_in_a_prompt_stands_at_every_review_level() {
    for level in [
        None,
        Some(Level::Light),
        Some(Level::Standard),
        Some(Level::Strict),
    ] {
        let mut w = merge_world(level);
        w.start();
        let text = merge_prompt(&mut w, "merge auto");
        assert!(
            text.contains("the user set this task to merge auto"),
            "{level:?}: {text}"
        );
        assert_eq!(merge_of(&w), MergeMode::Auto, "{level:?}");
        assert_eq!(
            refusals(&w).len(),
            0,
            "{level:?}: an accepted merge words logs no refusal"
        );
    }
    let mut running = world(REVIEWS, false);
    started_review(&mut running, 3);
    let text = merge_prompt(&mut running, "merge auto");
    assert!(
        text.contains("the user set this task to merge auto"),
        "a running level-3 review: {text}"
    );
    assert_eq!(merge_of(&running), MergeMode::Auto);
}

#[test]
fn the_review_words_leave_an_auto_merge_alone() {
    let mut w = merge_world(Some(Level::Standard));
    w.start();
    merge_prompt(&mut w, "merge auto");
    assert_eq!(merge_of(&w), MergeMode::Auto);
    let text = merge_prompt(&mut w, "no review");
    assert!(!text.contains("back to ask"), "{text}");
    assert_eq!(
        merge_of(&w),
        MergeMode::Auto,
        "no review leaves an auto task on auto"
    );
    assert_eq!(w.store.task(w.task.id).unwrap().review_plan, None);
    let text = merge_prompt(&mut w, "review 3");
    assert!(!text.contains("back to ask"), "{text}");
    assert_eq!(merge_of(&w), MergeMode::Auto, "level 3 leaves it on auto");
    merge_prompt(&mut w, "merge ask");
    assert_eq!(
        merge_of(&w),
        MergeMode::Ask,
        "the user's merge ask still holds"
    );
    assert!(w.store.merge_chosen_by_user(w.task.id).unwrap());
}

#[test]
fn a_keep_task_on_merge_auto_gets_the_merge_section() {
    let mut w = world("", true);
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let rules = context(&w.start());
    assert!(rules.contains(MERGE_WHEN_CLEAN_HEADING), "{rules}");
}

#[test]
fn a_part_is_spawned_on_merge_auto() {
    let mut w = world_of(LEADS, "main_only = [\"publish\"]", false, "publish");
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "plain", "brief": "Fix it.", "review": 2, "merge": "auto" }),
    );
    assert!(!is_error, "{text}");
    assert_eq!(part_named(&w, "sand-plain").merge, MergeMode::Auto);
}

fn digest_backlog_item(text: &str) -> BacklogDraft {
    let mut draft = BacklogDraft::from_line("demo", &format!("For you: {text}"));
    draft.status = BacklogStatus::Backlog;
    draft
}

fn record_spend(w: &mut World, session: &str, id: &str, tokens: Tokens) {
    let line = UsageLine {
        message_id: id.to_owned(),
        at: "2026-11-26T10:00:00Z".to_owned(),
        model: "claude-sonnet-4-6".to_owned(),
        effort: None,
        speed: None,
        service_tier: None,
        cwd: None,
        tokens,
    };
    let tag = w
        .store
        .usage_tag(session)
        .unwrap()
        .unwrap_or(UsageTag::UNMANAGED);
    w.store
        .record_usage(&UsageBatch {
            path: &format!("{id}.jsonl"),
            session_id: session,
            agent_id: None,
            agent_meta: None,
            tag,
            dir: "S:/Code/x",
            lines: &[line],
            mark: FileMark {
                read_to: 1,
                size: 1,
                mtime_ms: 1,
            },
        })
        .unwrap();
}

#[test]
fn board_and_status_show_a_running_review_under_its_lead() {
    let mut w = world(REVIEWS, false);
    let _part = started_review(&mut w, 1);
    let summary = w.store.review_summary(w.task.id).unwrap().unwrap();
    assert_eq!(
        summary.to_string(),
        "review 1 code, level 1, round 1: running, 0 node(s) over, 0 running, 0 finding(s) · 0 tokens",
        "the board line"
    );
    let board = w.store.board(false).unwrap();
    let lead = board
        .tasks
        .iter()
        .find(|entry| entry.task.id == w.task.id)
        .unwrap();
    assert_eq!(
        lead.review.as_ref().map(|review| review.id),
        Some(summary.id),
        "on the lead's board entry"
    );
    let part_entry = board
        .tasks
        .iter()
        .find(|entry| entry.task.kind == "review")
        .unwrap();
    assert!(part_entry.review.is_none(), "not repeated on the part");
    let lines = headwork::ops::status::lines(&w.store, &board, &w.config.usage).unwrap();
    let line = lines.iter().find(|line| line.task == "demo-sand").unwrap();
    assert_eq!(
        line.line, "demo-sand: working, in review (level 1)",
        "the lead's own line"
    );
    assert_eq!(
        line.review.as_ref().map(|review| review.state.as_str()),
        Some("running"),
        "the JSON review comes from the same review"
    );
}

#[test]
fn status_says_review_requested_until_the_review_starts() {
    let mut w = world(REVIEWS, false);
    w.start();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review 2" }),
    );
    let board = w.store.board(false).unwrap();
    let lines = headwork::ops::status::lines(&w.store, &board, &w.config.usage).unwrap();
    let line = lines.iter().find(|line| line.task == "demo-sand").unwrap();
    assert_eq!(line.line, "demo-sand: working, review requested (level 2)");
}

#[test]
fn a_reviews_summary_counts_nodes_and_findings_over_its_rounds_and_ends_with_the_review() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 3);
    let me = reviewer(&w, &part);
    let summary = |w: &World| w.store.review_summary(w.task.id).unwrap().unwrap();
    let mut over = 0;
    let mut running = 0;
    let mut seen_running = false;
    loop {
        let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
        assert!(!is_error, "{text}");
        let batch: Vec<Value> = json_of(&text)["nodes"].as_array().unwrap().clone();
        if batch.is_empty() {
            break;
        }
        running += batch.len();
        if !seen_running {
            seen_running = true;
            let now = summary(&w);
            assert_eq!(
                (now.nodes_over, now.nodes_running, now.findings),
                (0, u32::try_from(running).unwrap(), 0),
                "nodes taken and running"
            );
        }
        for node in batch {
            let name = node["node"].as_str().unwrap();
            let args = match name {
                "correctness" => json!({ "node": name, "findings": [finding("off by one")] }),
                "security" => json!({ "node": name, "failed": "the subagent timed out" }),
                "verify" => json!({ "node": name, "item": node["item"], "verdict": "confirmed" }),
                _ => json!({ "node": name, "findings": [] }),
            };
            let (is_error, text) = w.tool(me.clone(), "review_node_done", &args);
            assert!(!is_error, "{text}");
            running -= 1;
            over += 1;
        }
    }
    let now = summary(&w);
    assert_eq!(
        (now.round, now.nodes_over, now.nodes_running, now.findings),
        (1, u32::try_from(over).unwrap(), 0, 1),
        "round 1: done and failed nodes both over, one finding"
    );
    assert!(
        now.to_string()
            .contains(&format!("{over} node(s) over, 0 running, 1 finding(s)")),
        "{now}"
    );
    let (is_error, text) = w.tool(me.clone(), "review_deliver", &json!({}));
    assert!(!is_error, "{text}");
    let id = json_of(&text)["findings"][0]["id"].as_i64().unwrap();
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "fixed").unwrap();
    git(&tree, &["commit", "-q", "-am", "fix"]);
    let fix = json!({ "items": [{ "id": id, "action": "fixed", "note": "fixed" }] });
    let (is_error, text) = w.tool(worker_identity(&w), "review_resolve", &fix);
    assert!(!is_error, "{text}");
    let (is_error, text) = w.tool(
        me.clone(),
        "review_verdict",
        &json!({ "items": [{ "id": id, "fix": "accepted" }] }),
    );
    assert!(!is_error, "{text}");
    let now = summary(&w);
    assert_eq!(
        (now.round, now.nodes_over, now.nodes_running, now.findings),
        (2, 0, 0, 1),
        "round 2 starts with no nodes and keeps round 1's finding"
    );
    let (_, text) = w.tool(me.clone(), "review_next", &json!({}));
    let batch = json_of(&text)["nodes"].as_array().unwrap().len();
    let args = json!({ "node": "correctness", "findings": [finding_of("important", "again", 2)] });
    let (is_error, text) = w.tool(me, "review_node_done", &args);
    assert!(!is_error, "{text}");
    let now = summary(&w);
    assert_eq!(
        (now.round, now.nodes_over, now.nodes_running, now.findings),
        (2, 1, u32::try_from(batch).unwrap() - 1, 2),
        "round 2: one node over, the rest running, findings over both rounds"
    );
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    w.store
        .move_review(review.id, ReviewTrigger::Cancel, false, false, Actor::User)
        .unwrap();
    assert!(
        w.store.review_summary(w.task.id).unwrap().is_none(),
        "a cancelled review has no summary"
    );
}

#[test]
fn a_review_s_fresh_tokens_show_on_board_and_status_and_stay_after_it() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let session = w.store.session_of(part.id).unwrap().unwrap().id;
    record_spend(
        &mut w,
        &session,
        "r1",
        Tokens {
            input: 1_000,
            cache_write_5m: 200_000,
            cache_read: 5_000_000,
            output: 50_000,
            ..Tokens::default()
        },
    );
    let lead_session = w.session.clone();
    record_spend(
        &mut w,
        &lead_session,
        "l1",
        Tokens {
            input: 9_000_000,
            ..Tokens::default()
        },
    );
    let summary = w.store.review_summary(w.task.id).unwrap().unwrap();
    assert_eq!(
        summary.tokens, 251_000,
        "fresh tokens, cache reads left out"
    );
    assert!(
        summary.to_string().ends_with("0 finding(s) · 251k tokens"),
        "{summary}"
    );
    let board = w.store.board(false).unwrap();
    let lines = headwork::ops::status::lines(&w.store, &board, &w.config.usage).unwrap();
    assert!(
        lines[0]
            .line
            .ends_with(", in review (level 1, 251k review tokens)"),
        "{}",
        lines[0].line
    );
    assert_eq!(
        lines[0].review_tokens, 251_000,
        "the JSON field, the lead's own spend left out"
    );

    let (is_error, text) = w.tool(
        worker_identity(&w),
        "part_drop",
        &json!({ "name": "review" }),
    );
    assert!(!is_error, "{text}");
    let board = w.store.board(false).unwrap();
    let lines = headwork::ops::status::lines(&w.store, &board, &w.config.usage).unwrap();
    assert!(
        lines[0].line.ends_with(", reviews 251k tokens"),
        "a finished review's cost stays: {}",
        lines[0].line
    );
}

fn finding_of(severity: &str, summary: &str, line: u32) -> Value {
    json!({ "file": "change.txt", "line": line, "severity": severity, "summary": summary, "scenario": "it breaks" })
}

/// Runs a review round to its delivery: each plain node returns its findings in `found` (none when absent), each
/// finding a verify instance checks takes the next of `verdicts` (else `confirmed`). Returns the delivery, with the
/// number of findings verified, and every `review_node_done` answer.
fn run_round(
    w: &mut World,
    me: &Identity,
    found: &[(&str, Value)],
    verdicts: &[&str],
) -> (Value, Vec<String>) {
    let mut verdicts = verdicts.iter();
    let mut answers = Vec::new();
    let mut verified = 0;
    loop {
        let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
        assert!(!is_error, "{text}");
        let next = json_of(&text);
        let nodes = next["nodes"].as_array().unwrap().clone();
        if nodes.is_empty() {
            assert!(
                next["next"].as_str().unwrap().contains("review_deliver"),
                "{text}"
            );
            break;
        }
        for node in nodes {
            let name = node["node"].as_str().unwrap();
            let item = node["item"].as_i64().unwrap();
            let args = if item > 0 {
                let checks: Vec<i64> = node["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| id.as_i64().unwrap())
                    .collect();
                verified += checks.len();
                let mut given: Vec<Value> = checks
                    .iter()
                    .map(|id| json!({ "id": id, "verdict": verdicts.next().copied().unwrap_or("confirmed") }))
                    .collect();
                if given.len() == 1 {
                    json!({ "node": name, "item": item, "verdict": given.remove(0)["verdict"] })
                } else {
                    json!({ "node": name, "item": item, "verdicts": given })
                }
            } else {
                let findings = found
                    .iter()
                    .find(|(node, _)| *node == name)
                    .map_or_else(|| json!([]), |(_, findings)| findings.clone());
                json!({ "node": name, "findings": findings })
            };
            let (is_error, text) = w.tool(me.clone(), "review_node_done", &args);
            assert!(!is_error, "{text}");
            answers.push(text);
        }
    }
    let (is_error, text) = w.tool(me.clone(), "review_deliver", &json!({}));
    assert!(!is_error, "{text}");
    let mut delivered = json_of(&text);
    delivered["verified"] = json!(verified);
    (delivered, answers)
}

fn ids_of(findings: &Value) -> Vec<i64> {
    findings
        .as_array()
        .map(|list| {
            list.iter()
                .map(|finding| finding["id"].as_i64().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn fix_all(w: &mut World, me: &Identity, ids: &[i64], round: usize) -> Value {
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), format!("fixed {round}")).unwrap();
    git(&tree, &["commit", "-q", "-am", "fix"]);
    let items: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "id": id, "action": "fixed", "note": "fixed" }))
        .collect();
    let (is_error, text) = w.tool(
        worker_identity(w),
        "review_resolve",
        &json!({ "items": items }),
    );
    assert!(!is_error, "{text}");
    let verdicts: Vec<Value> = ids
        .iter()
        .map(|id| json!({ "id": id, "fix": "accepted" }))
        .collect();
    let (is_error, text) = w.tool(me.clone(), "review_verdict", &json!({ "items": verdicts }));
    assert!(!is_error, "{text}");
    json_of(&text)
}

#[test]
fn a_nit_below_the_floor_is_listed_not_delivered_and_gets_no_verifier() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 2);
    let me = reviewer(&w, &part);
    let found = [(
        "design",
        json!([
            finding_of("important", "wrong layer", 1),
            finding_of("nit", "odd name", 2)
        ]),
    )];
    let (delivered, _) = run_round(&mut w, &me, &found, &[]);
    assert_eq!(delivered["verified"], 1, "no verify subagent for the nit");
    let findings = w
        .store
        .review_findings(w.store.reviews_of(w.task.id).unwrap()[0].id)
        .unwrap();
    let nit = findings
        .iter()
        .find(|row| row.summary == "odd name")
        .unwrap();
    let important = findings
        .iter()
        .find(|row| row.summary == "wrong layer")
        .unwrap();
    assert_eq!(
        ids_of(&delivered["findings"]),
        [important.id],
        "{delivered}"
    );
    assert_eq!(
        delivered["listed"],
        json!([{ "finding": nit, "reason": "below-floor" }]),
        "{delivered}"
    );
    assert_eq!(nit.resolution, None, "the nit never waits on the lead");
    assert!(
        delivered["next"]
            .as_str()
            .unwrap()
            .contains("for information"),
        "{delivered}"
    );
}

#[test]
fn the_round_cap_lists_the_overflow_by_severity_then_verdict_then_number() {
    let mut w = world(&format!("{REVIEWS}max_round_findings = 2\n"), false);
    let part = started_review(&mut w, 2);
    let me = reviewer(&w, &part);
    let found = [(
        "design",
        json!([
            finding_of("important", "a", 1),
            finding_of("important", "b", 2),
            finding_of("doubt", "c", 3),
            finding_of("important", "d", 4)
        ]),
    )];
    let (delivered, _) = run_round(
        &mut w,
        &me,
        &found,
        &["plausible", "confirmed", "confirmed", "confirmed"],
    );
    let rows = w
        .store
        .review_findings(w.store.reviews_of(w.task.id).unwrap()[0].id)
        .unwrap();
    let id = |summary: &str| rows.iter().find(|row| row.summary == summary).unwrap().id;
    assert_eq!(
        ids_of(&delivered["findings"]),
        [id("b"), id("d")],
        "the two confirmed important findings: {delivered}"
    );
    let listed: Vec<(i64, &str)> = delivered["listed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["finding"]["id"].as_i64().unwrap(),
                entry["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [(id("a"), "over-round-cap"), (id("c"), "over-round-cap")],
        "the plausible important one, then the doubt"
    );
}

#[test]
fn a_finding_repeated_in_round_two_is_dropped() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 3);
    let me = reviewer(&w, &part);
    let found = [
        (
            "correctness",
            json!([finding_of("important", "Off by one", 1)]),
        ),
        (
            "tests",
            json!([finding_of("important", "no test for the edge", 7)]),
        ),
    ];
    let (delivered, _) = run_round(&mut w, &me, &found, &[]);
    let first = ids_of(&delivered["findings"]);
    assert_eq!(first.len(), 2, "{delivered}");
    let after = fix_all(&mut w, &me, &first, 1);
    assert!(
        after["next"].as_str().unwrap().contains("Round 2"),
        "an important fix starts round 2: {after}"
    );

    let found = [
        (
            "correctness",
            json!([
                finding_of("important", "off-by-one!", 9),
                finding_of("important", "a new defect", 5)
            ]),
        ),
        (
            "tests",
            json!([finding_of("important", "untested branch", 1)]),
        ),
    ];
    let (delivered, answers) = run_round(&mut w, &me, &found, &[]);
    let dropped = answers
        .iter()
        .find(|text| text.contains("`correctness`"))
        .unwrap();
    assert!(
        dropped.contains("1 dropped as repeats") && dropped.contains(&format!("[{}]", first[0])),
        "{dropped}"
    );
    let rows = w
        .store
        .review_findings(w.store.reviews_of(w.task.id).unwrap()[0].id)
        .unwrap();
    let second: Vec<&str> = rows
        .iter()
        .filter(|row| row.round == 2)
        .map(|row| row.summary.as_str())
        .collect();
    assert_eq!(
        second,
        ["a new defect", "untested branch"],
        "the repeat is not recorded; the same line from another node is"
    );
    assert_eq!(ids_of(&delivered["findings"]).len(), 2, "{delivered}");
    let logged = w
        .events()
        .into_iter()
        .find(|event| {
            event.kind == "review-node"
                && event.data["node"] == "correctness"
                && event.data["round"] == 2
        })
        .unwrap();
    assert_eq!(logged.data["repeats"], json!([first[0]]), "{logged:?}");
}

#[test]
fn a_fixed_doubt_alone_does_not_start_a_second_round() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 3);
    let me = reviewer(&w, &part);
    let found = [(
        "challenge-scope",
        json!([finding_of("doubt", "smaller change would do", 1)]),
    )];
    let (delivered, _) = run_round(&mut w, &me, &found, &[]);
    let ids = ids_of(&delivered["findings"]);
    assert_eq!(ids.len(), 1, "a doubt meets the default floor: {delivered}");
    let after = fix_all(&mut w, &me, &ids, 1);
    assert!(
        after["next"].as_str().unwrap().contains("review_finish"),
        "{after}"
    );
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(
        (review.round, review.state),
        (1, ReviewState::Rechecking),
        "level 3 allows two rounds, but only an important fix earns the second"
    );
    let (is_error, text) = w.tool(me, "review_finish", &json!({}));
    assert!(!is_error && text.contains("1 fixed"), "{text}");
}

#[test]
fn round_two_checks_only_the_fix_commits_with_the_nodes_that_found_important_defects() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 3);
    let me = reviewer(&w, &part);
    let pinned = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    let round_one_head = pinned.head_sha.clone().unwrap();
    assert_eq!(
        pinned.reviewed_sha.as_deref(),
        Some(round_one_head.as_str()),
        "review_start pins what round 1 reviews"
    );
    let found = [
        ("design", json!([finding_of("important", "wrong layer", 1)])),
        ("docs", json!([finding_of("nit", "typo", 2)])),
    ];
    let (delivered, _) = run_round(&mut w, &me, &found, &[]);
    let ids = ids_of(&delivered["findings"]);
    fix_all(&mut w, &me, &ids, 1);
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(review.round, 2, "{review:?}");
    let fixed_head = review.head_sha.clone().unwrap();
    assert_ne!(fixed_head, round_one_head, "the fix moved the head");
    assert_eq!(
        (
            review.round_base_sha.as_deref(),
            review.reviewed_sha.as_deref()
        ),
        (Some(round_one_head.as_str()), Some(fixed_head.as_str())),
        "round 2 reviews round 1's head to the fixed head"
    );
    let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(!is_error, "{text}");
    let next = json_of(&text);
    let nodes: Vec<&str> = next["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["node"].as_str().unwrap())
        .collect();
    assert_eq!(
        nodes,
        ["correctness", "design"],
        "correctness, and design for its important finding; docs' nit earns no rerun"
    );
    let prompt = next["nodes"][0]["prompt"].as_str().unwrap();
    assert!(
        prompt.contains(&format!(
            "The change is the diff `{round_one_head}..{fixed_head}`"
        )) && prompt.contains("This round checks only the fix commits"),
        "{prompt}"
    );
    let (is_error, text) = w.tool(
        me.clone(),
        "review_node_done",
        &json!({ "node": "tests", "findings": [] }),
    );
    assert!(
        is_error && text.contains("does not run in round 2"),
        "a plain node outside the scope is refused: {text}"
    );
    for node in &nodes {
        let (is_error, text) = w.tool(
            me.clone(),
            "review_node_done",
            &json!({ "node": node, "findings": [] }),
        );
        assert!(!is_error, "{text}");
    }
    let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(!is_error, "{text}");
    let next = json_of(&text);
    assert!(
        next["nodes"].as_array().unwrap().is_empty()
            && next["next"].as_str().unwrap().contains("review_deliver"),
        "no node outside the scope is ever handed out: {text}"
    );
}

#[test]
fn a_flow_without_an_every_round_node_keeps_whole_later_rounds() {
    let mut w = world(REVIEWS, false);
    let flows = w.home.root().join("flows");
    let builtin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../flows");
    std::fs::create_dir_all(flows.join("code")).unwrap();
    for entry in std::fs::read_dir(builtin.join("code")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), flows.join("code").join(entry.file_name())).unwrap();
    }
    let text = std::fs::read_to_string(builtin.join("code.toml"))
        .unwrap()
        .replace("every_round = true\n", "");
    std::fs::write(flows.join("code.toml"), text).unwrap();
    let part = started_review(&mut w, 3);
    let me = reviewer(&w, &part);
    let base = w
        .store
        .reviews_of(w.task.id)
        .unwrap()
        .pop()
        .unwrap()
        .base_sha
        .unwrap();
    let found = [("design", json!([finding_of("important", "wrong layer", 1)]))];
    let (delivered, _) = run_round(&mut w, &me, &found, &[]);
    fix_all(&mut w, &me, &ids_of(&delivered["findings"]), 1);
    let review = w.store.reviews_of(w.task.id).unwrap().pop().unwrap();
    assert_eq!(review.round, 2, "{review:?}");
    let head = review.head_sha.unwrap();
    let (is_error, text) = w.tool(me, "review_next", &json!({}));
    assert!(!is_error, "{text}");
    let next = json_of(&text);
    let nodes: Vec<&str> = next["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["node"].as_str().unwrap())
        .collect();
    assert_eq!(
        nodes,
        ["correctness", "tests", "rules", "errors", "design", "docs"],
        "every analysis node runs again, up to `parallel` at once: {text}"
    );
    let prompt = next["nodes"][0]["prompt"].as_str().unwrap();
    assert!(
        prompt.contains(&format!("The change is the diff `{base}..{head}`"))
            && !prompt.contains("fix commits"),
        "the whole branch, with no scope paragraph: {prompt}"
    );
}

fn hooks_sleeper() -> std::process::Child {
    if cfg!(windows) {
        Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    } else {
        Command::new("sleep").arg("60").spawn().unwrap()
    }
}

#[test]
fn done_climbs_the_own_ladder_in_process_and_ends_a_claude_that_stays() {
    let mut w = world("", false);
    w.config.watch.exit_grace_s = 1;
    w.start();
    let (mut launcher, mut claude) = (hooks_sleeper(), hooks_sleeper());
    w.store
        .session_launched(&w.session, launcher.id(), claude.id(), "job")
        .unwrap();
    w.reported();
    let surface = w
        .store
        .session_of(w.task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap();
    let identity = worker_identity(&w);
    let mut server = w.server(identity);
    let message = json!({
        "jsonrpc": "2.0", "id": 9, "method": "tools/call",
        "params": { "name": "done", "arguments": { "summary": "built it" } },
    });
    let reply = server.handle(&message).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    server.finish_pending().unwrap();
    let typed: Vec<String> = w
        .host
        .calls()
        .into_iter()
        .filter_map(|call| {
            call.strip_prefix(&format!("send-key {surface} "))
                .or_else(|| call.strip_prefix(&format!("send {surface} ")))
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(
        typed,
        [
            "/exit",
            "Enter",
            "Escape",
            "Ctrl('u')",
            "/exit",
            "Enter",
            "Ctrl('c')",
            "Ctrl('c')"
        ],
        "the own ladder, a plain /exit first"
    );
    let self_close: Vec<Value> = w
        .store
        .events(EventFilter {
            task: Some(w.task.id),
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "self-close")
        .map(|event| event.data)
        .collect();
    assert_eq!(self_close, [json!({ "exit": "here" })], "logged");
    assert!(claude.wait().is_ok(), "the claude that stayed is ended");
    assert!(
        launcher.try_wait().unwrap().is_none(),
        "the launcher is left to hand the close off"
    );
    launcher.kill().unwrap_or(());
    launcher.wait().unwrap();
}

/// An MCP output that keeps what was written and the host calls made before the first write.
struct CallsAtAnswer<'a> {
    host: &'a FakeHost,
    before: Option<Vec<String>>,
    written: Vec<u8>,
}

impl Write for CallsAtAnswer<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.before.get_or_insert_with(|| self.host.calls());
        self.written.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn done_types_exit_before_its_answer_is_written() {
    let mut w = world("", false);
    w.config.watch.exit_grace_s = 1;
    w.start();
    let (mut launcher, mut claude) = (hooks_sleeper(), hooks_sleeper());
    w.store
        .session_launched(&w.session, launcher.id(), claude.id(), "job")
        .unwrap();
    w.reported();
    let surface = w
        .store
        .session_of(w.task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap();
    let identity = worker_identity(&w);
    let message = json!({
        "jsonrpc": "2.0", "id": 9, "method": "tools/call",
        "params": { "name": "done", "arguments": { "summary": "built it" } },
    });
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let mut output = CallsAtAnswer {
        host: &w.host,
        before: None,
        written: Vec::new(),
    };
    Server::new(&mut w.store, env, &w.prs, identity)
        .serve(format!("{message}\n").as_bytes(), &mut output)
        .unwrap();

    let before = output.before.unwrap();
    assert!(
        before.contains(&format!("send {surface} /exit")),
        "{before:?}"
    );
    let reply: Value = serde_json::from_slice(&output.written).unwrap();
    assert_eq!(reply["id"], 9, "{reply}");
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    claude.wait().unwrap();
    launcher.kill().unwrap_or(());
    launcher.wait().unwrap();
}

const EXPLORE: &str = "brief_writable = [\"@DIR@/notes\"]\n[leads]\nenabled = true\n";

fn explore_world() -> World {
    world_of(EXPLORE, "", false, "explore")
}

fn backlog_ask(options: &[&str]) -> Value {
    let options: Vec<Value> = options
        .iter()
        .map(|label| json!({ "label": label, "description": "d" }))
        .collect();
    json!({ "questions": [{
        "question": "Which go on the backlog?", "header": "Backlog", "options": options, "multiSelect": true
    }] })
}

fn answer_backlog(w: &mut World, answer: &str) {
    let input = json!({
        "tool_name": "AskUserQuestion",
        "tool_input": backlog_ask(&["Guard x", "Fix y", "Skip it"]),
        "tool_response": { "answers": { "Which go on the backlog?": answer } },
    });
    w.hook(HookEvent::PostToolUse, &input);
}

fn add_item(w: &mut World, text: &str) -> (bool, String) {
    let identity = worker_identity(w);
    w.tool(
        identity,
        "backlog_add",
        &json!({ "project": "demo", "text": text }),
    )
}

#[test]
fn only_an_explorer_and_a_lead_add_to_the_backlog() {
    let mut lead = world(EXPLORE, false);
    let identity = worker_identity(&lead);
    let names = lead.tool_names(identity);
    assert!(
        names.contains(&"backlog_list".to_owned()) && names.contains(&"backlog_add".to_owned()),
        "{names:?}"
    );
    let (is_error, text) = add_item(&mut lead, "Guard x.");
    assert!(!is_error, "{text}");
    let mut plain = world("", false);
    let identity = worker_identity(&plain);
    let names = plain.tool_names(identity);
    assert!(
        names.contains(&"backlog_list".to_owned()) && !names.contains(&"backlog_add".to_owned()),
        "{names:?}"
    );
    let (is_error, text) = add_item(&mut plain, "Guard x.");
    assert!(is_error && text.contains("explorer"), "{text}");
    let mut explorer = explore_world();
    let identity = worker_identity(&explorer);
    let names = explorer.tool_names(identity.clone());
    assert!(
        names.contains(&"backlog_list".to_owned()) && names.contains(&"backlog_add".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"backlog_done".to_owned()) && !names.contains(&"backlog_edit".to_owned()),
        "{names:?}"
    );
    let (is_error, text) = explorer.tool(identity.clone(), "backlog_done", &json!({ "id": 1 }));
    assert!(is_error, "{text}");
    let (is_error, text) = explorer.tool(identity, "backlog_list", &json!({}));
    assert!(!is_error, "{text}");
}

#[test]
fn a_part_of_an_exploration_may_not_add_to_the_backlog() {
    let mut w = explore_world();
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "scan", "brief": "Scan the thing." }),
    );
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-scan");
    assert_eq!(part.kind, "explore", "a part of an exploration explores");
    assert_eq!(
        part.close,
        CloseMode::Silent,
        "an explore part closes silently"
    );
    assert_eq!(
        part.model,
        Model::Sonnet,
        "a part runs on Sonnet unless told otherwise"
    );
    let session = w.store.session_of(part.id).unwrap().unwrap().id;
    let identity = Identity::recorded(session, Role::Worker);
    let names = w.tool_names(identity.clone());
    assert!(!names.contains(&"backlog_add".to_owned()), "{names:?}");
    let (is_error, text) = w.tool(
        identity,
        "backlog_add",
        &json!({ "project": "demo", "text": "Nope." }),
    );
    assert!(is_error, "{text}");
}

#[test]
fn an_explorer_adds_what_the_user_picked_with_a_source() {
    let mut w = explore_world();
    w.start();
    let (is_error, text) = add_item(&mut w, "Guard x.");
    assert!(is_error && text.contains("backlog-unasked"), "{text}");
    answer_backlog(&mut w, "Guard x, Fix y");
    let picked: Vec<EventRecord> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "backlog-picked")
        .collect();
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].data["count"], 2);
    let (is_error, text) = add_item(&mut w, "Guard x.");
    assert!(!is_error, "{text}");
    let report = w
        .dir
        .path()
        .join("notes")
        .join("report.md")
        .display()
        .to_string()
        .replace('\\', "/");
    assert!(
        text.contains(&format!("Source: {report}, task demo-sand")),
        "{text}"
    );
    let (is_error, text) = add_item(&mut w, "Fix y. Source: notes/other.md");
    assert!(
        !is_error && text.contains("Source: notes/other.md") && !text.contains("task demo-sand"),
        "{text}"
    );
    let (is_error, text) = add_item(&mut w, "A third one.");
    assert!(
        is_error && text.contains("backlog-unasked"),
        "the picks are used up: {text}"
    );
    let added = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "backlog-added")
        .count();
    assert_eq!(added, 2, "the task is on both events");
    answer_backlog(&mut w, "Skip it");
    let (is_error, text) = add_item(&mut w, "Again.");
    assert!(
        is_error && text.contains("backlog-unasked"),
        "a declined ask adds nothing: {text}"
    );
}

#[test]
fn an_answer_that_is_an_array_of_labels_counts_as_picks() {
    let mut w = explore_world();
    w.start();
    let question = "Which scene ideas from the screenshot report (S:/Code/notes/r.md) should go on the me-sim backlog?";
    let labels = [
        "Chaos glass porthole",
        "Jet vs glass porthole",
        "Portal game vs real split",
        "Light vs heavy saw split",
    ];
    let options: Vec<Value> = labels
        .iter()
        .map(|label| json!({ "label": label, "description": "d" }))
        .collect();
    let input = json!({
        "tool_name": "AskUserQuestion",
        "tool_input": { "questions": [{
            "question": question, "header": "Backlog", "options": options, "multiSelect": true
        }] },
        "tool_response": { "answers": { question: labels } },
    });
    w.hook(HookEvent::PostToolUse, &input);
    let picked: Vec<EventRecord> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "backlog-picked")
        .collect();
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].data["count"], 4);
    for text in ["One.", "Two.", "Three.", "Four."] {
        let (is_error, reply) = add_item(&mut w, text);
        assert!(!is_error, "{reply}");
    }
    let (is_error, reply) = add_item(&mut w, "Five.");
    assert!(
        is_error && reply.contains("is exactly `Backlog`"),
        "{reply}"
    );
}

#[test]
fn a_quoted_comma_joined_multiselect_answer_counts_as_picks() {
    let mut w = explore_world();
    w.start();
    let question = "Which items go on the backlog?";
    let labels = [
        "Chaos glass porthole",
        "Jet vs glass, porthole",
        "Portal game vs real split",
        "Light vs heavy saw split",
    ];
    let options: Vec<Value> = labels
        .iter()
        .map(|label| json!({ "label": label, "description": "d" }))
        .collect();
    let answer = format!("\"{}\", \"{}\", \"{}\"", labels[0], labels[1], labels[3]);
    let input = json!({
        "tool_name": "AskUserQuestion",
        "tool_input": { "questions": [{
            "question": question, "header": "Backlog", "options": options, "multiSelect": true
        }] },
        "tool_response": { "answers": { question: answer } },
    });
    w.hook(HookEvent::PostToolUse, &input);
    let picked: Vec<EventRecord> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "backlog-picked")
        .collect();
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].data["count"], 3);
    assert_eq!(
        picked[0].data["picks"],
        json!([labels[0], labels[1], labels[3]])
    );
}

#[test]
fn an_explorer_adds_dependencies_and_no_parent_but_its_own_epic() {
    let mut w = explore_world();
    w.start();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "backlog_add",
        &json!({ "project": "demo", "text": "Group.", "epic": true }),
    );
    assert!(is_error && text.contains("backlog-unasked"), "{text}");
    answer_backlog(&mut w, "Guard x, Fix y");
    for extra in [json!({ "parent": 1 }), json!({ "after": [999] })] {
        let mut arguments = json!({ "project": "demo", "text": "Guard x." });
        arguments
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (is_error, text) = w.tool(identity.clone(), "backlog_add", &arguments);
        assert!(is_error, "{extra}: {text}");
    }
    let (is_error, text) = add_item(&mut w, "Guard x.");
    assert!(!is_error, "the picks are still unused: {text}");
    let first = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    let (is_error, text) = w.tool(
        identity,
        "backlog_add",
        &json!({ "project": "other-project", "text": "Fix y.", "after": [first.id] }),
    );
    assert!(!is_error, "{text}");
    let second = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(second.deps, [first.id]);
    assert!(second.draft.status.block().is_some(), "{second:?}");
}

fn put_proposals(w: &mut World) -> String {
    let proposals: Vec<Value> = (1..=5)
        .map(|n| {
            json!({
                "problem": format!("Problem {n}."),
                "statement": format!("Statement {n}"),
                "background": format!("Because {n}."),
                "alternatives": ["One", "Two", "Three"],
            })
        })
        .collect();
    let identity = worker_identity(w);
    let (is_error, text) = w.tool(
        identity,
        "proposals",
        &json!({ "problem": "Runs go on.", "proposals": proposals }),
    );
    assert!(!is_error, "{text}");
    let round: Value = serde_json::from_str(&text).unwrap();
    round["ask_question"].as_str().unwrap().to_owned()
}

fn reply_proposals(w: &mut World, question: &str, answer: &str) {
    let input = json!({
        "tool_name": "AskUserQuestion",
        "tool_input": { "questions": [{ "question": question, "header": "Proposals", "options": [], "multiSelect": false }] },
        "tool_response": { "answers": { question: answer } },
    });
    w.hook(HookEvent::PostToolUse, &input);
}

fn add_epic(w: &mut World) -> (bool, String) {
    let identity = worker_identity(w);
    w.tool(
        identity,
        "backlog_add",
        &json!({ "project": "demo", "text": "Group.", "epic": true }),
    )
}

fn assert_unasked((is_error, text): (bool, String)) {
    assert!(is_error && text.contains("backlog-unasked"), "{text}");
}

#[test]
fn an_accepted_round_with_a_go_lets_an_exploration_file_without_a_pick() {
    let mut w = explore_world();
    w.start();
    let question = put_proposals(&mut w);
    reply_proposals(&mut w, &question, "implement");
    let (is_error, text) = add_item(&mut w, "Guard x.");
    assert!(!is_error, "{text}");
}

#[test]
fn a_round_with_nothing_open_but_no_go_still_needs_a_pick() {
    let mut w = explore_world();
    w.start();
    let question = put_proposals(&mut w);
    reply_proposals(&mut w, &question, "1a 2a 3a 4a 5a");
    assert_unasked(add_item(&mut w, "Guard x."));
    assert_unasked(add_epic(&mut w));
}

#[test]
fn a_backlog_answer_after_an_accepted_round_wins_over_it() {
    let mut w = explore_world();
    w.start();
    let question = put_proposals(&mut w);
    reply_proposals(&mut w, &question, "implement");
    answer_backlog(&mut w, "Guard x");
    let (is_error, text) = add_item(&mut w, "Guard x.");
    assert!(!is_error, "{text}");
    assert_unasked(add_item(&mut w, "Fix y."));
    answer_backlog(&mut w, "Skip it");
    assert_unasked(add_item(&mut w, "Fix y."));
    assert_unasked(add_epic(&mut w));
}

#[test]
fn an_accepted_rounds_epic_stays_after_a_later_backlog_answer() {
    let mut w = explore_world();
    w.start();
    let question = put_proposals(&mut w);
    reply_proposals(&mut w, &question, "implement");
    let (is_error, text) = add_epic(&mut w);
    assert!(!is_error, "{text}");
    let epic = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .pop()
        .unwrap()
        .id;
    answer_backlog(&mut w, "Guard x");
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity,
        "backlog_add",
        &json!({ "project": "demo", "text": "Guard x.", "parent": epic }),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = add_epic(&mut w);
    assert!(is_error && text.contains("one epic"), "{text}");
}

#[test]
fn a_child_of_an_explorers_epic_does_not_wait_for_it() {
    let mut w = explore_world();
    w.start();
    answer_backlog(&mut w, "Guard x");
    let (is_error, text) = add_epic(&mut w);
    assert!(!is_error, "{text}");
    let epic = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .pop()
        .unwrap()
        .id;
    let identity = worker_identity(&w);
    for field in ["after", "installed"] {
        let mut arguments = json!({ "project": "demo", "text": "Guard x.", "parent": epic });
        arguments[field] = json!([epic]);
        let (is_error, text) = w.tool(identity.clone(), "backlog_add", &arguments);
        assert!(
            is_error && text.contains("cannot wait for its own epic"),
            "{field}: {text}"
        );
    }
}

#[test]
fn an_explorer_creates_one_epic_for_its_picks_and_parents_them() {
    let mut w = explore_world();
    w.start();
    answer_backlog(&mut w, "Guard x, Fix y");
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "backlog_add",
        &json!({ "project": "demo", "text": "Group of x and y.", "epic": true }),
    );
    assert!(!is_error, "{text}");
    let epic = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .into_iter()
        .find(|item| item.kind == ItemKind::Epic)
        .unwrap();
    let (is_error, text) = w.tool(
        identity.clone(),
        "backlog_add",
        &json!({ "project": "demo", "text": "Second group.", "epic": true }),
    );
    assert!(is_error && text.contains("one epic"), "{text}");
    let (is_error, text) = w.tool(
        identity.clone(),
        "backlog_add",
        &json!({ "project": "demo", "text": "Guard x.", "parent": epic.id + 100 }),
    );
    assert!(is_error && text.contains("parent"), "{text}");
    for text in ["Guard x.", "Fix y."] {
        let (is_error, reply) = w.tool(
            identity.clone(),
            "backlog_add",
            &json!({ "project": "demo", "text": text, "parent": epic.id }),
        );
        assert!(!is_error, "{reply}");
    }
    let (is_error, text) = add_item(&mut w, "A third one.");
    assert!(
        is_error && text.contains("backlog-unasked"),
        "the epic did not use a pick: {text}"
    );
    let children = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap()
        .into_iter()
        .filter(|item| item.parent == Some(epic.id))
        .count();
    assert_eq!(children, 2);
}

#[test]
fn an_explorers_epic_is_related_to_its_own_item_and_a_new_pick_allows_a_new_epic() {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, MoveVia, Target,
    };
    use headwork_store::{BacklogMove, ItemShape};
    let mut w = explore_world();
    w.start();
    let draft = BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: "Explore it".to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let source = w
        .store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id;
    let start = BacklogMove {
        link: Some(w.task.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(source, &start).unwrap();
    let identity = worker_identity(&w);
    let epic_args = json!({ "project": "demo", "text": "Group.", "epic": true });
    answer_backlog(&mut w, "Guard x");
    let mut arguments = epic_args.clone();
    arguments["parent"] = json!(source);
    let (is_error, text) = w.tool(identity.clone(), "backlog_add", &arguments);
    assert!(is_error && text.contains("the user's"), "{text}");
    let (is_error, text) = w.tool(identity.clone(), "backlog_add", &epic_args);
    assert!(!is_error, "{text}");
    let items = w
        .store
        .backlog_items(&headwork_store::BacklogFilter::default())
        .unwrap();
    let epic = items
        .iter()
        .find(|item| item.kind == ItemKind::Epic)
        .unwrap();
    let source_item = items.iter().find(|item| item.id == source).unwrap();
    assert!(
        epic.draft.notes.contains(&format!("See also #{source}")),
        "{:?}",
        epic.draft.notes
    );
    assert!(
        source_item
            .draft
            .notes
            .contains(&format!("See also #{}", epic.id)),
        "{:?}",
        source_item.draft.notes
    );
    let (is_error, text) = w.tool(identity.clone(), "backlog_add", &epic_args);
    assert!(is_error && text.contains("one epic"), "{text}");
    answer_backlog(&mut w, "Fix y");
    let (is_error, text) = w.tool(identity, "backlog_add", &epic_args);
    assert!(!is_error, "a new pick allows a new epic: {text}");
}

#[test]
fn an_explorer_edits_only_its_folder_the_temp_folder_and_its_report() {
    let mut w = explore_world();
    w.start();
    let tree = w.worktree().join("src.rs").display().to_string();
    let own = w.pre("Write", &json!({ "file_path": tree, "content": "x" }));
    assert_eq!(own, HookReply::default(), "its own folder is free");
    let main = w
        .dir
        .path()
        .join("demo")
        .join("src.rs")
        .display()
        .to_string();
    let outside = w.pre("Write", &json!({ "file_path": main, "content": "x" }));
    assert_eq!(outside.exit, 2, "blocked");
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "explore-write".to_owned())]
    );
    let report = w
        .dir
        .path()
        .join("notes")
        .join("report.md")
        .display()
        .to_string();
    w.pre("Write", &json!({ "file_path": report, "content": "x" }));
    assert_eq!(w.denies().len(), 1, "the report is granted");
}

#[test]
fn explorer_rules_reach_an_exploration_and_no_one_else() {
    let mut plain = world("", false);
    let text = context(&plain.start());
    assert!(!text.contains("You explore: a report"), "{text}");
    let mut explorer = world_of("brief_writable = [\"@DIR@/notes\"]", "", false, "explore");
    let text = context(&explorer.start());
    assert!(
        text.contains("## You explore: a report, then the Backlog ask")
            && !text.contains("You are a part of an exploration"),
        "{text}"
    );
}

#[test]
fn a_part_of_an_exploration_gets_only_the_part_section_of_the_explorer_rules() {
    let mut w = explore_world();
    w.start();
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "scan", "brief": "Scan the thing." }),
    );
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-scan");
    w.session = w.store.session_of(part.id).unwrap().unwrap().id;
    let text = context(&w.start());
    assert!(text.contains(EXPLORER_PART_HEADING), "{text}");
    assert!(!text.contains("You explore: a report"), "{text}");
    assert!(!text.contains("`## Backlog candidates`"), "{text}");
    assert!(!text.contains("with `backlog_add`"), "{text}");
    let section = EXPLORER_PART_HEADING;
    let body = text.split(section).nth(1).unwrap_or_default();
    assert!(
        body.trim().len() > 40,
        "the part section is not empty: {body}"
    );
}

fn epic_draft(text: &str) -> BacklogDraft {
    use headwork_core::backlog::{BacklogDraft, BacklogOwner, BacklogStatus};
    BacklogDraft {
        project: "demo".to_owned(),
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

fn epic_item(w: &mut World, text: &str, shape: &ItemShape) -> i64 {
    use headwork_core::backlog::BacklogActor;
    w.store
        .add_backlog_item_shaped(
            &epic_draft(text),
            Actor::User,
            BacklogActor::User,
            None,
            shape,
        )
        .unwrap()
        .id
}

fn denied_rules(w: &World) -> Vec<String> {
    w.denies().into_iter().map(|(_, rule)| rule).collect()
}

#[test]
fn a_review_ask_needs_its_push() {
    let mut w = world("enforce = true", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.post("SendUserFile", &json!({}));
    let options = ask_input(&["Good, merge (Recommended)", "Drop it"], "Review");
    assert_eq!(w.pre("AskUserQuestion", &options).exit, 2, "no push first");
    assert_eq!(denied_rules(&w), ["ask-push"], "the rule");
    w.post("PushNotification", &json!({}));
    assert_eq!(w.pre("AskUserQuestion", &options).exit, 0, "after the push");
}

#[test]
fn a_question_needs_its_push() {
    let mut w = world("enforce = true", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    let options = ask_input(&["Ship it (Recommended)", "Drop it"], "Ship");
    assert_eq!(w.pre("AskUserQuestion", &options).exit, 2, "no push first");
    assert_eq!(denied_rules(&w), ["ask-push"], "the rule");
    w.post("PushNotification", &json!({}));
    assert_eq!(w.pre("AskUserQuestion", &options).exit, 0, "after the push");
}

#[test]
fn the_send_user_file_event_keeps_the_paths_sent() {
    let mut w = world("", false);
    w.start();
    let input = json!({
        "tool_name": "SendUserFile",
        "tool_input": { "file_path": "/tmp/preview.png" },
        "tool_response": {}
    });
    w.hook(HookEvent::PostToolUse, &input);
    let sent = w
        .events()
        .into_iter()
        .find(|event| event.kind == "tool-used" && event.data["tool"] == "SendUserFile")
        .unwrap();
    assert_eq!(sent.data["paths"], json!(["/tmp/preview.png"]), "{sent:?}");
}

fn two_questions(first: &str, second: &str) -> Value {
    let options = json!([
        { "label": "Good, merge (Recommended)", "description": "d" },
        { "label": "Drop it", "description": "d" }
    ]);
    json!({ "questions": [
        { "question": "First?", "header": first, "options": options, "multiSelect": false },
        { "question": "Second?", "header": second, "options": options, "multiSelect": false }
    ] })
}

fn opened_ask_event(w: &World) -> Value {
    w.events()
        .into_iter()
        .rev()
        .find(|event| event.kind == "ask-opened")
        .unwrap()
        .data
}

#[test]
fn an_ask_whose_first_question_is_not_a_review_has_the_question_kind() {
    let mut w = world("enforce = true", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.post("SendUserFile", &json!({}));
    let input = two_questions("Ship", "Review");
    assert_eq!(w.pre("AskUserQuestion", &input).exit, 2, "no push first");
    assert_eq!(denied_rules(&w), ["ask-push"], "the rule");
    w.post("PushNotification", &json!({}));
    assert_eq!(w.pre("AskUserQuestion", &input).exit, 0, "after the push");
    let data = opened_ask_event(&w);
    assert_eq!(data["kind"], "question", "{data}");
}

#[test]
fn an_ask_whose_first_question_is_a_review_has_the_review_kind() {
    let mut w = world("enforce = true", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.post("SendUserFile", &json!({}));
    let input = two_questions("Review", "Other");
    assert_eq!(w.pre("AskUserQuestion", &input).exit, 2, "no push first");
    assert_eq!(denied_rules(&w), ["ask-push"], "the rule");
    w.post("PushNotification", &json!({}));
    assert_eq!(w.pre("AskUserQuestion", &input).exit, 0, "after the push");
    let data = opened_ask_event(&w);
    assert_eq!(data["kind"], "review", "{data}");
}

#[test]
fn the_review_file_is_demanded_for_a_first_question_review_only() {
    let mut w = world("enforce = true", false);
    w.start();
    w.post("PushNotification", &json!({}));
    let second = two_questions("Ship", "Review");
    assert_eq!(w.pre("AskUserQuestion", &second).exit, 0, "no file needed");
    assert!(denied_rules(&w).is_empty(), "{:?}", denied_rules(&w));
    let first = two_questions("Review", "Other");
    assert_eq!(w.pre("AskUserQuestion", &first).exit, 2, "no file sent");
    assert_eq!(denied_rules(&w), ["ask-review-file"], "the rule");
}

fn new_item(store: &mut Store, shape: ItemKind) -> i64 {
    let mut draft = BacklogDraft::from_line("demo", "Worked item");
    draft.status = BacklogStatus::Backlog;
    let shape = ItemShape {
        kind: Some(shape),
        ..ItemShape::default()
    };
    store
        .add_backlog_item_shaped(&draft, Actor::User, BacklogActor::User, None, &shape)
        .unwrap()
        .id
}

const fn injection(version: i64) -> headwork_store::Injection<'static> {
    headwork_store::Injection {
        version,
        how: headwork_store::RulesSent::Whole,
        strings: &[0],
        at_start: true,
    }
}

#[test]
fn a_path_only_output_reads_a_scratchpad_file_the_task_itself_wrote() {
    let mut w = world(LEADS, false);
    w.start();
    let id = link_item_to_task(&mut w);
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    let part = part_named(&w, "sand-review");
    let part_session = w.store.session_of(part.id).unwrap().unwrap().id;
    let temp = w.dir.path().join("temp");
    let pad = temp.join("claude").join("scratchpad");
    let other = temp.join("claude-2").join("scratchpad");
    let loose = temp.join("loose");
    for folder in [&pad, &other, &loose] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let forward = |path: &Path| path.display().to_string().replace('\\', "/");
    let file = |folder: &Path, name: &str, text: &str| {
        let path = folder.join(name);
        std::fs::write(&path, text).unwrap();
        forward(&path)
    };
    let wrote = |w: &mut World, tool: &str, path: &str| {
        let input =
            json!({ "tool_name": tool, "tool_input": { "file_path": path }, "tool_response": {} });
        w.hook(HookEvent::PostToolUse, &input);
    };
    let add = |w: &mut World, path: &str| {
        let identity = worker_identity(w);
        w.tool(
            identity,
            "item_output_add",
            &json!({ "kind": "report", "title": "Report", "path": path }),
        )
    };
    let own = file(&pad, "report.md", "first\n");
    wrote(&mut w, "Write", &own);
    wrote(&mut w, "Edit", &own);
    assert_eq!(
        w.store.scratch_texts(w.task.id).unwrap(),
        std::slice::from_ref(&own),
        "one record of the path"
    );
    std::fs::write(pad.join("report.md"), "current\n").unwrap();
    let (is_error, text) = add(&mut w, &own);
    assert!(!is_error, "{text}");
    assert_eq!(
        w.store.item_outputs(id).unwrap().current[0].body,
        "current\n",
        "the file's current text"
    );
    assert!(
        w.store.output_export_hash(&own).unwrap().is_none(),
        "the file is only read"
    );

    let theirs = file(&other, "theirs.md", "theirs\n");
    let lead = std::mem::replace(&mut w.session, part_session);
    wrote(&mut w, "Write", &theirs);
    w.session = lead;
    assert_eq!(
        w.store.scratch_texts(part.id).unwrap(),
        std::slice::from_ref(&theirs),
        "the part's own record"
    );

    let shell = file(&pad, "shell.md", "made by a shell command\n");
    let outside_pad = file(&loose, "loose.md", "loose\n");
    wrote(&mut w, "Write", &outside_pad);
    let binary = file(&pad, "data.json", "{}");
    wrote(&mut w, "Write", &binary);
    assert_eq!(
        w.store.scratch_texts(w.task.id).unwrap(),
        std::slice::from_ref(&own),
        "nothing else is recorded"
    );

    let swapped = file(&pad, "swapped.md", "mine\n");
    let sub = pad.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let linked_file = file(&sub, "theirs.md", "mine\n");
    wrote(&mut w, "Write", &swapped);
    wrote(&mut w, "Write", &linked_file);
    std::fs::remove_dir_all(&sub).unwrap();
    link_folder(&other, &sub);

    for path in [theirs, shell, outside_pad, binary, linked_file] {
        let (is_error, text) = add(&mut w, &path);
        assert!(
            is_error && text.contains("wrote with the Write tool"),
            "{path}: {text}"
        );
    }
    std::fs::remove_file(pad.join("swapped.md")).unwrap();
    let (is_error, text) = add(&mut w, &swapped);
    assert!(
        is_error && text.contains("reading") && !text.contains("is not under"),
        "a missing file is named as one: {text}"
    );
}

#[test]
fn a_scratchpad_outside_the_temp_folder_or_turned_into_a_link_is_not_read() {
    let mut w = world("", false);
    w.start();
    link_item_to_task(&mut w);
    let pad = w.dir.path().join("temp").join("claude").join("scratchpad");
    let outside = w.dir.path().join("elsewhere").join("scratchpad");
    let other = w.dir.path().join("temp").join("other");
    for folder in [&pad, &outside, &other] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("report.md"), "text\n").unwrap();
    }
    let forward = |path: &Path| path.display().to_string().replace('\\', "/");
    let wrote = |w: &mut World, path: &str| {
        let input = json!({ "tool_name": "Write", "tool_input": { "file_path": path }, "tool_response": {} });
        w.hook(HookEvent::PostToolUse, &input);
    };
    wrote(&mut w, &forward(&outside.join("report.md")));
    assert!(
        w.store.scratch_texts(w.task.id).unwrap().is_empty(),
        "outside the temp folder"
    );
    let own = forward(&pad.join("report.md"));
    wrote(&mut w, &own);
    assert_eq!(
        w.store.scratch_texts(w.task.id).unwrap(),
        std::slice::from_ref(&own)
    );
    std::fs::remove_dir_all(&pad).unwrap();
    link_folder(&other, &pad);
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity,
        "item_output_add",
        &json!({ "kind": "report", "title": "Report", "path": own }),
    );
    assert!(
        is_error && text.contains("wrote with the Write tool"),
        "{text}"
    );
}

fn link_item_to_task(w: &mut World) -> i64 {
    let task = w.task.id;
    link_item_to(w, task)
}

fn link_item_to(w: &mut World, task: TaskId) -> i64 {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, MoveVia, Target,
    };
    use headwork_store::{BacklogMove, ItemShape};
    let draft = BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: "Worked item".to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let item = w
        .store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id;
    let start = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(item, &start).unwrap();
    item
}

#[test]
fn an_open_pull_request_meets_the_review_file_rule_and_becomes_the_previews_link() {
    let mut w = world("enforce = true", false);
    w.start();
    w.post("PushNotification", &json!({}));
    let item = link_item_to_task(&mut w);
    record_pr(&mut w);
    let first = two_questions("Review", "Other");
    assert_eq!(
        w.pre("AskUserQuestion", &first).exit,
        0,
        "the pull request is what is reviewed"
    );
    assert!(denied_rules(&w).is_empty(), "{:?}", denied_rules(&w));
    let outputs = w.store.item_outputs(item).unwrap().current;
    let link = outputs.iter().find(|output| output.kind == "link").unwrap();
    assert_eq!(link.title, "Pull request #1");
    assert_eq!(link.url.as_deref(), Some("https://github.com/o/r/pull/1"));
    let ask = w
        .events()
        .into_iter()
        .rev()
        .find(|e| e.kind == "ask-opened")
        .unwrap();
    assert!(
        ask.data.to_string().contains("(preview: PR #1)"),
        "{}",
        ask.data
    );
    w.pre("AskUserQuestion", &first);
    let again = w.store.item_outputs(item).unwrap().current;
    assert_eq!(
        again.iter().filter(|output| output.kind == "link").count(),
        1,
        "the same pull request is stored once"
    );
}

#[test]
fn a_merged_pull_request_does_not_meet_the_review_file_rule() {
    let mut w = world("enforce = true", false);
    w.start();
    w.post("PushNotification", &json!({}));
    record_pr(&mut w);
    w.store
        .record_pr(
            w.task.id,
            &headwork_store::PrSeen {
                repo: "o/r",
                number: 1,
                url: "https://github.com/o/r/pull/1",
                state: "merged",
            },
            Actor::Hook,
        )
        .unwrap();
    let first = two_questions("Review", "Other");
    assert_eq!(
        w.pre("AskUserQuestion", &first).exit,
        2,
        "nothing to review"
    );
    assert_eq!(denied_rules(&w), ["ask-review-file"], "the rule");
}

#[test]
fn the_send_user_file_event_drops_unsafe_characters_from_the_paths() {
    let mut w = world("", false);
    w.start();
    let input = json!({
        "tool_name": "SendUserFile",
        "tool_input": { "file_paths": ["/tmp/\u{202E}a\u{200B}.png", "\u{2028}"] },
        "tool_response": {}
    });
    w.hook(HookEvent::PostToolUse, &input);
    let sent = w
        .events()
        .into_iter()
        .find(|event| event.kind == "tool-used" && event.data["tool"] == "SendUserFile")
        .unwrap();
    assert_eq!(sent.data["paths"], json!(["/tmp/a.png"]), "{sent:?}");
}

#[test]
fn the_send_user_file_event_caps_the_paths_it_keeps() {
    let mut w = world("", false);
    w.start();
    let many: Vec<String> = (0..20).map(|n| format!("/tmp/{n}.png")).collect();
    let long = "x".repeat(2000);
    let input = json!({
        "tool_name": "SendUserFile",
        "tool_input": { "file_paths": many, "path": long },
        "tool_response": {}
    });
    w.hook(HookEvent::PostToolUse, &input);
    let sent = w
        .events()
        .into_iter()
        .find(|event| event.kind == "tool-used" && event.data["tool"] == "SendUserFile")
        .unwrap();
    let paths = sent.data["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 8, "a few paths");
    assert_eq!(paths[0].as_str().unwrap().len(), 512, "capped");
}

fn part_session(w: &mut World, id: &str) -> Task {
    let part = w.part("probe");
    w.store
        .record_session(
            &NewSession {
                id: id.to_owned(),
                task_id: Some(part.id),
                role: Role::Worker,
                rc_name: "probe".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    id.clone_into(&mut w.session);
    part
}

fn hinted_names(text: &str) -> Vec<String> {
    let query = text
        .split("`select:")
        .nth(1)
        .and_then(|rest| rest.split('`').next())
        .unwrap_or_default();
    query
        .split(',')
        .filter_map(|name| name.strip_prefix("mcp__plugin_headwork_headwork__"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_worker_start_names_the_tools_its_server_lists() {
    let mut w = world("", false);
    let text = start_strings(&mut w, "startup").join("\n");
    let identity = worker_identity(&w);
    let listed = w.tool_names(identity);
    assert!(!listed.is_empty(), "the worker has tools");
    assert_eq!(hinted_names(&text), listed, "{text}");
    assert!(text.contains("mcp-missing"), "the missing clause: {text}");
    assert!(text.contains("recap --write -"), "the CLI fallback: {text}");
    assert!(
        w.store
            .events(EventFilter {
                task: None,
                limit: 500
            })
            .unwrap()
            .iter()
            .all(|event| event.kind != "mcp-probe"),
        "no probe event"
    );
}

#[test]
fn a_lead_start_names_the_tools_its_server_lists() {
    let mut w = world(REVIEWS, false);
    let text = start_strings(&mut w, "startup").join("\n");
    let identity = worker_identity(&w);
    let listed = w.tool_names(identity);
    assert!(listed.iter().any(|name| name == "part_spawn"), "{listed:?}");
    assert_eq!(hinted_names(&text), listed, "{text}");
}

#[test]
fn a_reviewer_start_names_the_tools_its_server_lists() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let identity = reviewer(&w, &part);
    let session = w.store.session_of(part.id).unwrap().unwrap().id;
    w.session = session;
    let text = start_strings(&mut w, "startup").join("\n");
    let listed = w.tool_names(identity);
    assert!(
        listed.iter().any(|name| name == "review_next"),
        "{listed:?}"
    );
    assert_eq!(hinted_names(&text), listed, "{text}");
}

#[test]
fn a_compact_or_clear_start_gets_no_tool_hint() {
    let mut w = world(LEADS, false);
    part_session(&mut w, "part-compact");
    for source in ["compact", "clear"] {
        let text = start_strings(&mut w, source).join("\n");
        assert!(!text.contains("headwork MCP server"), "{source}: {text}");
    }
    let text = start_strings(&mut w, "startup").join("\n");
    assert!(
        text.contains("headwork MCP server"),
        "startup hints: {text}"
    );
}

fn open_pr(w: &mut World, number: i64) {
    w.store
        .record_pr(
            w.task.id,
            &headwork_store::PrSeen {
                repo: "Ivan091/demo",
                number,
                url: &format!("https://github.com/Ivan091/demo/pull/{number}"),
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
}

fn running_job(w: &mut World) -> i64 {
    let argv = vec!["bash".to_owned()];
    w.store
        .register_job(
            &headwork_store::NewJob {
                task_id: Some(w.task.id),
                session_id: None,
                project: "demo",
                label: "training",
                park_policy: headwork_core::config::ParkPolicy::Rerun,
                argv: &argv,
                cwd: "S:/Code/demo",
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "jobs/training.log",
            },
            Actor::Worker,
        )
        .unwrap()
}

fn pr_url(number: i64) -> String {
    format!("https://github.com/Ivan091/demo/pull/{number}")
}

fn register_wait(w: &World, target: &headwork_core::wait::WaitedOn, args: &str) {
    let pid = std::process::id();
    w.store
        .wait_started(
            w.task.id,
            Some(&w.session),
            pid,
            headwork_adapters::proc::identify(pid).as_ref(),
            target,
            args,
        )
        .unwrap();
}

fn register_own_wait(w: &World) {
    let pr = headwork_core::wait::PrRef::Url(pr_url(157));
    register_wait(w, &headwork_core::wait::WaitedOn::Pr(pr), "--checks url");
}

fn stop_deny(w: &mut World, prompt: &str) -> Option<String> {
    let before = unwatched_stops(w);
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": prompt }));
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Waiting." }),
    );
    if unwatched_stops(w) == before {
        return None;
    }
    w.events()
        .into_iter()
        .rfind(|event| event.data["rule"] == "stop-unfinished")
        .and_then(|event| event.data["reason"].as_str().map(str::to_owned))
}

fn unwatched_stops(w: &World) -> usize {
    w.denies()
        .iter()
        .filter(|(_, rule)| rule == "stop-unfinished")
        .count()
}

const NO_PRESENCE: &str = "push_window_secs = 0\nstop_presence_secs = 0";

#[test]
fn a_task_in_review_stops_only_with_a_live_wait_on_its_pull_request() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.store
        .transition(
            w.task.id,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Hook,
        )
        .unwrap();
    open_pr(&mut w, 157);
    let stop = json!({ "last_assistant_message": "The pull request waits for its gate." });
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(unwatched_stops(&w), 1, "{:?}", w.denies());
    let denied = w
        .events()
        .into_iter()
        .find(|event| event.data["rule"] == "stop-unfinished")
        .unwrap();
    assert!(
        denied.data["reason"]
            .as_str()
            .unwrap()
            .contains(&format!(
                "`headwork wait --checks {url}` (checks) or `headwork wait --pr {url} --merged` (a merge by someone else)",
                url = pr_url(157)
            )),
        "{:?}",
        denied.data
    );
    register_own_wait(&w);
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "again" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(unwatched_stops(&w), 1, "a live wait excuses the stop");
    w.store
        .wait_ended(w.task.id, Some(&w.session), std::process::id(), 0)
        .unwrap();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "again" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(unwatched_stops(&w), 2, "an ended wait does not");
}

#[test]
fn a_wait_whose_process_is_gone_or_reused_does_not_excuse_the_stop() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.store
        .transition(
            w.task.id,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Hook,
        )
        .unwrap();
    open_pr(&mut w, 157);
    let own = std::process::id();
    let other = headwork_core::process::ProcessIdentity {
        image: "not-this-program.exe".to_owned(),
        started: 1,
    };
    let target = headwork_core::wait::WaitedOn::Pr(headwork_core::wait::PrRef::Url(pr_url(157)));
    w.store
        .wait_started(
            w.task.id,
            None,
            own,
            Some(&other),
            &target,
            "--pr url --merged",
        )
        .unwrap();
    w.store
        .wait_started(
            w.task.id,
            None,
            u32::MAX - 1,
            Some(&other),
            &target,
            "--pr url --merged",
        )
        .unwrap();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Waiting for the gate." }),
    );
    assert_eq!(unwatched_stops(&w), 1, "{:?}", w.denies());
}

#[test]
fn a_working_task_with_a_running_job_may_stop_until_the_job_ends() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    let job = running_job(&mut w);
    assert_eq!(
        stop_deny(&mut w, "go"),
        None,
        "a running job is something running"
    );
    w.store
        .set_job_state(job, headwork_core::JobMove::Done, None, Actor::Worker)
        .unwrap();
    assert!(stop_deny(&mut w, "again").is_some(), "the job is over");
}

fn merged_not_done_stops(w: &World) -> usize {
    w.denies()
        .iter()
        .filter(|(_, rule)| rule == "stop-merged-not-done")
        .count()
}

#[test]
fn a_pull_request_the_host_says_merged_is_no_unwatched_wait() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.store
        .transition(
            w.task.id,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Hook,
        )
        .unwrap();
    open_pr(&mut w, 157);
    w.git.merged_urls.borrow_mut().push(pr_url(157));
    let stop = json!({ "last_assistant_message": "Merged." });
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(unwatched_stops(&w), 0, "{:?}", w.denies());
    assert_eq!(merged_not_done_stops(&w), 1, "{:?}", w.denies());
}

#[test]
fn a_merged_task_is_told_to_call_done() {
    let mut w = merged_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Merged." }),
    );
    assert_eq!(merged_not_done_stops(&w), 1, "{:?}", w.denies());
}

fn reported_done_stops(w: &World) -> usize {
    w.denies()
        .iter()
        .filter(|(_, rule)| rule == "stop-reported-done")
        .count()
}

#[test]
fn a_worker_that_reported_done_and_stops_closes_its_task() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.reported();
    let reply = w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Done." }),
    );
    assert_eq!(reply.exit, 0, "the stop is allowed");
    assert_eq!(w.state(), TaskState::Closing, "closing");
    assert!(w.denies().is_empty(), "{:?}", w.denies());
}

#[test]
fn a_refused_close_at_the_stop_tells_the_worker_to_call_done() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.reported();
    w.prs.set("sand", pr(PrState::Open));
    let stop = json!({ "last_assistant_message": "Done." });
    let reply = w.hook(HookEvent::Stop, &stop);
    assert_eq!(reply.exit, 2, "the stop is denied");
    assert_eq!(reported_done_stops(&w), 1, "{:?}", w.denies());
    assert_eq!(w.state(), TaskState::Working, "left as it was");
    let reason = w
        .events()
        .into_iter()
        .find(|event| event.kind == "deny")
        .unwrap()
        .data["reason"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        reason.contains("call the headwork `done` tool") && reason.contains("still open"),
        "{reason}"
    );
    w.hook(HookEvent::Stop, &stop);
    w.hook(HookEvent::Stop, &stop);
    let reply = w.hook(HookEvent::Stop, &stop);
    assert_eq!(reply.exit, 0, "the block limit lets it stop");
    assert_eq!(reported_done_stops(&w), 3, "{:?}", w.denies());
}

fn done_review_world() -> World {
    let mut w = world_of(NO_PRESENCE, "", false, "review");
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.reported();
    w
}

fn stop_after_done(w: &mut World) -> HookReply {
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Done." }),
    )
}

fn assert_left_working(w: &mut World) {
    let reply = stop_after_done(w);
    assert_eq!(reply.exit, 0, "the stop is allowed: {reply:?}");
    assert_eq!(w.state(), TaskState::Working, "not closed under its work");
    assert_eq!(reported_done_stops(w), 0, "{:?}", w.denies());
}

#[test]
fn a_review_task_that_reported_done_closes_at_its_stop() {
    let mut w = done_review_world();
    assert_eq!(stop_after_done(&mut w).exit, 0, "the stop is allowed");
    assert_eq!(w.state(), TaskState::Closing, "closing");
}

#[test]
fn a_review_task_with_background_work_is_not_closed_at_its_stop() {
    let mut w = done_review_world();
    post_tool(
        &mut w,
        "Bash",
        &json!({ "command": "sleep 99", "run_in_background": true }),
        &json!({ "backgroundTaskId": "b1" }),
    );
    assert_left_working(&mut w);
}

#[test]
fn a_review_task_with_a_running_job_is_not_closed_at_its_stop() {
    let mut w = done_review_world();
    running_job(&mut w);
    assert_left_working(&mut w);
}

#[test]
fn a_blocked_report_closes_nothing_at_the_stop() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.store
        .append_event(
            Actor::Worker,
            Some(w.task.id),
            Some(&w.session),
            "report",
            &json!({ "status": "blocked" }),
        )
        .unwrap();
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Blocked." }),
    );
    assert_eq!(w.state(), TaskState::Working, "still working");
}

fn merged_world() -> World {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    for trigger in [
        Trigger::ReviewOpened { repo_allowed: true },
        Trigger::Merged {
            source: headwork_core::lifecycle::MergeSource::GitHost,
            policy: headwork_core::lifecycle::MergePolicy::Deliver,
        },
    ] {
        w.store
            .transition(w.task.id, &trigger, Actor::Hook)
            .unwrap();
    }
    w
}

#[test]
fn a_merged_task_with_a_running_job_may_stop_until_the_job_ends() {
    let mut w = merged_world();
    assert_eq!(w.state(), TaskState::Merged);
    let job = running_job(&mut w);
    assert_eq!(stop_deny(&mut w, "go"), None, "{:?}", w.denies());
    assert_eq!(merged_not_done_stops(&w), 0, "{:?}", w.denies());
    w.store
        .set_job_state(job, headwork_core::JobMove::Done, None, Actor::Worker)
        .unwrap();
    assert_eq!(stop_deny(&mut w, "again"), None, "{:?}", w.denies());
    assert_eq!(merged_not_done_stops(&w), 1, "{:?}", w.denies());
}

#[test]
fn any_live_wait_excuses_the_stop_whatever_it_watches() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    open_pr(&mut w, 157);
    let reason = stop_deny(&mut w, "go").unwrap();
    assert!(
        reason.contains(&pr_url(157)),
        "the hint names the wait: {reason}"
    );
    register_wait(
        &w,
        &headwork_core::wait::WaitedOn::Task,
        "--task t --merged",
    );
    assert_eq!(stop_deny(&mut w, "two"), None, "{:?}", w.denies());
}

#[test]
fn a_wait_by_number_alone_is_a_live_wait_that_excuses_the_stop() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    open_pr(&mut w, 157);
    assert!(stop_deny(&mut w, "zero").is_some(), "no wait yet");
    let wait =
        |number| headwork_core::wait::WaitedOn::Pr(headwork_core::wait::PrRef::Number(number));
    register_wait(&w, &wait(158), "--pr 158 --merged");
    assert_eq!(stop_deny(&mut w, "one"), None, "{:?}", w.denies());
}

#[test]
fn a_merged_or_closed_recorded_pull_request_is_not_a_target() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    open_pr(&mut w, 157);
    let open = stop_deny(&mut w, "one").unwrap();
    assert!(open.contains(&pr_url(157)), "open: {open}");
    for state in ["merged", "closed"] {
        w.store
            .record_pr(
                w.task.id,
                &headwork_store::PrSeen {
                    repo: "Ivan091/demo",
                    number: 157,
                    url: &pr_url(157),
                    state,
                },
                Actor::Tick,
            )
            .unwrap();
        let reason = stop_deny(&mut w, state);
        if state == "merged" {
            assert_eq!(reason, None, "{state}");
            assert_eq!(merged_not_done_stops(&w), 1, "{:?}", w.denies());
        } else {
            let reason = reason.unwrap();
            assert!(!reason.contains(&pr_url(157)), "{state}: {reason}");
        }
    }
}

fn review_world() -> World {
    world(&format!("{NO_PRESENCE}{REVIEWS}"), false)
}

#[test]
fn a_stop_names_no_merging_wait_while_a_review_of_the_task_is_open() {
    let mut w = review_world();
    w.start();
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    for project in w.config.projects.values_mut() {
        project.deliver = headwork_core::config::Delivery::Pr;
    }
    open_pr(&mut w, 157);
    let review = w
        .store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    set_review_state(&w, review.id, "delivered");
    let reason = stop_deny(&mut w, "delivered").unwrap();
    assert!(reason.contains("headwork wait --checks"), "{reason}");
    assert!(!reason.contains("--merge`"), "{reason}");
    set_review_state(&w, review.id, "asking");
    assert_eq!(stop_deny(&mut w, "asking"), None, "a review under way");
    set_review_state(&w, review.id, "done");
    let reason = stop_deny(&mut w, "done").unwrap();
    assert!(reason.contains("--merge`"), "{reason}");
}

fn set_review_state(w: &World, id: i64, state: &str) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "UPDATE reviews SET state = ?1 WHERE id = ?2",
        rusqlite::params![state, id],
    )
    .unwrap();
}

#[test]
fn a_review_under_way_lets_its_lead_stop_and_a_delivered_one_does_not() {
    let mut w = review_world();
    w.start();
    let review = w
        .store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    let reason = stop_deny(&mut w, "one").unwrap();
    assert!(reason.contains("start it with review_start"), "{reason}");
    for state in ["running", "rechecking"] {
        set_review_state(&w, review.id, state);
        assert_eq!(stop_deny(&mut w, state), None, "{state}");
    }
    set_review_state(&w, review.id, "delivered");
    let reason = stop_deny(&mut w, "delivered").unwrap();
    assert!(reason.contains("call review_resolve"), "{reason}");
    assert!(!reason.contains("--review"), "{reason}");
}

#[test]
fn a_review_of_another_task_is_not_a_target() {
    let mut w = review_world();
    w.start();
    let other = w.part("other");
    let review = w
        .store
        .request_review(other.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "UPDATE reviews SET state = 'running', part_id = ?1 WHERE id = ?2",
        rusqlite::params![w.task.id.0, review.id],
    )
    .unwrap();
    let seen = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(
        seen.task_id, other.id,
        "the review is reached through its part"
    );
    assert_eq!(stop_deny(&mut w, "go"), None);
}

#[test]
fn the_hint_names_the_pull_request_until_the_review_runs() {
    let mut w = review_world();
    w.start();
    open_pr(&mut w, 157);
    let review = w
        .store
        .request_review(w.task.id, "code", Level::Light, "", Actor::User)
        .unwrap();
    set_review_state(&w, review.id, "delivered");
    let reason = stop_deny(&mut w, "one").unwrap();
    assert!(reason.contains(&pr_url(157)), "{reason}");
    set_review_state(&w, review.id, "running");
    assert_eq!(stop_deny(&mut w, "two"), None, "{:?}", w.denies());
}

#[test]
fn a_keep_task_excuses_the_unwatched_stop_and_a_present_user_does_not() {
    let mut keep = world(NO_PRESENCE, true);
    keep.start();
    keep.store
        .transition(
            keep.task.id,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Hook,
        )
        .unwrap();
    open_pr(&mut keep, 3);
    keep.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    keep.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Waiting." }),
    );
    assert_eq!(unwatched_stops(&keep), 0, "a keep task");
    let mut present = world("", false);
    present.start();
    open_pr(&mut present, 3);
    present.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "status?" }));
    present.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "The pull request is open." }),
    );
    assert_eq!(
        unwatched_stops(&present),
        1,
        "the user at the pane is no way out"
    );
}

fn superseded_reasons(w: &World) -> Vec<String> {
    w.events()
        .iter()
        .filter(|event| event.kind == "ask-superseded")
        .map(|event| event.data["reason"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn a_superseded_ask_records_why_the_user_typed_past_it_or_the_session_asked_again() {
    let mut w = world_in("", "", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.pre("PushNotification", &json!({ "message": "Ship?" }));
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Good, merge", "Drop"], "Approach"),
    );
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Merge (Recommended)", "Wait"], "Plan"),
    );
    assert_eq!(
        superseded_reasons(&w),
        ["session-asked-again"],
        "a new ask supersedes the first"
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "merge it after CI" }),
    );
    assert_eq!(
        superseded_reasons(&w),
        ["session-asked-again", "user-typed-past"],
        "a typed prompt supersedes the second"
    );
}

#[test]
fn a_review_ask_attaches_the_file_it_sent_as_a_preview_once_and_quotes_its_id() {
    use headwork_core::backlog::{BacklogActor, MoveVia, OutputKind, Target};
    use headwork_store::{BacklogMove, ItemShape};
    let mut w = world("", false);
    w.start();
    let item = epic_item(&mut w, "Shots", &ItemShape::default());
    w.store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(w.task.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
    let shot = w.dir.path().join("preview.png");
    std::fs::write(&shot, b"pixels").unwrap();
    let path = shot.display().to_string().replace('\\', "/");
    let sent = json!({
        "tool_name": "SendUserFile",
        "tool_input": { "file_path": path },
        "tool_response": {}
    });
    let asked = ask_input(&["Good, merge (Recommended)", "Drop it"], "Merge");
    for round in 0..2 {
        w.hook(HookEvent::PostToolUse, &sent);
        assert_eq!(w.pre("AskUserQuestion", &asked).exit, 0, "round {round}");
    }
    let outputs = w.store.item_outputs(item).unwrap();
    assert_eq!(
        outputs.current.len(),
        1,
        "same hash, stored once: {outputs:?}"
    );
    assert!(outputs.history.is_empty(), "nothing replaced");
    let preview = &outputs.current[0];
    assert_eq!(preview.kind, OutputKind::Preview.as_str());
    assert_eq!(preview.path.as_deref(), Some(path.as_str()));
    assert_eq!(preview.meta["size"], 6, "{:?}", preview.meta);
    let ask = w.store.open_ask_of(&w.session).unwrap().unwrap();
    let question = w.store.ask(ask).unwrap().unwrap().question;
    assert!(
        question.contains(&format!("output #{} on item #{item}", preview.id)),
        "{question}"
    );
}

#[test]
fn a_review_ask_of_a_task_without_an_item_or_a_question_attaches_nothing() {
    let mut w = world("", false);
    w.start();
    let shot = w.dir.path().join("preview.png");
    std::fs::write(&shot, b"pixels").unwrap();
    w.hook(
        HookEvent::PostToolUse,
        &json!({
            "tool_name": "SendUserFile",
            "tool_input": { "file_path": shot.display().to_string() },
            "tool_response": {}
        }),
    );
    assert_eq!(
        w.pre("AskUserQuestion", &ask_input(&["Good", "Drop it"], "Merge"))
            .exit,
        0
    );
    let ask = w.store.open_ask_of(&w.session).unwrap().unwrap();
    let question = w.store.ask(ask).unwrap().unwrap().question;
    assert_eq!(question, "Ship?", "no item, no quote");
}

#[test]
fn only_a_review_ask_with_a_file_still_there_attaches_a_preview() {
    use headwork_core::backlog::{BacklogActor, MoveVia, Target};
    use headwork_store::{BacklogMove, ItemShape};
    let mut w = world("", false);
    w.start();
    let item = epic_item(&mut w, "Shots", &ItemShape::default());
    w.store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(w.task.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
    let shot = w.dir.path().join("gone.png");
    std::fs::write(&shot, b"pixels").unwrap();
    let sent = json!({
        "tool_name": "SendUserFile",
        "tool_input": { "file_path": shot.display().to_string() },
        "tool_response": {}
    });
    w.hook(HookEvent::PostToolUse, &sent);
    let ship = ask_input(&["Ship it", "Drop it"], "Ship");
    assert_eq!(w.pre("AskUserQuestion", &ship).exit, 0);
    assert_eq!(
        w.store.item_outputs(item).unwrap().current.len(),
        0,
        "a non-review ask attaches nothing"
    );
    std::fs::remove_file(&shot).unwrap();
    let review = ask_input(&["Good", "Drop it"], "Merge");
    assert_eq!(
        w.pre("AskUserQuestion", &review).exit,
        0,
        "a gone file never blocks the ask"
    );
    assert_eq!(
        w.store.item_outputs(item).unwrap().current.len(),
        0,
        "a file that is gone attaches nothing"
    );
    let ask = w.store.open_ask_of(&w.session).unwrap().unwrap();
    assert_eq!(w.store.ask(ask).unwrap().unwrap().question, "Ship?");
}

#[test]
fn a_file_sent_before_the_file_window_is_not_attached() {
    use headwork_core::backlog::{BacklogActor, MoveVia, Target};
    use headwork_store::{BacklogMove, ItemShape};
    let mut w = world_in("file_window_secs = 0", "", false);
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let item = epic_item(&mut w, "Shots", &ItemShape::default());
    w.store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(w.task.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(MoveVia::Spawn)
            },
        )
        .unwrap();
    let shot = w.dir.path().join("old.png");
    std::fs::write(&shot, b"pixels").unwrap();
    w.hook(
        HookEvent::PostToolUse,
        &json!({
            "tool_name": "SendUserFile",
            "tool_input": { "file_path": shot.display().to_string() },
            "tool_response": {}
        }),
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let review = ask_input(&["Good", "Drop it"], "Merge");
    w.pre("AskUserQuestion", &review);
    assert_eq!(
        w.store.item_outputs(item).unwrap().current.len(),
        0,
        "a file sent outside the window attaches nothing"
    );
}

#[test]
fn a_merge_ask_task_may_not_merge_without_a_review_answer_and_an_auto_task_may() {
    let mut w = world("", false);
    w.start();
    w.pre("Bash", &json!({ "command": "gh pr merge 5 --squash" }));
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "merge-ask-unanswered".to_owned())]
    );
    w.pre("Bash", &json!({ "command": "gh pr view 5" }));
    assert_eq!(w.denies().len(), 1, "reading a pull request is allowed");
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    w.pre("Bash", &json!({ "command": "gh pr merge 5 --squash" }));
    assert_eq!(w.denies().len(), 1, "an auto task merges");
}

#[test]
fn a_merge_ask_task_may_not_merge_with_the_waiting_command_either() {
    let mut w = world("", false);
    w.start();
    w.pre("Bash", &json!({ "command": "headwork wait --checks 5" }));
    assert!(w.denies().is_empty(), "{:?}", w.denies());
    w.pre(
        "Bash",
        &json!({ "command": "headwork wait --checks 5 --merge" }),
    );
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "merge-ask-unanswered".to_owned())]
    );
}

#[test]
fn an_auto_task_merges_a_deleting_pull_request_without_a_review_answer() {
    let mut w = world("", false);
    w.start();
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::Judged,
            Actor::Hook,
        )
        .unwrap();
    w.pre("Bash", &json!({ "command": "gh pr merge 5 --squash" }));
    assert!(w.denies().is_empty(), "{:?}", w.denies());
}

#[test]
fn an_ask_task_may_not_run_the_delivery_script_without_no_merge() {
    let mut w = world("", false);
    w.start();
    w.pre("Bash", &json!({ "command": "scripts/ship.sh \"feat: x\"" }));
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "merge-ask-unanswered".to_owned())]
    );
    w.pre(
        "Bash",
        &json!({ "command": "scripts/ship.sh --no-merge \"feat: x\"" }),
    );
    assert_eq!(w.denies().len(), 1, "--no-merge does not merge");
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    w.pre("Bash", &json!({ "command": "scripts/ship.sh \"feat: x\"" }));
    assert_eq!(w.denies().len(), 1, "an auto task merges");
}

#[test]
fn the_delivery_script_merge_follows_the_ask_mode_through_bash() {
    let mut w = world("", false);
    w.start();
    let merging = json!({ "command": "bash scripts/ship.sh -m x" });
    w.pre("Bash", &merging);
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "merge-ask-unanswered".to_owned())],
        "an ask task's delivery merges"
    );
    w.pre(
        "Bash",
        &json!({ "command": "scripts/ship.sh -m x --no-merge" }),
    );
    assert_eq!(w.denies().len(), 1, "--no-merge does not merge");
    let ask = headwork_store::NewAsk {
        task_id: Some(w.task.id),
        session_id: None,
        kind: headwork_core::AskKind::Review,
        question: "Ship it?".to_owned(),
        options: vec!["Ship it".to_owned(), "Drop it".to_owned()],
        header: None,
    };
    let id = w.store.open_ask(&ask, Actor::Hook).unwrap();
    w.store.answer_ask(id, "Ship it", Actor::User).unwrap();
    w.pre("Bash", &merging);
    assert_eq!(w.denies().len(), 1, "an answered Merge ask releases it");
    let mut auto = world("", false);
    auto.start();
    auto.store
        .set_task_merge(
            auto.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    auto.pre("Bash", &merging);
    assert!(auto.denies().is_empty(), "an auto task merges");
}

#[test]
fn a_path_output_stored_by_the_task_meets_the_review_file_rule_without_send_user_file() {
    let mut w = world("enforce = true", false);
    w.start();
    w.post("PushNotification", &json!({}));
    let first = two_questions("Review", "Other");
    assert_eq!(w.pre("AskUserQuestion", &first).exit, 2, "no file yet");
    assert_eq!(denied_rules(&w), ["ask-review-file"], "the rule");
    let item = w
        .store
        .add_backlog_item(&digest_backlog_item("Shown"), Actor::User)
        .unwrap()
        .id;
    w.store
        .add_output(
            &headwork_store::NewOutput {
                item_id: item,
                task_id: Some(w.task.id.0),
                kind: headwork_core::backlog::OutputKind::Preview,
                title: "Preview",
                body: "",
                url: None,
                path: Some("/tmp/preview.png"),
                meta: None,
                created_by: "worker",
            },
            Actor::Hook,
        )
        .unwrap();
    assert_eq!(
        w.pre("AskUserQuestion", &first).exit,
        0,
        "the stored file counts"
    );
}

#[test]
fn a_bash_command_without_a_git_or_gh_word_asks_git_nothing() {
    let mut w = world("", false);
    let cwd = w.worktree();
    for command in ["cat github.md", "echo digit high through", "cargo test"] {
        pre_bash_in(&mut w, &cwd, command);
    }
    assert_eq!(w.git.probed.get(), 0, "no git word, no git probe");
    pre_bash_in(&mut w, &cwd, "bash -c \"git status\"");
    assert_eq!(w.git.probed.get(), 1, "a git word asks for the branch once");
}

impl World {
    fn unrelated_task(&mut self, slug: &str) -> Task {
        let new = headwork_store::NewTask {
            loop_spec: None,
            request: TaskRequest {
                project: ProjectName::new("demo").unwrap(),
                slug: Slug::new(slug).unwrap(),
                kind: "task".to_owned(),
                model: Some(Model::Haiku),
                effort: None,
                in_main: false,
                keep: false,
                close: CloseMode::Silent,
                review: None,
                decision: None,
                merge: MergeMode::Ask,
            },
            brief_path: self.dir.path().join("brief.md").display().to_string(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: TaskShape::Plain,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        self.store
            .create_task(&self.config, &new, Actor::User)
            .unwrap()
    }
}

fn board_names(text: &str) -> Vec<String> {
    let board: Value = serde_json::from_str(text).unwrap();
    board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["name"].as_str().unwrap().to_owned())
        .collect()
}

const COMMENT_PR: &str = "https://github.com/Ivan091/demo/pull/5";

fn user_comment(w: &mut World, gh_id: &str, thread: Option<&str>) -> i64 {
    use headwork_core::pr_comments::{CommentKind, Counting};
    let pr = headwork_store::NewPr {
        repo: "Ivan091/demo".to_owned(),
        number: 5,
        url: COMMENT_PR.to_owned(),
    };
    w.store
        .record_report(w.task.id, &w.session, "review", "opened", &[], Some(&pr))
        .unwrap();
    let pr_id = w
        .store
        .prs_to_poll(36500)
        .unwrap()
        .into_iter()
        .find(|row| row.url == COMMENT_PR)
        .unwrap()
        .pr_id;
    let seen = headwork_store::SeenComment {
        gh_id,
        database_id: Some(1),
        kind: if thread.is_some() {
            CommentKind::Thread
        } else {
            CommentKind::Issue
        },
        thread_id: thread,
        resolved: false,
        author: "Ivan091",
        body: "please rename this",
        path: thread.map(|_| "src/a.rs"),
        line: thread.map(|_| 9),
        created_at: "2026-12-01T10:00:00Z",
        edited_at: None,
        review_id: None,
        counting: Counting::Counts,
    };
    w.store
        .record_pr_comment(pr_id, &seen, Actor::Tick)
        .unwrap();
    w.store
        .task_pr_comments(w.task.id, None)
        .unwrap()
        .into_iter()
        .find(|row| row.gh_id == gh_id)
        .unwrap()
        .id
}

fn tool_events(w: &World, kind: &str) -> Vec<EventRecord> {
    w.events()
        .into_iter()
        .filter(|event| event.kind == kind)
        .collect()
}

#[test]
fn a_workers_board_never_shows_a_task_whose_session_ended_as_working() {
    let mut w = world("", true);
    w.start();
    let session = w.session.clone();
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    let (is_error, text) = w.tool(worker_identity(&w), "board", &json!({}));
    assert!(!is_error, "{text}");
    let board: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(board["tasks"][0]["state"], "interrupted", "{text}");
    assert_eq!(w.state(), TaskState::Interrupted, "recorded");
}

#[test]
fn a_plain_workers_board_is_the_machines_and_its_inbox_is_empty_without_asks() {
    let mut w = world("", false);
    w.start();
    w.unrelated_task("other");
    let (is_error, text) = w.tool(worker_identity(&w), "board", &json!({}));
    assert!(!is_error, "{text}");
    let mut names = board_names(&text);
    names.sort();
    assert_eq!(names, ["demo-other", "demo-sand"], "{text}");
    let (is_error, text) = w.tool(worker_identity(&w), "inbox", &json!({}));
    assert!(!is_error && text.trim() == "[]", "{text}");
}

#[test]
fn a_leads_board_and_inbox_show_only_the_lead_and_its_parts() {
    let mut w = world(LEADS, false);
    w.start();
    let (is_error, text) = part_spawn(&mut w, &json!({ "slug": "review", "brief": "Review it." }));
    assert!(!is_error, "{text}");
    let other = w.unrelated_task("other");
    let (_, text) = w.tool(worker_identity(&w), "board", &json!({}));
    let mut lead = board_names(&text);
    lead.sort();
    assert_eq!(lead, ["demo-sand", "demo-sand-review"], "the lead's board");
    w.store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(other.id),
                session_id: None,
                kind: headwork_core::AskKind::Tool,
                question: "Other?".to_owned(),
                options: vec!["1".to_owned(), "2".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    let (_, text) = w.tool(worker_identity(&w), "inbox", &json!({}));
    assert!(
        !text.contains("Other?"),
        "another task's ask stays out: {text}"
    );
}

#[test]
fn a_host_that_cannot_say_leaves_the_pull_request_an_unwatched_wait() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    open_pr(&mut w, 157);
    w.git.merged_urls.borrow_mut().push(pr_url(157));
    w.git.merged_down = true;
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Waiting." }),
    );
    assert_eq!(unwatched_stops(&w), 1, "{:?}", w.denies());
    assert_eq!(merged_not_done_stops(&w), 0, "{:?}", w.denies());
}

#[test]
fn a_merged_pull_request_beside_an_open_one_leaves_the_open_one_the_wait() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    open_pr(&mut w, 157);
    open_pr(&mut w, 158);
    w.git.merged_urls.borrow_mut().push(pr_url(158));
    let reason = stop_deny(&mut w, "go").unwrap();
    assert!(reason.contains(&pr_url(157)), "{reason}");
    assert!(
        !reason.contains(&pr_url(158))
            && !reason.contains("PR #158")
            && !reason.contains("--checks 158"),
        "the merged one is not waited for: {reason}"
    );
    assert_eq!(merged_not_done_stops(&w), 0, "{:?}", w.denies());
}

#[test]
fn a_workers_message_to_the_console_or_headwork_is_refused_and_logged() {
    let mut w = world("", false);
    w.start();
    for to in ["console", "headwork", "console [ab12]"] {
        let reply = w.pre("SendMessage", &json!({ "to": to, "message": "hi" }));
        assert_eq!(reply.exit, 2, "{to}: {reply:?}");
        assert_eq!(reply.stderr.as_deref(), Some(UNSENT_REASON), "{to}");
    }
    let unsent: Vec<EventRecord> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == EVENT_UNSENT)
        .collect();
    assert_eq!(unsent.len(), 3, "{unsent:?}");
    assert_eq!(unsent[0].data["to"], "console");
    assert_eq!(unsent[0].data["message"], "hi");
}

#[test]
fn a_workers_message_to_another_session_is_untouched() {
    let mut w = world("", false);
    w.start();
    let reply = w.pre(
        "SendMessage",
        &json!({ "to": "demo-lead", "message": "hi" }),
    );
    assert_eq!(reply.exit, 0, "{reply:?}");
    assert!(
        w.events().iter().all(|event| event.kind != EVENT_UNSENT),
        "nothing logged"
    );
}

fn requested_review(w: &mut World) -> PathBuf {
    w.start();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "review 2" }),
    );
    let tree = w.worktree();
    std::fs::write(tree.join("change.txt"), "new").unwrap();
    git(&tree, &["add", "change.txt"]);
    git(&tree, &["commit", "-q", "-m", "change"]);
    tree
}

fn rev_of(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("rev-parse")
        .args(args)
        .current_dir(dir)
        .output_logged()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn land_on_master(w: &World, tree: &Path, fast_forward: bool) -> String {
    let main = w.dir.path().join("demo");
    let branch = rev_of(tree, &["--abbrev-ref", "HEAD"]);
    let before = rev_of(&main, &["master"]);
    let mode = if fast_forward { "--ff-only" } else { "--no-ff" };
    git(&main, &["merge", "-q", mode, "-m", "merge", &branch]);
    git(
        &main,
        &["update-ref", "refs/remotes/origin/master", "master"],
    );
    before
}

#[test]
fn a_review_started_after_the_merge_commit_reviews_the_merged_diff() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0\n[leads]\nenabled = true\n\n[reviews]\nenabled = true\nlead_model = \"haiku\"\n",
        false,
    );
    let tree = requested_review(&mut w);
    let fork = land_on_master(&w, &tree, false);
    let (is_error, text) = w.tool(worker_identity(&w), "review_start", &json!({}));
    assert!(!is_error, "{text}");
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    assert_eq!(
        review.base_sha.as_deref(),
        Some(fork.as_str()),
        "the fork point"
    );
    assert_eq!(
        review.head_sha.as_deref(),
        Some(rev_of(&tree, &["HEAD"]).as_str()),
        "head"
    );
    assert_ne!(review.base_sha, review.head_sha, "a range with content");
}

fn review_range_after_local_master_ran_ahead(remove_origin_ref: bool) -> (String, String, String) {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0\n[leads]\nenabled = true\n\n[reviews]\nenabled = true\nlead_model = \"haiku\"\n",
        false,
    );
    let main = w.dir.path().join("demo");
    let stale = rev_of(&main, &["master"]);
    git(&main, &["update-ref", "refs/remotes/origin/master", &stale]);
    for name in ["ahead-one.txt", "ahead-two.txt"] {
        std::fs::write(main.join(name), name).unwrap();
        git(&main, &["add", name]);
        git(&main, &["commit", "-q", "-m", name]);
    }
    if remove_origin_ref {
        git(&main, &["update-ref", "-d", "refs/remotes/origin/master"]);
    }
    let start = rev_of(&main, &["master"]);
    let tree = w.worktree();
    git(&tree, &["checkout", "-q", "--detach"]);
    git(&tree, &["branch", "-q", "-D", "sand"]);
    git(&tree, &["checkout", "-q", "-b", "sand", &start]);
    let tree = requested_review(&mut w);
    let (is_error, text) = w.tool(worker_identity(&w), "review_start", &json!({}));
    assert!(!is_error, "{text}");
    let review = w.store.open_review(w.task.id).unwrap().unwrap();
    (review.base_sha.unwrap(), start, rev_of(&tree, &["HEAD~1"]))
}

#[test]
fn a_review_covers_only_the_task_s_commits_when_origin_is_stale_or_local_master_ran_ahead() {
    for remove_origin_ref in [false, true] {
        let (base, start, parent) = review_range_after_local_master_ran_ahead(remove_origin_ref);
        assert_eq!(
            base, start,
            "the task's own start, origin ref removed: {remove_origin_ref}"
        );
        assert_eq!(base, parent, "one commit of the task");
    }
}

#[test]
fn a_review_started_after_a_fast_forward_is_refused_as_empty() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0\n[leads]\nenabled = true\n\n[reviews]\nenabled = true\nlead_model = \"haiku\"\n",
        false,
    );
    let tree = requested_review(&mut w);
    land_on_master(&w, &tree, true);
    let (is_error, text) = w.tool(worker_identity(&w), "review_start", &json!({}));
    assert!(is_error && text.contains("review-empty"), "{text}");
}

#[test]
fn the_stop_hook_delivers_a_comment_and_holds_the_stop_until_pr_reply_answers_it() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let id = user_comment(&mut w, "PRRC_1", Some("PRRT_1"));
    w.reported();
    let stop = json!({ "last_assistant_message": "Waiting on the review." });
    let first = w.hook(HookEvent::Stop, &stop);
    assert_eq!(first.exit, 2, "refused");
    let reason = first.stderr.unwrap();
    for part in [
        "stop-pr-comment",
        "Ivan091",
        "PR #5",
        "src/a.rs:9",
        "please rename this",
        &format!("pr_reply {id}"),
        "PRRT_1",
    ] {
        assert!(reason.contains(part), "{part}: {reason}");
    }
    let delivered = tool_events(&w, "pr-comment-delivered");
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].data["via"], "stop");
    assert_eq!(w.store.new_pr_comments(w.task.id).unwrap().len(), 0);
    let second = w.hook(HookEvent::Stop, &stop);
    assert_eq!(second.exit, 2, "delivered is not answered");
    assert!(
        second.stderr.unwrap().contains("not answered"),
        "the hold names the answer"
    );
    assert_eq!(
        tool_events(&w, "pr-comment-delivered").len(),
        1,
        "delivered once"
    );
    let identity = worker_identity(&w);
    let (error, text) = w.tool(
        identity,
        "pr_reply",
        &json!({ "comment_id": id, "body": "Renamed in abc123." }),
    );
    assert!(!error, "{text}");
    let posted = w.prs.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].url, COMMENT_PR);
    assert_eq!(
        posted[0].thread.as_deref(),
        Some("PRRT_1"),
        "a thread comment is answered in its thread"
    );
    assert!(
        posted[0]
            .body
            .ends_with("Renamed in abc123.\n\n<!-- headwork:agent -->"),
        "{:?}",
        posted[0].body
    );
    let answered = w.store.pr_comment(id).unwrap().unwrap();
    assert!(answered.answered_at.is_some());
    assert_eq!(tool_events(&w, "pr-comment-answered").len(), 1);
    let pr_id = answered.pr_id;
    assert!(w.store.comment_is_own(pr_id, &posted[0].id).unwrap());
    let third = w.hook(HookEvent::Stop, &stop);
    assert_eq!(third.exit, 0, "answered: the worker may stop");
}

#[test]
fn a_comment_handed_over_as_stop_context_is_delivered_once() {
    let mut w = world(
        "push_window_secs = 0
stop_presence_secs = 0",
        false,
    );
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    user_comment(&mut w, "PRRC_1", Some("PRRT_1"));
    w.reported();
    let stop = json!({
        "last_assistant_message": "Waiting on the review.",
        "transcript_path": transcript(&w, Some("2.1.357")),
    });
    let first = w.hook(HookEvent::Stop, &stop);
    assert_eq!((first.exit, first.refused), (0, true), "{first:?}");
    assert!(context(&first).contains("please rename this"), "{first:?}");
    assert_eq!(w.store.new_pr_comments(w.task.id).unwrap().len(), 0);
    let second = w.hook(HookEvent::Stop, &stop);
    assert!(context(&second).contains("not answered"), "{second:?}");
    assert_eq!(tool_events(&w, "pr-comment-delivered").len(), 1);
}

#[test]
fn pr_reply_answers_a_conversation_comment_in_the_conversation_and_refuses_what_is_not_the_users() {
    let mut w = world("", false);
    w.start();
    let id = user_comment(&mut w, "IC_1", None);
    let identity = worker_identity(&w);
    let (error, text) = w.tool(
        identity,
        "pr_reply",
        &json!({ "comment_id": id, "body": "Answer." }),
    );
    assert!(!error, "{text}");
    assert_eq!(w.prs.posted()[0].thread, None);
    let identity = worker_identity(&w);
    for (arguments, want) in [
        (
            json!({ "comment_id": 9999, "body": "x" }),
            "no comment 9999",
        ),
        (json!({ "comment_id": id, "body": "  " }), "empty"),
        (json!({ "body": "x" }), "comment_id"),
    ] {
        let (error, text) = w.tool(identity.clone(), "pr_reply", &arguments);
        assert!(error && text.contains(want), "{text}");
    }
    assert_eq!(w.prs.posted().len(), 1, "nothing else was posted");
}

#[test]
fn a_failed_post_on_a_comment_deleted_on_the_host_answers_gone_and_releases_the_stop() {
    let mut w = world("", false);
    w.start();
    let id = user_comment(&mut w, "IC_1", None);
    w.prs.set_posts_down(true);
    w.prs.set_comments(COMMENT_PR, Vec::new());
    let identity = worker_identity(&w);
    let (error, text) = w.tool(
        identity.clone(),
        "pr_reply",
        &json!({ "comment_id": id, "body": "Answer." }),
    );
    assert!(!error, "{text}");
    assert!(
        text.contains("\"gone\"") && text.contains("deleted on GitHub, nothing to answer"),
        "{text}"
    );
    assert_eq!(
        w.store.unanswered_pr_comments(w.task.id).unwrap().len(),
        0,
        "the gone comment holds nothing"
    );
    assert_eq!(tool_events(&w, "pr-comment-gone").len(), 1);
    let (error, text) = w.tool(
        identity,
        "pr_reply",
        &json!({ "comment_id": id, "body": "Again." }),
    );
    assert!(error && text.contains("dismissed (gone)"), "{text}");
}

#[test]
fn a_failed_post_on_a_comment_still_on_the_host_keeps_the_original_error() {
    let mut w = world("", false);
    w.start();
    let id = user_comment(&mut w, "IC_1", None);
    w.prs.set_posts_down(true);
    w.prs.set_comments(
        COMMENT_PR,
        vec![PrComment {
            id: "IC_1".to_owned(),
            database_id: Some(1),
            kind: headwork_core::pr_comments::CommentKind::Issue,
            thread_id: None,
            resolved: false,
            author: "Ivan091".to_owned(),
            body: "please rename this".to_owned(),
            path: None,
            line: None,
            created_at: "2026-12-01T10:00:00Z".to_owned(),
            edited_at: None,
            review_id: None,
        }],
    );
    let identity = worker_identity(&w);
    let (error, text) = w.tool(
        identity,
        "pr_reply",
        &json!({ "comment_id": id, "body": "Answer." }),
    );
    assert!(error && text.contains("post refused"), "{text}");
    assert_eq!(w.store.unanswered_pr_comments(w.task.id).unwrap().len(), 1);
}

#[test]
fn a_failed_post_leaves_the_comment_unanswered() {
    let mut w = world("", false);
    w.start();
    let id = user_comment(&mut w, "IC_1", None);
    w.prs.set_comments_down(true);
    let identity = worker_identity(&w);
    let (error, _) = w.tool(
        identity,
        "pr_reply",
        &json!({ "comment_id": id, "body": "Answer." }),
    );
    assert!(error);
    assert!(
        w.store
            .pr_comment(id)
            .unwrap()
            .unwrap()
            .answered_at
            .is_none()
    );
}

#[test]
fn done_is_refused_while_a_comment_waits_for_its_answer() {
    let mut w = world("", false);
    w.start();
    let id = user_comment(&mut w, "IC_1", None);
    let identity = worker_identity(&w);
    let (error, text) = w.tool(identity.clone(), "done", &json!({ "summary": "done" }));
    assert!(error, "{text}");
    assert!(
        text.contains("pr-comment-unanswered") && text.contains(&format!("pr_reply {id}")),
        "{text}"
    );
    let (error, text) = w.tool(
        identity.clone(),
        "pr_reply",
        &json!({ "comment_id": id, "body": "Answer." }),
    );
    assert!(!error, "{text}");
    let (_, text) = w.tool(identity, "done", &json!({ "summary": "done" }));
    assert!(!text.contains("pr-comment-unanswered"), "{text}");
}

#[test]
fn an_unanswered_comment_turns_merge_auto_into_a_review_ask_until_the_user_answers() {
    let mut w = world("", false);
    w.start();
    w.store
        .set_task_merge(
            w.task.id,
            MergeMode::Auto,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    w.pre("Bash", &json!({ "command": "gh pr merge 5 --squash" }));
    assert!(w.denies().is_empty(), "an auto task merges");
    let id = user_comment(&mut w, "IC_1", None);
    w.pre("Bash", &json!({ "command": "gh pr merge 5 --squash" }));
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "merge-auto-comment".to_owned())]
    );
    let comment = w.store.pr_comment(id).unwrap().unwrap();
    w.store
        .answer_pr_comment(&comment, "IC_reply", None, Actor::Worker)
        .unwrap();
    w.pre("Bash", &json!({ "command": "gh pr merge 5 --squash" }));
    assert_eq!(w.denies().len(), 1, "answered: the merge goes");
}

#[test]
fn a_typed_comment_line_supersedes_no_ask_and_moves_no_state() {
    let mut w = world("", false);
    w.start();
    w.post("PushNotification", &json!({}));
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    assert_eq!(w.state(), TaskState::NeedsUser);
    let line = "headwork: PR #5 comment from Ivan091: please rename this (pr_reply 3)";
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": line }));
    assert_eq!(open_asks(&w), 1, "the typed line answers nothing");
    assert_eq!(w.state(), TaskState::NeedsUser, "and moves nothing");
    let prompt = w
        .events()
        .into_iter()
        .rev()
        .find(|event| event.kind == "prompt")
        .unwrap();
    assert_eq!(prompt.data["notification"], true);
    assert_eq!(prompt.data["pr_comment"], true);
    assert!(
        !w.store.user_prompted_within(&w.session, 600).unwrap(),
        "it is no sign the user is at the pane"
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "headwork PR #5 is what I typed" }),
    );
    assert_eq!(open_asks(&w), 0, "a user's own words still supersede");
    assert_eq!(w.state(), TaskState::Working);
}

fn wait_on(w: &mut World, target: headwork::ops::wait::Target) -> (u8, String) {
    use headwork::ops::wait::{Options, Registration, run};
    let options = Options {
        poll: Some(std::time::Duration::from_millis(5)),
        ..Options::new(target, std::time::Duration::from_millis(60))
    };
    let registration = Registration {
        task: w.task.id,
        session: Some(w.session.clone()),
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(
        &mut w.store,
        &w.prs,
        Path::new("."),
        &options,
        Some(&registration),
        &mut out,
        &mut err,
    )
    .unwrap();
    (code, String::from_utf8(out).unwrap())
}

#[test]
fn a_wait_on_the_pull_request_ends_with_exit_3_and_prints_a_new_comment_once() {
    use headwork::ops::wait::{EXIT_COMMENT, EXIT_TIMEOUT, Target};
    use headwork_core::wait::PrRef;
    let targets = |name: String| {
        [
            Target::PrMerged(PrRef::Url(COMMENT_PR.to_owned())),
            Target::Checks(PrRef::Url(COMMENT_PR.to_owned())),
            Target::PrMerged(PrRef::Number(5)),
            Target::TaskMerged(name),
        ]
    };
    for n in 0..4 {
        let mut w = world("", false);
        w.start();
        w.prs.set(
            "sand",
            PrInfo {
                repo: "Ivan091/demo".to_owned(),
                number: 5,
                url: COMMENT_PR.to_owned(),
                state: PrState::Open,
                created_at: None,
                facts: headwork_core::PrFacts::default(),
            },
        );
        let id = user_comment(&mut w, "IC_1", None);
        let target = targets(w.task.name.to_string()).into_iter().nth(n).unwrap();
        let (code, out) = wait_on(&mut w, target);
        assert_eq!(code, EXIT_COMMENT, "{n}: {out}");
        assert!(
            out.contains("please rename this") && out.contains(&format!("pr_reply {id}")),
            "{n}: {out}"
        );
        assert!(
            w.store
                .pr_comment(id)
                .unwrap()
                .unwrap()
                .delivered_at
                .is_some()
        );
        let (code, _) = wait_on(&mut w, Target::PrMerged(PrRef::Url(COMMENT_PR.to_owned())));
        assert_eq!(code, EXIT_TIMEOUT, "{n}: a delivered comment ends no wait");
        let delivered = tool_events(&w, "pr-comment-delivered");
        assert_eq!(delivered.len(), 1, "{n}");
        assert_eq!(delivered[0].data["via"], "wait");
    }
}

#[test]
fn a_wait_hands_over_only_the_comments_of_the_calling_task() {
    use headwork::ops::wait::{EXIT_COMMENT, Options, Target, run};
    use headwork_core::wait::PrRef;
    let mut w = world("", false);
    w.start();
    w.prs.set(
        "sand",
        PrInfo {
            repo: "Ivan091/demo".to_owned(),
            number: 5,
            url: COMMENT_PR.to_owned(),
            state: PrState::Open,
            created_at: None,
            facts: headwork_core::PrFacts::default(),
        },
    );
    let id = user_comment(&mut w, "IC_1", None);
    let options = Options {
        poll: Some(std::time::Duration::from_millis(5)),
        ..Options::new(
            Target::PrMerged(PrRef::Url(COMMENT_PR.to_owned())),
            std::time::Duration::from_millis(60),
        )
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(
        &mut w.store,
        &w.prs,
        Path::new("."),
        &options,
        None,
        &mut out,
        &mut err,
    )
    .unwrap();
    assert_ne!(code, EXIT_COMMENT, "an unregistered wait takes nothing");
    assert!(
        w.store
            .pr_comment(id)
            .unwrap()
            .unwrap()
            .delivered_at
            .is_none()
    );
    let (code, _) = wait_on(&mut w, Target::TaskMerged("demo-other".to_owned()));
    assert_ne!(code, EXIT_COMMENT, "another task's comments are not ours");
    assert!(
        w.store
            .pr_comment(id)
            .unwrap()
            .unwrap()
            .delivered_at
            .is_none()
    );
}

#[test]
fn a_review_task_gets_no_comments_by_the_stop_hook() {
    let mut w = world_of("", "", false, "review");
    w.start();
    user_comment(&mut w, "IC_1", None);
    w.reported();
    let reply = w.hook(HookEvent::Stop, &json!({ "last_assistant_message": "ok" }));
    assert!(
        !reply.stderr.unwrap_or_default().contains("stop-pr-comment"),
        "no delivery to a review"
    );
    assert_eq!(w.store.new_pr_comments(w.task.id).unwrap().len(), 1);
}

#[test]
fn pr_reply_answers_a_routed_comment_only_for_the_task_it_is_routed_to() {
    let mut w = world("", false);
    w.start();
    let id = user_comment(&mut w, "IC_1", None);
    let brief = w.dir.path().join("second-brief.md");
    std::fs::write(&brief, "# Task\n\nFollow up.\n").unwrap();
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new("silt").unwrap(),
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
        brief: &brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let (second, _) = spawn_shaped(&mut w.store, &env, &request, TaskShape::Plain).unwrap();
    let second_session = w.store.session_of(second.id).unwrap().unwrap().id;
    let rows = w.store.task_pr_comments(w.task.id, None).unwrap();
    w.store
        .route_pr_comments(&rows, second.id, Actor::Tick)
        .unwrap();
    let arguments = json!({ "comment_id": id, "body": "Answer." });
    let (error, text) = w.tool(worker_identity(&w), "pr_reply", &arguments);
    assert!(
        error && text.contains("no comment"),
        "the old task no longer owns it: {text}"
    );
    let (error, text) = w.tool(
        Identity::recorded(second_session, Role::Worker),
        "pr_reply",
        &arguments,
    );
    assert!(!error, "{text}");
    assert_eq!(w.prs.posted().len(), 1, "posted once, for the new task");
}

#[test]
fn a_heavy_bash_line_is_answered_with_updated_input_and_no_permission_decision() {
    let mut w = world("", false);
    w.start();
    w.git = FixedGit::on("sand");
    let input = json!({ "command": "cd crates && cargo test -p it's", "description": "run tests", "timeout": 5000 });
    let reply = w.pre("Bash", &input);
    assert_eq!(reply.exit, 0, "not blocked");
    assert_eq!(reply.stderr, None, "no refusal text");
    let body: Value = serde_json::from_str(&reply.stdout.unwrap()).unwrap();
    assert_eq!(
        body,
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": {
                    "command": "headwork gate run cpu -- bash -c 'cd crates && cargo test -p it'\\''s'",
                    "description": "run tests",
                    "timeout": 5000
                }
            }
        }),
        "the original input with only the command replaced, and no permissionDecision"
    );
    let rewritten: Vec<_> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "heavy-rewritten")
        .collect();
    assert_eq!(rewritten.len(), 1, "one event");
    assert_eq!(rewritten[0].data["old"], "cd crates && cargo test -p it's");
    assert_eq!(
        rewritten[0].data["new"],
        "headwork gate run cpu -- bash -c 'cd crates && cargo test -p it'\\''s'"
    );
    assert_eq!(w.denies(), Vec::<(String, String)>::new(), "not a deny");
    let gated = w.pre(
        "Bash",
        &json!({ "command": "headwork gate run cpu -- cargo test" }),
    );
    assert_eq!(
        gated,
        HookReply::default(),
        "an already gated line is left alone"
    );
    let other = w.pre(
        "Bash",
        &json!({ "command": "cargo test && git push --force origin master" }),
    );
    assert_eq!(
        other.stdout, None,
        "another rule's deny wins over the rewrite"
    );
    assert_eq!(w.denies().len(), 1, "the other rule's deny is logged");
}

fn nested_events(w: &World) -> Vec<Value> {
    w.events()
        .into_iter()
        .filter(|event| event.kind == "nested-session")
        .map(|event| event.data)
        .collect()
}

#[test]
fn a_nested_claude_never_ends_or_changes_its_parents_task() {
    let mut w = world("enforce = true", false);
    w.start();
    assert_eq!(w.state(), TaskState::Working, "started");
    let child = "11111111-2222-4333-8444-555555555555";
    let probe = w.dir.path().join("probe").display().to_string();
    let start = w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": child, "source": "startup", "cwd": probe }),
    );
    assert_eq!(
        start,
        HookReply::default(),
        "no rules injected into the child"
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "session_id": child, "prompt": "hi", "cwd": probe }),
    );
    let stop = w.hook(
        HookEvent::Stop,
        &json!({ "session_id": child, "cwd": probe }),
    );
    assert_eq!(stop, HookReply::default(), "no stop checks for the child");
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": child, "reason": "other", "cwd": probe }),
    );
    assert_eq!(w.state(), TaskState::Working, "the task keeps working");
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Live, "the session stays live");
    let nested = nested_events(&w);
    assert_eq!(nested.len(), 4, "{nested:?}");
    assert_eq!(nested[3]["hook"], "SessionEnd", "{nested:?}");
    assert_eq!(nested[3]["child"], child, "{nested:?}");
    assert_eq!(nested[3]["cwd"], probe, "{nested:?}");
    assert!(
        !w.events().iter().any(|event| event.kind == "session-end"),
        "the child's end is not the session's"
    );
}

#[test]
fn a_nested_claude_still_meets_the_guards() {
    let mut w = world("enforce = true", false);
    w.start();
    w.git = FixedGit::on("master");
    let reply = w.hook(
        HookEvent::PreToolUse,
        &json!({
            "session_id": "11111111-2222-4333-8444-555555555555",
            "tool_name": "Bash",
            "tool_input": { "command": "git push --force" },
            "cwd": w.worktree().display().to_string(),
        }),
    );
    assert_eq!(reply.exit, 2, "the guard denies the nested call");
    assert_eq!(w.state(), TaskState::Working, "the task is untouched");
}

#[test]
fn the_conversation_after_a_clear_counts_as_the_sessions_own() {
    let mut w = world("", false);
    w.start();
    let next = "99999999-2222-4333-8444-555555555555";
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": w.session, "reason": "clear" }),
    );
    let started = w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": next, "source": "clear" }),
    );
    assert!(
        started.stdout.is_some(),
        "rules are injected into the new conversation"
    );
    assert!(nested_events(&w).is_empty(), "nothing nested");
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(session.conversation_id.as_deref(), Some(next), "adopted");
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": next, "reason": "prompt_input_exit" }),
    );
    assert_eq!(
        w.state(),
        TaskState::Interrupted,
        "its end is the session's end"
    );
}

#[test]
fn a_second_conversation_switch_is_adopted_after_resume_and_a_nested_one_is_not() {
    let mut w = world("", false);
    w.start();
    let second = "99999999-2222-4333-8444-555555555555";
    let third = "88888888-2222-4333-8444-555555555555";
    let nested = "77777777-2222-4333-8444-555555555555";
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": w.session, "reason": "clear" }),
    );
    w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": second, "source": "clear" }),
    );
    let intruder = w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": nested, "source": "resume" }),
    );
    assert_eq!(intruder, HookReply::default(), "a nested resume is nested");
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(session.conversation_id.as_deref(), Some(second), "kept");
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": second, "reason": "resume" }),
    );
    w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": third, "source": "resume" }),
    );
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(
        session.conversation_id.as_deref(),
        Some(third),
        "resume switches"
    );
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": third, "reason": "prompt_input_exit" }),
    );
    assert_eq!(
        w.state(),
        TaskState::Interrupted,
        "the third conversation is the session's"
    );
}

#[test]
fn a_start_with_a_foreign_id_that_follows_no_switch_is_not_adopted() {
    let mut w = world("", false);
    w.start();
    let started = w.hook(
        HookEvent::SessionStart,
        &json!({ "session_id": "99999999-2222-4333-8444-555555555555", "source": "clear" }),
    );
    assert_eq!(started, HookReply::default(), "nested");
    assert_eq!(nested_events(&w).len(), 1, "logged");
}

#[test]
fn a_hook_of_the_sessions_own_conversation_heals_a_false_interruption() {
    let mut w = world("", false);
    w.start();
    let child = "11111111-2222-4333-8444-555555555555";
    w.hook(
        HookEvent::SessionEnd,
        &json!({ "session_id": w.session, "reason": "other" }),
    );
    assert_eq!(
        w.state(),
        TaskState::Interrupted,
        "the real end looked like a loss"
    );
    w.hook(HookEvent::Stop, &json!({ "session_id": child }));
    assert_eq!(
        w.state(),
        TaskState::Interrupted,
        "a nested hook heals nothing"
    );
    let session_id = w.session.clone();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "session_id": session_id, "prompt": "go on" }),
    );
    assert_eq!(w.state(), TaskState::Working, "the session lives");
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Live, "live again");
    assert_eq!(
        w.store.task(w.task.id).unwrap().state_before_park,
        None,
        "nothing left to resume"
    );
}

fn started_bash(w: &mut World, id: &str) {
    post_tool(
        w,
        "Bash",
        &json!({ "command": "sleep 99", "run_in_background": true }),
        &json!({ "backgroundTaskId": id }),
    );
}

#[test]
fn a_start_and_its_task_stop_in_one_turn_leave_nothing_running() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "b1");
    post_tool(&mut w, "TaskStop", &json!({ "task_id": "b1" }), &json!({}));
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": STOP_PROSE }),
    );
    assert!(
        w.denies().iter().any(|(_, rule)| rule == "stop-unfinished"),
        "denied: {:?}",
        w.denies()
    );
}

#[test]
fn kill_shell_closes_a_start_like_task_stop() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "b1");
    assert!(w.store.background_live(&w.session).unwrap(), "running");
    post_tool(
        &mut w,
        "KillShell",
        &json!({ "shell_id": "b1" }),
        &json!({}),
    );
    assert!(!w.store.background_live(&w.session).unwrap(), "killed");
}

#[test]
fn one_prompt_with_two_notifications_closes_both_starts() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "b1");
    started_bash(&mut w, "b2");
    let block = |id: &str| {
        format!(
            "<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n</task-notification>"
        )
    };
    let both = json!({ "prompt": format!("{}\n{}", block("b1"), block("b2")) });
    w.hook(HookEvent::UserPromptSubmit, &both);
    assert!(
        !w.store.background_live(&w.session).unwrap(),
        "both closed by one prompt"
    );
}

#[test]
fn a_session_end_closes_the_keyed_starts_of_the_session() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "b1");
    assert!(w.store.background_live(&w.session).unwrap(), "running");
    w.hook(HookEvent::SessionEnd, &json!({ "reason": "clear" }));
    assert!(
        !w.store.background_live(&w.session).unwrap(),
        "a conversation switch ends its background work"
    );
}

#[test]
fn a_shell_of_claude_lets_the_stop_through_and_without_it_the_stop_is_denied() {
    let stop = json!({ "last_assistant_message": STOP_PROSE });
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.slots.set_shell(true);
    w.hook(HookEvent::Stop, &stop);
    assert_eq!(w.denies().len(), 0, "a shell runs: {:?}", w.denies());
    w.slots.set_shell(false);
    w.hook(HookEvent::Stop, &stop);
    assert!(
        w.denies().iter().any(|(_, rule)| rule == "stop-unfinished"),
        "no shell: {:?}",
        w.denies()
    );
}

#[test]
fn the_tick_counts_a_keyed_start_of_an_earlier_turn_as_background_work() {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "b1");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "later" }));
    let facts =
        headwork::ops::waiting::busy_facts(&w.store, w.task.id, &w.session, None, &Vec::new)
            .unwrap();
    assert!(facts.background_work, "still running after a prompt");
    assert!(!facts.shell_running, "not read when work shows");
    post_tool(&mut w, "TaskStop", &json!({ "task_id": "b1" }), &json!({}));
    let facts =
        headwork::ops::waiting::busy_facts(&w.store, w.task.id, &w.session, None, &Vec::new)
            .unwrap();
    assert!(!facts.background_work, "stopped");
}

fn keep_cleared(w: &World) -> Vec<EventRecord> {
    w.events()
        .into_iter()
        .filter(|event| event.kind == headwork_store::EVENT_KEEP_CLEARED)
        .collect()
}

#[test]
fn the_users_close_of_a_clean_standing_session_releases_and_closes_it() {
    let mut w = world("", true);
    w.start();
    w.reported();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let report =
        headwork::ops::standing::release_and_close(&mut w.store, &env, &w.prs, w.task.id, None)
            .unwrap();
    assert!(
        matches!(report.state, TaskState::Closing | TaskState::Closed),
        "closed through the checked path: {report:?}"
    );
    assert!(!w.store.task(w.task.id).unwrap().keep, "keep is cleared");
    let cleared = keep_cleared(&w);
    assert_eq!(cleared.len(), 1, "one keep-cleared event");
    assert_eq!(cleared.first().unwrap().actor, Actor::User, "the user");
    assert_eq!(cleared.first().unwrap().data["via"], "cli", "from the CLI");
    assert!(
        w.transitions()
            .iter()
            .any(|(trigger, _)| trigger == "finish"),
        "the checked finish, not a force-close: {:?}",
        w.transitions()
    );
    assert!(
        !w.transitions()
            .iter()
            .any(|(trigger, _)| trigger == "force-close"),
        "no force-close: {:?}",
        w.transitions()
    );
}

#[test]
fn an_open_pull_request_refuses_the_users_close_but_keep_stays_cleared() {
    let mut w = world("", true);
    w.start();
    w.reported();
    w.prs.set("sand", pr(PrState::Open));
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let refused =
        headwork::ops::standing::release_and_close(&mut w.store, &env, &w.prs, w.task.id, None)
            .unwrap_err();
    let text = format!("{refused:#}");
    assert!(
        text.contains("is released") && text.contains("`done`") && text.contains("still open"),
        "the reply names the release, `done` and the usual reason: {text}"
    );
    assert_eq!(w.state(), TaskState::Working, "the task keeps working");
    assert!(!w.store.task(w.task.id).unwrap().keep, "keep stays cleared");
    assert!(
        w.events().iter().any(|event| event.kind == "close-refused"),
        "the refusal is logged"
    );
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::User,
    };
    let report = headwork::ops::close::close(&mut w.store, &env, w.task.id, None).unwrap();
    assert!(
        matches!(report.state, TaskState::Closing | TaskState::Closed),
        "the second close closes it, as the reply promised: {report:?}"
    );
}

#[test]
fn a_worker_never_releases_or_closes_its_own_standing_session() {
    let mut w = world("", true);
    w.start();
    w.reported();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    let refused = headwork::ops::close::begin_own_close(&mut w.store, &env, &w.prs, w.task.id);
    assert!(
        refused.is_err_and(|error| error.to_string().contains("released by the user")),
        "a worker's own close is refused"
    );
    assert_eq!(w.state(), TaskState::Working, "untouched");
    assert!(
        w.events()
            .iter()
            .any(|event| event.kind == "close-refused" && event.actor == Actor::Worker),
        "the refused close is logged"
    );
    for actor in [Actor::Worker, Actor::Hook, Actor::Tick] {
        let refused =
            headwork::ops::standing::release(&mut w.store, actor, w.task.id, ReleaseVia::Cli);
        assert!(
            refused.is_err_and(|error| error.to_string().contains("released by the user")),
            "{actor} cannot release"
        );
    }
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    let refused =
        headwork::ops::standing::release_and_close(&mut w.store, &env, &w.prs, w.task.id, None);
    assert!(refused.is_err(), "a worker's release-and-close is refused");
    assert!(w.store.task(w.task.id).unwrap().keep, "still standing");
    assert!(keep_cleared(&w).is_empty(), "nothing cleared");
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "done", &json!({ "summary": "built" }));
    assert!(
        is_error && text.contains("released by the user"),
        "done is refused too: {text}"
    );
}

fn keep_set(w: &World) -> Vec<EventRecord> {
    w.events()
        .into_iter()
        .filter(|event| event.kind == headwork_store::EVENT_KEEP_SET)
        .collect()
}

#[test]
fn the_users_typed_keep_makes_a_live_task_standing_and_release_clears_it_again() {
    let mut w = world("", false);
    w.start();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "Keep!" })));
    assert!(
        text.contains("the user made this task a standing session")
            && text.contains("## Standing session"),
        "the reply carries the section: {text}"
    );
    assert!(w.store.task(w.task.id).unwrap().keep, "keep is set");
    let set = keep_set(&w);
    assert_eq!(set.len(), 1, "one keep-set event");
    assert_eq!(set.first().unwrap().data["via"], "tab", "from the tab");
    assert_eq!(set.first().unwrap().actor, Actor::User, "the user's words");
    let next = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" })));
    assert!(
        next.contains("## Standing session") && !next.contains(CLOSING_HEADING),
        "the next prompt renders the standing rules: {next}"
    );
    let again = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "keep" })));
    assert!(
        again.contains("already a standing session"),
        "a second keep changes nothing: {again}"
    );
    assert_eq!(keep_set(&w).len(), 1, "still one event");
    let released = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "release" })));
    assert!(
        released.contains("the user released this standing session"),
        "{released}"
    );
    assert!(!w.store.task(w.task.id).unwrap().keep, "release clears it");
    assert_eq!(keep_cleared(&w).len(), 1, "one keep-cleared event");
}

#[test]
fn a_typed_keep_on_a_silent_or_dropped_task_changes_nothing() {
    let mut w = world("", false);
    w.start();
    w.store
        .set_task_close(
            w.task.id,
            CloseMode::Silent,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "keep" })));
    assert!(text.contains("closes `silent`"), "{text}");
    assert!(!w.store.task(w.task.id).unwrap().keep, "not standing");
    assert!(keep_set(&w).is_empty(), "nothing logged");
}

#[test]
fn a_worker_cannot_set_keep_on_itself() {
    let mut w = world("", false);
    w.start();
    for actor in [Actor::Worker, Actor::Hook, Actor::Tick] {
        let error = headwork::ops::standing::keep(
            &mut w.store,
            actor,
            w.task.id,
            headwork::ops::standing::KeepVia::Cli,
            0,
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("keep-not-user"),
            "{actor}: {error:#}"
        );
    }
    assert!(!w.store.task(w.task.id).unwrap().keep, "still not standing");
    assert!(keep_set(&w).is_empty(), "nothing logged");
}

#[test]
fn the_users_typed_release_clears_keep_and_hands_back_closing_yourself() {
    let mut w = world("", true);
    w.start();
    let text = context(&w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "Release." }),
    ));
    assert!(
        text.contains("the user released this standing session") && text.contains(CLOSING_HEADING),
        "the reply carries the section: {text}"
    );
    assert!(
        text.contains("close demo-sand"),
        "the section's command is filled: {text}"
    );
    assert!(!w.store.task(w.task.id).unwrap().keep, "keep is cleared");
    let cleared = keep_cleared(&w);
    assert_eq!(cleared.len(), 1, "one keep-cleared event");
    assert_eq!(cleared.first().unwrap().data["via"], "tab", "from the tab");
    assert_eq!(
        cleared.first().unwrap().actor,
        Actor::User,
        "the user's words"
    );
    let next = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" })));
    assert!(
        next.contains(CLOSING_HEADING) && !next.contains("## Standing session"),
        "the next prompt renders the plain worker rules: {next}"
    );
    let again = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "release" })));
    assert!(
        again.contains("no standing session"),
        "a second release changes nothing: {again}"
    );
    assert_eq!(keep_cleared(&w).len(), 1, "still one event");
}

#[test]
fn a_standing_lead_refuses_its_own_close_even_with_the_users_go() {
    let mut w = world(LEADS, true);
    w.start();
    w.reported();
    give_close_go(&mut w, "Close it (Recommended)");
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    let refused = headwork::ops::close::begin_own_close(&mut w.store, &env, &w.prs, w.task.id);
    assert!(
        refused.is_err_and(|error| error.to_string().contains("released by the user")),
        "a standing lead's own close is refused"
    );
    assert_eq!(w.state(), TaskState::Working, "untouched");
    assert!(w.store.task(w.task.id).unwrap().keep, "still standing");
}

#[test]
fn a_typed_release_wins_over_a_rules_change_in_the_same_prompt() {
    let mut w = world("", true);
    w.start();
    let rules = w.home.root().join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("global.md"), "Global rule PAPAYA.\n").unwrap();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "release" })));
    assert!(
        text.contains("the user released this standing session")
            && !text.contains("## Standing session"),
        "no standing-session rules beside the release: {text}"
    );
    let next = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" })));
    assert!(
        next.contains("PAPAYA")
            && next.contains(CLOSING_HEADING)
            && !next.contains("## Standing session"),
        "the next prompt carries the changed plain rules: {next}"
    );
}

#[test]
fn a_typed_release_hands_a_standing_lead_its_closing_section() {
    let mut w = world(LEADS, true);
    w.start();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "release" })));
    assert!(
        text.contains(CLOSING_HEADING) && text.contains("close demo-sand"),
        "{text}"
    );
    assert!(!w.store.task(w.task.id).unwrap().keep, "released");
}

fn close_as(w: &mut World, actor: Actor, force: bool) -> headwork::ops::actions::WriteAnswer {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor,
    };
    let action = WriteAction::Action(Action::Close {
        task: w.task.id.0,
        force,
    });
    headwork::ops::actions::run(&mut w.store, &env, &w.prs, &action)
}

#[test]
fn task_close_by_the_console_or_the_desk_releases_and_closes_a_clean_standing_session() {
    for (actor, via) in [(Actor::Console, "console"), (Actor::Desk, "desk")] {
        let mut w = world("", true);
        w.start();
        w.reported();
        let answer = close_as(&mut w, actor, false);
        assert_eq!(answer.status, 200, "{actor}: {}", answer.body);
        assert!(
            matches!(w.state(), TaskState::Closing | TaskState::Closed),
            "{actor}: {:?}",
            w.state()
        );
        let cleared = keep_cleared(&w);
        assert_eq!(cleared.len(), 1, "{actor}");
        assert_eq!(cleared.first().unwrap().actor, actor, "{actor}");
        assert_eq!(cleared.first().unwrap().data["via"], via, "{actor}");
    }
}

#[test]
fn a_forced_task_close_leaves_a_standing_session_standing() {
    let mut w = world("", true);
    w.start();
    let answer = close_as(&mut w, Actor::Console, true);
    assert_eq!(answer.status, 409, "{}", answer.body);
    assert!(w.store.task(w.task.id).unwrap().keep, "keep stays set");
    assert!(keep_cleared(&w).is_empty(), "no release");
    assert_eq!(w.state(), TaskState::Working, "untouched");
}

#[test]
fn a_typed_release_in_a_session_without_a_task_changes_nothing() {
    let mut w = world("", true);
    w.start();
    w.store
        .record_session(
            &NewSession {
                id: "console-1".to_owned(),
                task_id: None,
                role: Role::Console,
                rc_name: "console".to_owned(),
                host: "wmux".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    "console-1".clone_into(&mut w.session);
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "release" })));
    assert!(!text.contains("released"), "{text}");
    assert!(
        w.store.task(w.task.id).unwrap().keep,
        "the task stays standing"
    );
    assert!(keep_cleared(&w).is_empty(), "nothing cleared");
}

#[test]
fn a_typed_release_in_a_dropped_task_changes_nothing() {
    let mut w = world("", true);
    w.start();
    w.store.drop_task(w.task.id, Actor::User).unwrap();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "release" })));
    assert!(
        text.contains("this task is dropped; nothing changed"),
        "{text}"
    );
    assert!(w.store.task(w.task.id).unwrap().keep, "keep untouched");
    assert!(keep_cleared(&w).is_empty(), "nothing cleared");
}

#[test]
fn a_typed_release_fills_the_closing_command_when_the_task_has_no_worktree() {
    let mut w = world("", true);
    w.start();
    let removed = rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute("DELETE FROM worktrees WHERE task_id = ?1", [w.task.id.0])
        .unwrap();
    assert!(removed > 0, "the worktree row is gone");
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "release" })));
    assert!(
        text.contains(CLOSING_HEADING)
            && text.contains("close demo-sand")
            && !text.contains("{close}"),
        "{text}"
    );
    assert!(!w.store.task(w.task.id).unwrap().keep, "released");
}

#[test]
fn await_input_lets_the_stop_pass_until_the_next_typed_prompt() {
    let mut w = world("", false);
    w.start();
    let stop = json!({ "last_assistant_message": "Send me the next chunk." });
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity,
        "await_input",
        &json!({ "prompt": "Dictate the next chunk" }),
    );
    assert!(!is_error, "{text}");
    assert!(
        text.contains("end the turn"),
        "tells the worker to end the turn: {text}"
    );
    assert_eq!(w.state(), TaskState::NeedsUser, "waiting on the user");
    w.hook(HookEvent::Stop, &stop);
    assert!(w.denies().is_empty(), "the stop passes: {:?}", w.denies());
    assert_eq!(open_asks(&w), 1, "one open ask");
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "here is my text" }),
    );
    assert_eq!(open_asks(&w), 0, "the typed prompt closes it");
    assert_eq!(w.state(), TaskState::Working, "back to work");
    w.hook(HookEvent::Stop, &stop);
    assert!(
        w.denies().iter().any(|(_, rule)| rule == "stop-unfinished"),
        "a bare stop is refused again"
    );
}

#[test]
fn await_input_refuses_an_empty_prompt() {
    let mut w = world("", false);
    w.start();
    let identity = worker_identity(&w);
    let (is_error, _) = w.tool(identity, "await_input", &json!({ "prompt": "  " }));
    assert!(is_error, "refused");
    assert_eq!(w.state(), TaskState::Working, "nothing opened");
}

#[test]
fn await_input_notifies_blocks_the_pane_and_a_second_call_replaces_the_first() {
    let mut w = world("", false);
    w.start();
    let surface = w
        .store
        .session_of(w.task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity.clone(),
        "await_input",
        &json!({ "prompt": "First" }),
    );
    assert!(!is_error, "{text}");
    let calls = w.host.calls();
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("notify ") && call.ends_with(": First")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with(&format!("blocked {surface} First"))),
        "{calls:?}"
    );
    let (is_error, text) = w.tool(identity, "await_input", &json!({ "prompt": "Second" }));
    assert!(!is_error, "{text}");
    assert_eq!(open_asks(&w), 1, "the second replaces the first");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "text" }));
    assert!(
        w.host.calls().contains(&format!("unblocked {surface}")),
        "typing clears the blocked state: {:?}",
        w.host.calls()
    );
}

#[test]
fn a_failed_notify_of_await_input_is_logged_and_the_ask_stays_open() {
    let mut w = world("", false);
    w.start();
    w.host.fail_notify();
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "await_input", &json!({ "prompt": "Dictate" }));
    assert!(!is_error, "{text}");
    assert_eq!(open_asks(&w), 1, "still open");
    assert!(
        w.events()
            .iter()
            .any(|event| event.kind == "note" && event.data.get("notify").is_some()),
        "the failure is logged"
    );
}

#[test]
fn a_reviewer_part_stores_its_report_on_the_item_of_the_task_it_reviews() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let lead = w.task.clone();
    let id = w
        .store
        .add_backlog_item_shaped(
            &BacklogDraft::from_line("demo", "Reviewed work"),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape::default(),
        )
        .unwrap()
        .id;
    let start = BacklogMove {
        link: Some(lead.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(id, &start).unwrap();
    let report = |title: &str, body: &str| json!({ "kind": "report", "title": title, "body": body, "id": id });
    let plan = |body: &str| json!({ "kind": "plan", "title": "Plan", "body": body, "path": "S:/elsewhere/plan.md", "id": id });
    for arguments in [report("Review report", "worker"), plan("worker")] {
        let identity = worker_identity(&w);
        let (is_error, text) = w.tool(identity, "item_output_add", &arguments);
        assert!(!is_error, "{text}");
    }
    for arguments in [
        report("Review report", "first"),
        report("Review report", "clean"),
        plan("reviewer"),
    ] {
        let identity = reviewer(&w, &part);
        let (is_error, text) = w.tool(identity, "item_output_add", &arguments);
        assert!(!is_error, "{text}");
    }
    let bodies = |w: &World| {
        let mut bodies: Vec<String> = w
            .store
            .item_outputs(id)
            .unwrap()
            .current
            .into_iter()
            .map(|output| output.body)
            .collect();
        bodies.sort();
        bodies
    };
    assert_eq!(
        bodies(&w),
        ["clean", "reviewer", "worker", "worker"],
        "a reviewer replaces only what it wrote"
    );
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(
        identity,
        "item_output_add",
        &report("Review report", "again"),
    );
    assert!(!is_error, "{text}");
    assert_eq!(
        bodies(&w),
        ["again", "clean", "reviewer", "worker"],
        "the worker replaces its own, not the newer one of the reviewer"
    );
    let identity = reviewer(&w, &part);
    let (is_error, text) = w.tool(
        identity,
        "item_output_add",
        &json!({ "kind": "note", "title": "No id", "body": "defaulted" }),
    );
    assert!(!is_error, "{text}");
    assert!(
        bodies(&w).contains(&"defaulted".to_owned()),
        "without `id` a reviewer's output goes to the reviewed item"
    );
    let identity = reviewer(&w, &part);
    let (is_error, text) = w.tool(
        identity,
        "item_output_add",
        &json!({ "id": id + 100, "kind": "note", "title": "N", "body": "x" }),
    );
    assert!(
        is_error && text.contains(&format!("you may add to #{id}")),
        "{text}"
    );
    w.session = w.store.session_of(part.id).unwrap().unwrap().id;
    w.task = part;
    w.start();
    assert_output_add_guarded(&mut w, id, id + 100);
}

/// `backlog output add` on `allowed` passes the guard and on `denied` is logged by `worker-backlog-cli`.
fn assert_output_add_guarded(w: &mut World, allowed: i64, denied: i64) {
    let command = |item: i64| json!({ "command": format!("headwork backlog output add {item} --kind note --title t --body x") });
    let refusals = |w: &World| {
        denied_rules(w)
            .into_iter()
            .filter(|rule| rule == "worker-backlog-cli")
            .count()
    };
    w.pre("Bash", &command(allowed));
    assert_eq!(refusals(w), 0, "#{allowed} is one of the task's items");
    w.pre("Bash", &command(denied));
    assert_eq!(refusals(w), 1, "#{denied} is not");
}

#[test]
fn an_epic_explorer_may_add_an_output_to_a_child_through_the_cli_and_to_no_other_item() {
    let mut w = world_of("", "", false, "explore");
    w.start();
    let epic = epic_item(
        &mut w,
        "Epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = epic_item(
        &mut w,
        "Child",
        &ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    let other = epic_item(&mut w, "Other", &ItemShape::default());
    let start = BacklogMove {
        link: Some(w.task.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(epic, &start).unwrap();
    assert_output_add_guarded(&mut w, child, other);
}

#[test]
fn a_command_that_reads_ticket_tables_from_the_database_is_counted() {
    let mut w = world("", false);
    w.start();
    w.pre(
        "Bash",
        &json!({ "command": "sqlite3 state.db 'select * from item_outputs'" }),
    );
    w.pre("Bash", &json!({ "command": "git status" }));
    let counts = w
        .store
        .tool_counts("2000-01-01T00:00:00Z", None, 20_000)
        .unwrap();
    assert_eq!(counts.db_reads, 1);
}

fn scope_prompt(setup: impl FnOnce(&mut World)) -> String {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    setup(&mut w);
    let me = reviewer(&w, &part);
    let (is_error, text) = w.tool(me, "review_next", &json!({}));
    assert!(!is_error, "{text}");
    let next = json_of(&text);
    let nodes = next["nodes"].as_array().unwrap();
    for node in nodes
        .iter()
        .filter(|node| node["node"] != "challenge-scope")
    {
        assert!(
            !node["prompt"].as_str().unwrap().contains("## The ticket\n"),
            "{node}"
        );
    }
    let scope = nodes
        .iter()
        .find(|node| node["node"] == "challenge-scope")
        .unwrap();
    assert_eq!(scope["model"], "sonnet", "{scope}");
    scope["prompt"].as_str().unwrap().to_owned()
}

fn linked_item(w: &mut World, brief: Option<&str>) -> i64 {
    use headwork_core::backlog::{BacklogActor, MoveVia, Target};
    use headwork_store::BacklogMove;

    let shape = ItemShape {
        plan: headwork_store::ItemPlan {
            brief: brief.map(str::to_owned),
            ..headwork_store::ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let item = w
        .store
        .add_backlog_item_shaped(
            &digest_backlog_item("Item text"),
            Actor::User,
            BacklogActor::User,
            None,
            &shape,
        )
        .unwrap()
        .id;
    let start = BacklogMove {
        link: Some(w.task.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(item, &start).unwrap();
    item
}

#[test]
fn the_scope_reviewer_reads_the_stored_brief_and_the_recorded_decisions() {
    use headwork_core::backlog::OutputKind;

    let prompt = scope_prompt(|w| {
        let item = linked_item(w, Some("Stored brief"));
        for (kind, title, body) in [
            (OutputKind::Decision, "One", "Drop the export"),
            (OutputKind::Report, "Findings", "Report-only text"),
            (OutputKind::Decision, "Two", "Keep the flag"),
        ] {
            w.store
                .add_output(
                    &headwork_store::NewOutput {
                        item_id: item,
                        task_id: Some(w.task.id.0),
                        kind,
                        title,
                        body,
                        url: None,
                        path: None,
                        meta: None,
                        created_by: "worker",
                    },
                    Actor::Hook,
                )
                .unwrap();
        }
    });
    assert!(
        prompt.contains("<ticket>\nStored brief\n</ticket>"),
        "{prompt}"
    );
    assert!(
        prompt.contains(
            "<decision>\nDrop the export\n</decision>\n\n<decision>\nKeep the flag\n</decision>"
        ),
        "{prompt}"
    );
    assert!(!prompt.contains("Report-only text"), "{prompt}");
    assert!(!prompt.contains("Item text"), "{prompt}");
    assert!(!prompt.contains("Do the thing."), "{prompt}");
}

#[test]
fn the_verifier_of_scope_findings_reads_the_ticket() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 2);
    linked_item(&mut w, Some("Stored brief"));
    let me = reviewer(&w, &part);
    let (is_error, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert!(!is_error, "{text}");
    for node in json_of(&text)["nodes"].as_array().unwrap() {
        let args = node_done(node["node"].as_str().unwrap(), &json!({ "findings": [] }));
        let (is_error, text) = w.tool(me.clone(), "review_node_done", &args);
        assert!(!is_error, "{text}");
    }
    let (_, text) = w.tool(me.clone(), "review_next", &json!({}));
    assert_eq!(
        json_of(&text)["nodes"][0]["node"],
        "challenge-scope",
        "{text}"
    );
    let args = node_done(
        "challenge-scope",
        &json!({ "findings": [finding("not asked for")] }),
    );
    let (is_error, text) = w.tool(me.clone(), "review_node_done", &args);
    assert!(!is_error, "{text}");
    let (_, text) = w.tool(me, "review_next", &json!({}));
    let next = json_of(&text);
    assert_eq!(next["nodes"][0]["node"], "verify", "{text}");
    let prompt = next["nodes"][0]["prompt"].as_str().unwrap();
    assert!(prompt.contains("not asked for"), "{prompt}");
    assert!(
        prompt.contains("## The ticket\n") && prompt.contains("<ticket>\nStored brief\n</ticket>"),
        "{prompt}"
    );
}

#[test]
fn the_scope_reviewer_falls_back_to_the_item_text() {
    let prompt = scope_prompt(|w| {
        linked_item(w, None);
    });
    assert!(prompt.contains("Item text"), "{prompt}");
    assert!(!prompt.contains("Do the thing."), "{prompt}");
}

#[test]
fn the_scope_reviewer_falls_back_to_the_task_brief() {
    let prompt = scope_prompt(|_| {});
    assert!(prompt.contains("Do the thing."), "{prompt}");
}

#[test]
fn a_review_with_no_ticket_text_says_so() {
    let prompt = scope_prompt(|w| {
        std::fs::remove_file(&w.store.task(w.task.id).unwrap().brief_path).unwrap();
    });
    assert!(
        prompt.contains("No ticket text is stored for this change"),
        "{prompt}"
    );
}

fn transcript(w: &World, version: Option<&str>) -> String {
    let path = w.dir.path().join("transcript.jsonl");
    let line = version.map_or_else(
        || json!({ "type": "mode" }),
        |version| json!({ "type": "user", "version": version }),
    );
    std::fs::write(
        &path,
        format!("{line}\n{}\n", json!({ "type": "last-prompt" })),
    )
    .unwrap();
    path.display().to_string()
}

fn stop_on(version: Option<&str>) -> (World, HookReply) {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let input = json!({
        "last_assistant_message": STOP_PROSE,
        "transcript_path": transcript(&w, version),
    });
    let reply = w.hook(HookEvent::Stop, &input);
    (w, reply)
}

#[test]
fn a_refused_stop_is_context_on_a_new_enough_claude_code() {
    for version in ["2.1.163", "2.1.357", "2.2.0", "3.0.0"] {
        let (w, reply) = stop_on(Some(version));
        assert_eq!(
            (reply.exit, reply.refused),
            (0, true),
            "{version}: {reply:?}"
        );
        assert_eq!(reply.stderr, None, "{version}");
        assert!(
            context(&reply).starts_with("headwork rule stop-unfinished: "),
            "{reply:?}"
        );
        assert!(
            reply.stdout.unwrap().contains(r#""hookEventName":"Stop""#),
            "{version}"
        );
        assert_eq!(w.denies().len(), 1, "{version}: logged");
        assert!(
            w.events().iter().all(|event| event.kind != "stop"),
            "{version}: the turn goes on"
        );
    }
}

#[test]
fn a_refused_stop_exits_two_on_an_old_or_unknown_claude_code() {
    for version in [Some("2.1.162"), Some("2.0.999"), Some("new"), None] {
        let (_, reply) = stop_on(version);
        assert_eq!(
            (reply.exit, reply.stdout.as_deref()),
            (2, None),
            "{version:?}: {reply:?}"
        );
        assert!(
            reply.stderr.unwrap().contains("stop-unfinished"),
            "{version:?}"
        );
    }
}

#[test]
fn three_context_refusals_in_a_row_still_let_the_stop_pass() {
    let (mut w, first) = stop_on(Some("2.1.357"));
    let input = json!({
        "last_assistant_message": STOP_PROSE,
        "transcript_path": transcript(&w, Some("2.1.357")),
    });
    let second = w.hook(HookEvent::Stop, &input);
    let third = w.hook(HookEvent::Stop, &input);
    assert!(
        first.refused && second.refused && third.refused,
        "three refusals"
    );
    assert_eq!(
        w.hook(HookEvent::Stop, &input),
        HookReply::default(),
        "let go"
    );
}

fn stop_is_refused(w: &mut World) -> bool {
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": STOP_PROSE }),
    )
    .refused
}

fn finished(w: &mut World, id: &str) {
    let notification = format!(
        "<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n</task-notification>"
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": notification }),
    );
}

fn worker_with_a_finished_subagent() -> World {
    let mut w = world(NO_PRESENCE, false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    post_tool(
        &mut w,
        "Agent",
        &json!({ "run_in_background": true }),
        &json!({ "agentId": "a1b2c3" }),
    );
    finished(&mut w, "a1b2c3");
    w
}

#[test]
fn a_resumed_subagent_counts_as_running_until_its_notification() {
    let by_id = (
        json!({ "to": "a1b2c3", "summary": "more" }),
        json!({ "success": true }),
    );
    let by_name = (
        json!({ "to": "scout", "summary": "more" }),
        json!({ "success": true, "resumedAgentId": "a1b2c3" }),
    );
    for (input, response) in [by_id, by_name] {
        let mut w = worker_with_a_finished_subagent();
        post_tool(&mut w, "SendMessage", &input, &response);
        assert!(!stop_is_refused(&mut w), "{input}: running");
        let sent = w
            .events()
            .into_iter()
            .find(|event| event.data["tool"] == "SendMessage")
            .unwrap();
        assert_eq!(sent.data["to"], input["to"], "the event keeps it");
        assert_eq!(sent.data["summary"], "more", "the event keeps it");
        finished(&mut w, "a1b2c3");
        assert!(stop_is_refused(&mut w), "{input}: ended");
    }
}

#[test]
fn a_message_that_resumes_no_own_subagent_does_not_count() {
    let cases = [
        (json!({ "to": "reviewer" }), json!({ "success": true })),
        (json!({ "to": "a1b2c3" }), json!({ "success": false })),
        (
            json!({ "to": "other" }),
            json!({ "success": true, "resumedAgentId": "ffff" }),
        ),
    ];
    for (input, response) in cases {
        let mut w = worker_with_a_finished_subagent();
        post_tool(&mut w, "SendMessage", &input, &response);
        assert!(stop_is_refused(&mut w), "{input} {response}");
    }
}

#[test]
fn a_typed_keep_on_a_review_task_changes_nothing() {
    let mut w = world_of("", "", false, "review");
    w.start();
    w.store
        .set_task_close(
            w.task.id,
            CloseMode::Confirm,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "keep" })));
    assert!(text.contains("review task"), "{text}");
    assert!(!w.store.task(w.task.id).unwrap().keep, "not standing");
}

#[test]
fn a_typed_silent_on_a_standing_session_changes_nothing() {
    let mut w = world(LEADS, true);
    w.start();
    let before = w.store.task(w.task.id).unwrap().close;
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "silent" })));
    assert!(text.contains("never closes silently"), "{text}");
    assert_eq!(w.store.task(w.task.id).unwrap().close, before);
}

#[test]
fn a_typed_keep_over_stale_rules_does_not_bring_back_closing_yourself() {
    let mut w = world("", false);
    w.start();
    let session = w.store.hook_session(&w.session).unwrap().unwrap();
    w.store
        .set_rules_seen(&session.id, session.task_id, &injection(0))
        .unwrap();
    let text = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "keep" })));
    assert!(
        text.contains("## Standing session") && !text.contains(CLOSING_HEADING),
        "{text}"
    );
    let next = context(&w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go on" })));
    assert!(
        next.contains("## Standing session") && !next.contains(CLOSING_HEADING),
        "{next}"
    );
}

#[test]
fn the_first_tool_call_of_a_stalled_session_is_logged_once_and_ends_its_stall() {
    let mut w = world("", false);
    w.start();
    w.pre("Edit", &json!({ "file_path": "a.rs" }));
    let logged = |w: &World| {
        w.events()
            .into_iter()
            .filter(|event| event.kind == "tool-pre")
            .count()
    };
    assert_eq!(logged(&w), 0, "no stall on record");
    let session = w
        .store
        .session_of(w.task.id)
        .unwrap()
        .map(|session| session.id)
        .unwrap();
    let last_move = w.store.last_move(&session).unwrap();
    w.store
        .raise_finding(
            &headwork_store::stuck_key(&session),
            headwork_core::FindingId::Stuck,
            Some(w.task.id),
            &json!({
                "word": "nothing-pending", "cause": "c", "next_action": "n",
                "stall": { "since_s": 1, "last_move": last_move }
            }),
            Actor::Tick,
        )
        .unwrap();
    w.hook(
        HookEvent::UserPromptSubmit,
        &json!({ "prompt": "headwork: you stopped with nothing running and no ask open: carry on." }),
    );
    assert!(
        w.store.stall_unmoved(&session).unwrap(),
        "headwork's own line is no move"
    );
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON events WHEN NEW.type = 'tool-pre'
         BEGIN SELECT RAISE(ABORT, 'refused'); END",
    )
    .unwrap();
    w.pre("Edit", &json!({ "file_path": "a.rs" }));
    assert_eq!(logged(&w), 0, "a record that fails does not fail the hook");
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    w.pre("Edit", &json!({ "file_path": "a.rs" }));
    assert_eq!(logged(&w), 1, "the first tool call");
    assert!(!w.store.stall_unmoved(&session).unwrap(), "it moved");
    w.pre("Edit", &json!({ "file_path": "b.rs" }));
    assert_eq!(logged(&w), 1, "once");
}

fn shown(w: &World) -> Vec<(SidebarStatus, String)> {
    w.host
        .shown_states()
        .into_iter()
        .map(|(_, state)| (state.status, state.message))
        .collect()
}

fn sidebar_world() -> World {
    let mut w = world("", false);
    w.config.machine.zellij_sidebar = true;
    w.start();
    w
}

#[test]
fn hooks_send_the_sidebar_each_change_of_the_session() {
    let mut w = sidebar_world();
    assert_eq!(shown(&w), [], "a session start sends nothing");
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.post("PushNotification", &json!({}));
    w.pre(
        "AskUserQuestion",
        &ask_input(&["Ship it (Recommended)", "Drop it"], "Ship"),
    );
    w.post(
        "AskUserQuestion",
        &json!({ "answers": { "Ship?": "Ship it (Recommended)" } }),
    );
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "await_input", &json!({ "prompt": "Dictate" }));
    assert!(!is_error, "{text}");
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Send it." }),
    );
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "here" }));
    w.hook(HookEvent::SessionEnd, &json!({ "reason": "other" }));
    let expected = [
        (SidebarStatus::Running, ""),
        (SidebarStatus::Pending, "Ship?"),
        (SidebarStatus::Running, ""),
        (SidebarStatus::Pending, "Dictate"),
        (SidebarStatus::Pending, "Dictate"),
        (SidebarStatus::Running, ""),
        (SidebarStatus::Idle, ""),
    ]
    .map(|(status, message)| (status, message.to_owned()));
    assert_eq!(shown(&w), expected);
    let (surface, state) = w.host.shown_states().remove(0);
    let row = w.store.session_of(w.task.id).unwrap().unwrap();
    assert_eq!(Some(surface.as_str()), row.host_surface.as_deref());
    assert_eq!(
        (state.task.as_str(), state.project.as_str()),
        ("demo \u{b7} building", "demo")
    );
}

#[test]
fn a_turn_that_ended_shows_done() {
    let mut w = sidebar_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.reported();
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Done." }),
    );
    assert_eq!(
        shown(&w).last(),
        Some(&(SidebarStatus::Done, String::new()))
    );
}

fn waiting(tasks: &[(&str, &str)]) -> SidebarStatus {
    SidebarStatus::Waiting(
        tasks
            .iter()
            .map(|(id, label)| SidebarTask {
                id: (*id).to_owned(),
                label: (*label).to_owned(),
            })
            .collect(),
    )
}

fn end_turn(w: &mut World) {
    w.reported();
    w.hook(
        HookEvent::Stop,
        &json!({ "last_assistant_message": "Waiting for it." }),
    );
}

fn statuses(w: &World) -> Vec<SidebarStatus> {
    shown(w).into_iter().map(|(status, _)| status).collect()
}

fn resend(w: &World) {
    headwork::ops::sidebar::resend(&w.store, &w.config, &w.host, w.home.root()).unwrap();
}

fn training_job(w: &mut World) -> i64 {
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &headwork_store::NewJob {
                task_id: Some(w.task.id),
                session_id: None,
                project: "demo",
                label: "training",
                park_policy: headwork_core::config::ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap()
}

fn end_job(w: &mut World, job: i64) {
    w.store
        .set_job_state(job, headwork_core::JobMove::Done, None, Actor::Tick)
        .unwrap();
}

#[test]
fn an_open_turn_and_a_waiting_ask_come_before_waiting_work() {
    let mut w = sidebar_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "b1");
    training_job(&mut w);
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "on" }));
    assert_eq!(statuses(&w).last(), Some(&SidebarStatus::Running));
    let identity = worker_identity(&w);
    let (is_error, text) = w.tool(identity, "await_input", &json!({ "prompt": "Dictate" }));
    assert!(!is_error, "{text}");
    end_turn(&mut w);
    assert_eq!(
        shown(&w).last(),
        Some(&(SidebarStatus::Pending, "Dictate".to_owned()))
    );
}

#[test]
fn work_that_ends_while_other_work_runs_is_dropped_with_an_idle_state_first() {
    let mut w = sidebar_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "b1");
    let job = training_job(&mut w);
    end_turn(&mut w);
    let sent = statuses(&w).len();
    end_job(&mut w, job);
    resend(&w);
    assert_eq!(
        statuses(&w).split_off(sent),
        [
            SidebarStatus::Idle,
            waiting(&[("b1", "background command")])
        ]
    );
}

#[test]
fn a_failed_pipe_leaves_the_ended_work_for_the_next_tick() {
    for failing in ["idle", "done"] {
        let mut w = sidebar_world();
        w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
        let job = training_job(&mut w);
        end_turn(&mut w);
        end_job(&mut w, job);
        w.host.fail_show_state_of(failing);
        let sent = statuses(&w).len();
        resend(&w);
        let tried = if failing == "idle" { 1 } else { 2 };
        assert_eq!(statuses(&w).len(), sent + tried, "{failing}");
        w.host.heal_show_state();
        resend(&w);
        assert_eq!(
            statuses(&w).split_off(sent + tried),
            [SidebarStatus::Idle, SidebarStatus::Done],
            "{failing}"
        );
    }
}

#[test]
fn a_finished_turn_with_a_background_shell_shows_waiting_until_it_ends() {
    let mut w = sidebar_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    post_tool(
        &mut w,
        "Bash",
        &json!({ "command": "cargo build --secret", "description": "Build the thing", "run_in_background": true }),
        &json!({ "backgroundTaskId": "b1" }),
    );
    end_turn(&mut w);
    assert_eq!(
        statuses(&w).last(),
        Some(&waiting(&[("b1", "Build the thing")]))
    );
    w.hook(
        HookEvent::UserPromptSubmit,
        &notification("b1", "<status>completed</status>"),
    );
    end_turn(&mut w);
    let sent = statuses(&w);
    assert_eq!(
        sent.get(sent.len() - 3..).unwrap(),
        [
            SidebarStatus::Idle,
            SidebarStatus::Running,
            SidebarStatus::Done
        ],
        "an idle state drops the plugin's line of the ended work first"
    );
}

#[test]
fn a_finished_turn_with_a_monitor_shows_waiting_until_its_final_notice() {
    let mut w = sidebar_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    post_tool(
        &mut w,
        "Monitor",
        &json!({ "command": "tail -f log" }),
        &json!({ "taskId": "m1" }),
    );
    end_turn(&mut w);
    assert_eq!(statuses(&w).last(), Some(&waiting(&[("m1", "monitor")])));
    w.hook(
        HookEvent::UserPromptSubmit,
        &notification("m1", "<status>completed</status>"),
    );
    end_turn(&mut w);
    assert_eq!(statuses(&w).last(), Some(&SidebarStatus::Done));
}

#[test]
fn a_running_job_shows_waiting_and_the_tick_shows_done_when_it_ends() {
    let mut w = sidebar_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    let job = training_job(&mut w);
    end_turn(&mut w);
    let id = format!("job-{job}");
    assert_eq!(statuses(&w).last(), Some(&waiting(&[(&id, "training")])));
    let sent = statuses(&w).len();
    resend(&w);
    assert_eq!(statuses(&w).len(), sent, "nothing changed");
    w.store
        .set_job_state(job, headwork_core::JobMove::Done, None, Actor::Tick)
        .unwrap();
    resend(&w);
    let after = statuses(&w).split_off(sent);
    assert_eq!(after, [SidebarStatus::Idle, SidebarStatus::Done]);
    resend(&w);
    assert_eq!(statuses(&w).len(), sent + 2, "once");
}

#[test]
fn background_work_that_never_ends_stops_counting_for_the_sidebar() {
    let mut w = sidebar_world();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    started_bash(&mut w, "server");
    end_turn(&mut w);
    assert_eq!(
        statuses(&w).last(),
        Some(&waiting(&[("server", "background command")]))
    );
    let age = headwork::ops::sidebar::BACKGROUND_SHOWN_AGE + 60;
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            &format!(
                "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{age} seconds')"
            ),
            [],
        )
        .unwrap();
    resend(&w);
    assert_eq!(statuses(&w).last(), Some(&SidebarStatus::Done));
    assert!(
        w.store.background_live(&w.session).unwrap(),
        "the stop rule still counts it"
    );
}

#[test]
fn a_failing_pipe_changes_nothing_a_hook_answers() {
    let input = json!({ "prompt": "go" });
    let mut plain = world("", false);
    plain.start();
    let expected = plain.hook(HookEvent::UserPromptSubmit, &input);
    let mut w = sidebar_world();
    w.host.fail_show_state();
    assert_eq!(w.hook(HookEvent::UserPromptSubmit, &input), expected);
    assert_eq!(shown(&w).len(), 1, "it was tried");
}

#[test]
fn without_the_sidebar_the_hooks_send_no_state() {
    let mut w = world("", false);
    w.start();
    w.hook(HookEvent::UserPromptSubmit, &json!({ "prompt": "go" }));
    w.hook(HookEvent::SessionEnd, &json!({ "reason": "other" }));
    assert_eq!(shown(&w), []);
}

#[test]
fn states_are_sent_again_only_when_a_new_client_appears() {
    let w = sidebar_world();
    let surface = w
        .store
        .session_of(w.task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap();
    let resend = || {
        headwork::ops::sidebar::resend(&w.store, &w.config, &w.host, w.home.root()).unwrap();
        w.host.shown_states().len()
    };
    assert_eq!(resend(), 0, "no client");
    w.host.set_clients(&surface, &[1]);
    assert_eq!(resend(), 1, "a client came");
    assert_eq!(resend(), 1, "the same client");
    w.host.set_clients(&surface, &[1, 2]);
    assert_eq!(resend(), 2, "another came");
    w.host.set_clients(&surface, &[2]);
    assert_eq!(resend(), 2, "one left");
    w.host.set_clients(&surface, &[1, 2]);
    assert_eq!(resend(), 3, "it came back");
}

#[test]
fn job_stop_holds_a_job_until_job_start_gets_its_id() {
    let mut w = world("", false);
    w.start();
    let cwd = w.dir.path().display().to_string();
    let call = |w: &mut World, name: &str, args: Value| {
        let identity = worker_identity(w);
        w.tool(identity, name, &args)
    };
    let (is_error, text) = call(
        &mut w,
        "job_start",
        json!({ "label": "version check", "argv": ["git", "--version"], "cwd": cwd }),
    );
    assert!(!is_error, "{text}");
    let id = serde_json::from_str::<Value>(&text).unwrap()["id"]
        .as_i64()
        .unwrap();
    let (is_error, text) = call(&mut w, "job_start", json!({ "id": id }));
    assert!(is_error && text.contains("is running"), "{text}");
    let (is_error, text) = call(&mut w, "job_stop", json!({ "id": id }));
    assert!(!is_error, "{text}");
    let stopped: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(stopped["state"], "parked", "{stopped}");
    assert_eq!(stopped["park_cause"], "stopped", "{stopped}");
    let (is_error, text) = call(&mut w, "job_status", json!({}));
    assert!(
        !is_error && text.contains("stopped on purpose, waiting for a start by hand"),
        "{text}"
    );
    let (is_error, text) = call(&mut w, "job_start", json!({ "id": id, "label": "x" }));
    assert!(is_error && text.contains("leave out `label`"), "{text}");
    let (is_error, text) = call(&mut w, "job_start", json!({ "label": "x" }));
    assert!(is_error && text.contains("`id` alone"), "{text}");
    let (is_error, text) = call(&mut w, "job_start", json!({ "id": id }));
    assert!(!is_error, "{text}");
    let started: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(started["id"], id, "{started}");
    assert_eq!(started["state"], "running", "{started}");
    assert_eq!(started["park_cause"], Value::Null, "{started}");
    w.store
        .set_job_state(id, headwork_core::JobMove::Done, None, Actor::Worker)
        .unwrap();
    for tool in ["job_stop", "job_start"] {
        let (is_error, text) = call(&mut w, tool, json!({ "id": id }));
        assert!(is_error && text.contains("done"), "{tool}: {text}");
    }
    let row = w.store.job(id).unwrap().unwrap();
    assert_eq!(row.state, headwork_core::JobState::Done, "{row:?}");
    let foreign = w
        .store
        .register_job(
            &headwork_store::NewJob {
                task_id: None,
                session_id: None,
                project: &row.project,
                label: "foreign",
                park_policy: row.park_policy,
                argv: &row.argv,
                cwd: &row.cwd,
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: &row.log_path,
            },
            Actor::User,
        )
        .unwrap();
    w.store
        .set_job_state(
            foreign,
            headwork_core::JobMove::Parked(headwork_core::ParkCause::Stopped),
            None,
            Actor::User,
        )
        .unwrap();
    let (is_error, text) = call(&mut w, "job_start", json!({ "id": foreign }));
    assert!(is_error && text.contains("of yours"), "{text}");
}

/// A git host whose first lookup of a pull request lets the tick's `merged` transition land, as a tick between the lookup
/// and the transitions of a close does.
#[derive(Debug)]
struct MergedMeanwhile<'a> {
    inner: &'a FakeGit,
    tick: std::cell::RefCell<Option<(Store, TaskId)>>,
}

impl MergedMeanwhile<'_> {
    fn land(&self) {
        if let Some((mut store, task)) = self.tick.borrow_mut().take() {
            let merged = Trigger::Merged {
                source: headwork_core::lifecycle::MergeSource::GitHost,
                policy: headwork_core::lifecycle::MergePolicy::Deliver,
            };
            store.transition(task, &merged, Actor::Tick).unwrap();
        }
    }
}

impl GitHost for MergedMeanwhile<'_> {
    fn pr_for_branch(&self, dir: &Path, branch: &str) -> Result<Option<PrInfo>, GitHostError> {
        self.land();
        self.inner.pr_for_branch(dir, branch)
    }

    fn pr_by_url(&self, url: &str) -> Result<Option<PrInfo>, GitHostError> {
        self.land();
        self.inner.pr_by_url(url)
    }

    fn pr_by_number(&self, dir: &Path, number: i64) -> Result<Option<PrInfo>, GitHostError> {
        self.land();
        self.inner.pr_by_number(dir, number)
    }

    fn pr_checks(&self, dir: &Path, number: i64) -> Result<Vec<CheckInfo>, GitHostError> {
        self.inner.pr_checks(dir, number)
    }

    fn pr_checks_by_url(&self, url: &str) -> Result<Vec<CheckInfo>, GitHostError> {
        self.inner.pr_checks_by_url(url)
    }

    fn pr_text_by_url(&self, url: &str) -> Result<String, GitHostError> {
        self.inner.pr_text_by_url(url)
    }

    fn pr_comments(&self, url: &str) -> Result<Vec<PrComment>, GitHostError> {
        self.inner.pr_comments(url)
    }

    fn pr_activity(
        &self,
        repo: &str,
        since: Option<&str>,
    ) -> Result<Vec<PrActivity>, GitHostError> {
        self.inner.pr_activity(repo, since)
    }

    fn pr_comments_many(
        &self,
        repo: &str,
        numbers: &[i64],
    ) -> Result<Vec<PrBatchRead>, GitHostError> {
        self.inner.pr_comments_many(repo, numbers)
    }

    fn post_pr_reply(
        &self,
        url: &str,
        thread: Option<&str>,
        body: &str,
    ) -> Result<String, GitHostError> {
        self.inner.post_pr_reply(url, thread, body)
    }

    fn current_user(&self) -> Result<String, GitHostError> {
        self.inner.current_user()
    }
}

#[test]
fn a_close_that_the_ticks_merge_overtakes_closes_all_the_same() {
    let mut w = world("", false);
    w.start();
    w.reported();
    record_pr(&mut w);
    let opened = Trigger::ReviewOpened { repo_allowed: true };
    w.store
        .transition(w.task.id, &opened, Actor::Worker)
        .unwrap();
    w.prs.set("sand", pr(PrState::Merged));
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new(EXE),
        actor: Actor::Worker,
    };
    let git = MergedMeanwhile {
        inner: &w.prs,
        tick: std::cell::RefCell::new(Some((w.home.open_store().unwrap(), w.task.id))),
    };
    headwork::ops::close::begin_own_close(&mut w.store, &env, &git, w.task.id).unwrap();
    assert!(
        git.tick.borrow().is_none(),
        "the merge landed during the close"
    );
    assert_eq!(w.state(), TaskState::Closing);
}

/// A world whose project reserves `pubtool publish` but for its `list`.
fn reserving_world() -> World {
    reserving_world_with("")
}

fn reserving_world_with(hooks: &str) -> World {
    let mut w = world_in(
        hooks,
        "user_only_except = [\"pubtool publish list\"]\n",
        false,
    );
    let demo = ProjectName::new("demo").unwrap();
    w.config
        .projects
        .get_mut(&demo)
        .unwrap()
        .user_only
        .push("pubtool publish".to_owned());
    w.start();
    w
}

#[test]
fn an_allow_ask_grants_a_reserved_command_and_never_by_a_form_that_is_free() {
    let mut w = reserving_world();
    let upload = json!({ "command": "pubtool --db x publish upload y" });
    let list = json!({ "command": "pubtool --db x publish list" });
    assert_eq!(w.pre("Bash", &list).exit, 0, "a free verb");
    for free in ["pubtool publish list", "pubtool publish upload y --dry-run"] {
        answer_allow(&mut w, free, "Allow it (Recommended)");
        assert_eq!(w.pre("Bash", &upload).exit, 2, "`{free}` grants nothing");
    }
    answer_allow(
        &mut w,
        "pubtool --db x publish upload y",
        "Allow it (Recommended)",
    );
    assert_eq!(w.pre("Bash", &upload).exit, 0, "granted");
}

#[test]
fn a_monitor_command_is_held_to_the_rules_of_a_bash_line() {
    let mut w = reserving_world();
    let wait =
        json!({ "command": "until grep -q done log.txt; do sleep 5; done", "timeout_ms": 1000 });
    assert_eq!(w.pre("Monitor", &wait), HookReply::default(), "a wait");
    assert_eq!(
        w.pre("Monitor", &json!({ "description": "x" })),
        HookReply::default(),
        "no command"
    );
    let publish = "pubtool publish upload x";
    let reply = w.pre("Monitor", &json!({ "command": publish }));
    assert_eq!(reply.exit, 2, "reserved");
    let logged: Vec<(Value, Value, Value)> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "deny" || event.kind == "would-deny")
        .map(|event| {
            (
                event.data["rule"].clone(),
                event.data["tool"].clone(),
                event.data["input"].clone(),
            )
        })
        .collect();
    assert_eq!(
        logged,
        [(json!("user-only"), json!("Monitor"), json!(publish)),],
        "the deny events show the command"
    );
}

#[test]
fn a_heavy_monitor_is_rewritten_with_its_other_fields_kept() {
    let mut w = reserving_world();
    let input = json!({ "command": "cargo test", "description": "tests", "timeout_ms": 5 });
    let reply = w.pre("Monitor", &input);
    let said: Value = serde_json::from_str(&reply.stdout.unwrap()).unwrap();
    assert_eq!(
        said["hookSpecificOutput"]["updatedInput"],
        json!({
            "command": "headwork gate run cpu -- bash -c 'cargo test'",
            "description": "tests",
            "timeout_ms": 5,
        })
    );
}

#[test]
fn a_worker_s_powershell_is_refused_and_logged_with_its_command() {
    let mut w = reserving_world();
    let reply = w.pre("PowerShell", &json!({ "command": "Get-ChildItem" }));
    assert_eq!(reply.exit, 2, "refused");
    let said = reply.stderr.unwrap();
    assert!(
        said.contains("worker-powershell") && said.contains("Bash"),
        "{said}"
    );
    let event = w
        .events()
        .into_iter()
        .find(|event| event.kind == "deny")
        .unwrap();
    assert_eq!(event.data["input"], "Get-ChildItem", "the command");
}

#[test]
fn a_job_or_a_helper_tab_runs_no_reserved_command() {
    let mut w = reserving_world();
    let call = |w: &mut World, name: &str, args: Value| {
        let identity = worker_identity(w);
        w.tool(identity, name, &args)
    };
    let direct = json!(["pubtool", "--db", "x", "publish", "upload", "y"]);
    let script = json!(["bash", "-c", "echo 'a b' && pubtool publish upload y"]);
    for tool in ["job_start", "job_register", "helper_tab"] {
        for argv in [&direct, &script] {
            let (is_error, text) = call(&mut w, tool, json!({ "label": "x", "argv": argv }));
            assert!(
                is_error && text.contains("headwork rule user-only"),
                "{tool} {argv}: {text}"
            );
        }
    }
    assert!(
        w.store.open_jobs(Some(w.task.id)).unwrap().is_empty(),
        "nothing is stored"
    );
    let denies: Vec<Value> = w
        .events()
        .into_iter()
        .filter(|event| event.kind == "deny")
        .map(|event| event.data["tool"].clone())
        .collect();
    assert_eq!(
        denies,
        [
            "job_start",
            "job_start",
            "job_register",
            "job_register",
            "helper_tab",
            "helper_tab"
        ],
        "each logged under its tool"
    );
    answer_allow(&mut w, "pubtool publish upload y", "Allow it (Recommended)");
    let (is_error, text) = call(
        &mut w,
        "job_register",
        json!({ "label": "x", "argv": direct, "pid": std::process::id() }),
    );
    assert!(!is_error, "an `Allow` answer counts: {text}");
}

#[test]
fn a_job_is_checked_in_the_folder_it_names() {
    let mut w = reserving_world();
    let scripts = w.worktree().join("scripts").display().to_string();
    for (cwd, refused) in [
        (Some(scripts.as_str()), true),
        (Some("scripts"), true),
        (Some("other"), false),
        (None, false),
    ] {
        let mut args = json!({
            "label": "x", "argv": ["bash", "publish.sh"], "pid": std::process::id()
        });
        if let Some(cwd) = cwd {
            args["cwd"] = json!(cwd);
        }
        let identity = worker_identity(&w);
        let (is_error, text) = w.tool(identity, "job_register", &args);
        assert_eq!(
            text.contains("headwork rule user-only"),
            refused,
            "{cwd:?}: {text}"
        );
        assert_eq!(is_error, refused, "{cwd:?}: {text}");
    }
}

#[test]
fn a_job_or_a_helper_tab_writes_no_release_by_hand() {
    let mut w = world_in("\n[update]\nproject = \"demo\"", "", false);
    w.start();
    for tool in ["job_start", "job_register", "helper_tab"] {
        let identity = worker_identity(&w);
        let (is_error, text) = w.tool(
            identity,
            tool,
            &json!({ "label": "x", "argv": ["gh", "release", "delete", "v1", "-y"] }),
        );
        assert!(
            is_error && text.contains("headwork rule release-raw"),
            "{tool}: {text}"
        );
    }
}

#[test]
fn a_part_s_brief_may_name_a_free_form_of_a_reserved_command() {
    let mut w = reserving_world_with(LEADS);
    let (is_error, text) = part_spawn(
        &mut w,
        &json!({ "slug": "look", "brief": "Run `pubtool publish list` and report." }),
    );
    assert!(!is_error, "{text}");
    assert!(
        !part_named(&w, "sand-look").in_main,
        "it carries no go of the user's"
    );
}

#[test]
fn a_training_or_a_heavy_job_passes_unchanged() {
    let mut w = reserving_world();
    for argv in [
        json!(["scripts/train.sh", "--seed", "1"]),
        json!(["cargo", "test", "-p", "demo"]),
        json!(["pubtool", "publish", "list"]),
    ] {
        let identity = worker_identity(&w);
        let (is_error, text) = w.tool(
            identity,
            "job_register",
            &json!({ "label": "x", "argv": argv, "pid": std::process::id() }),
        );
        assert!(!is_error, "{text}");
        let job: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(job["argv"], argv, "unchanged");
    }
    assert_eq!(w.denies(), [], "nothing is logged");
}

#[test]
fn a_parked_job_is_checked_again_when_it_starts_by_its_id() {
    for argv in [
        ["pubtool", "publish", "upload"],
        ["bash", "publish.sh", "x"],
    ] {
        let mut w = reserving_world();
        refuses_the_parked_job(&mut w, &argv.map(str::to_owned));
    }
}

fn refuses_the_parked_job(w: &mut World, argv: &[String]) {
    let cwd = w.dir.path().join("scripts").display().to_string();
    let id = w
        .store
        .register_job(
            &headwork_store::NewJob {
                task_id: Some(w.task.id),
                session_id: None,
                project: "demo",
                label: "old",
                park_policy: headwork_core::config::ParkPolicy::Rerun,
                argv,
                cwd: &cwd,
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: "old.log",
            },
            Actor::Worker,
        )
        .unwrap();
    w.store
        .set_job_state(
            id,
            headwork_core::JobMove::Parked(headwork_core::ParkCause::Stopped),
            None,
            Actor::Worker,
        )
        .unwrap();
    let identity = worker_identity(w);
    let (is_error, text) = w.tool(identity, "job_start", &json!({ "id": id }));
    assert!(
        is_error && text.contains("headwork rule user-only"),
        "{text}"
    );
    assert_eq!(
        w.store.job(id).unwrap().unwrap().state,
        headwork_core::JobState::Parked,
        "it stays parked"
    );
}

#[test]
fn only_a_question_the_guard_let_through_is_marked_allowed() {
    let mut w = world("", false);
    w.start();
    let one_option = ask_input(&["Ship it (Recommended)"], "Ship");
    for (tool, input, exit, allowed) in [
        ("AskUserQuestion", plain_ask(), 0, true),
        ("AskUserQuestion", one_option, 2, false),
        ("Bash", json!({ "command": "ls" }), 0, false),
    ] {
        assert_eq!(w.pre(tool, &input).exit, exit, "{tool} {input}");
        assert_eq!(*w.allowed.get_mut(), allowed, "{tool} {input}");
    }
}

#[test]
fn an_ask_retried_after_its_hook_ran_out_of_time_leaves_one_open_ask() {
    let mut w = world("", false);
    w.start();
    w.pre("AskUserQuestion", &plain_ask());
    let stored = w.store.open_ask_of(&w.session).unwrap().unwrap();
    w.pre("AskUserQuestion", &plain_ask());
    let retried = w.store.open_ask_of(&w.session).unwrap().unwrap();
    assert_ne!(stored, retried, "the retry stores its own");
    assert_eq!(
        w.store.waiting_questions(w.task.id).unwrap().len(),
        1,
        "the first one is superseded"
    );
}

/// An epic and a child of it that `task` works on: `(epic, child)`.
fn epic_with_child_of(w: &mut World, task: TaskId) -> (i64, i64) {
    let epic = epic_item(
        w,
        "Epic",
        &ItemShape {
            kind: Some(ItemKind::Epic),
            ..ItemShape::default()
        },
    );
    let child = epic_item(
        w,
        "Child",
        &ItemShape {
            parent: Some(epic),
            ..ItemShape::default()
        },
    );
    let start = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(child, &start).unwrap();
    (epic, child)
}

#[test]
fn a_reviewer_part_of_a_childs_task_may_not_write_on_the_epic() {
    let mut w = world(REVIEWS, false);
    let part = started_review(&mut w, 1);
    let lead = w.task.id;
    let (epic, _) = epic_with_child_of(&mut w, lead);
    let identity = reviewer(&w, &part);
    let (is_error, text) = w.tool(
        identity,
        "item_output_add",
        &json!({ "id": epic, "kind": "note", "title": "N", "body": "x" }),
    );
    assert!(
        is_error && text.contains("your task does not work on item") && !text.contains("on epic"),
        "{text}"
    );
}

#[test]
fn the_cli_may_not_add_an_output_to_the_epic_of_a_workers_item() {
    let mut w = world("", false);
    w.start();
    let task = w.task.id;
    let (epic, child) = epic_with_child_of(&mut w, task);
    assert_output_add_guarded(&mut w, child, epic);
}

#[test]
fn the_folder_guard_rules_block_in_a_hook() {
    let mut w = world("", false);
    w.start();
    let main = w.dir.path().join("demo").display().to_string();
    let add = format!("git -C {main} add a.rs");
    assert_eq!(w.pre("Bash", &json!({ "command": add })).exit, 2, "worker");

    let mut w = explore_world();
    w.start();
    let commit = json!({ "command": "git commit -m x" });
    assert_eq!(w.pre("Bash", &commit).exit, 2, "explorer");
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "explore-write".to_owned())]
    );

    let mut w = world_of("", "", false, "review");
    w.start();
    assert_eq!(w.pre("Bash", &commit).exit, 2, "reviewer");
    assert_eq!(
        w.denies(),
        [("deny".to_owned(), "reviewer-write".to_owned())]
    );
}

#[test]
fn a_reviewer_leads_build_is_rewritten_into_the_cpu_gate() {
    let mut w = world_of("", "", false, "review");
    w.start();
    let reply = w.pre("Bash", &json!({ "command": "cargo test" }));
    assert_eq!(reply.exit, 0, "not blocked");
    let body: Value = serde_json::from_str(&reply.stdout.unwrap()).unwrap();
    assert_eq!(
        body["hookSpecificOutput"]["updatedInput"]["command"],
        "headwork gate run cpu -- bash -c 'cargo test'"
    );
}
