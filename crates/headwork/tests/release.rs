//! `headwork release` and the `release` tool against a temporary home and a fake GitHub: nothing is ever dispatched.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::home_lock::HomeLock;
use headwork::ops::identity::Identity;
use headwork::ops::mcp::Server;
use headwork::ops::release::{LOCK_FILE, ReleaseEnv, ReleaseOptions, ReleaseReport, release};
use headwork::ops::update::{Clock, UpdateReport};
use headwork_adapters::git::FakeGit;
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::workflows::{FIRST_FAKE_RUN, FakeWorkflows};
use headwork_core::release::{COMMAND, Job, WAIT_LIMIT_MS};
use headwork_core::update::format_utc;
use headwork_core::{
    Actor, CloseMode, Config, FindingId, MergeMode, Model, PermissionMode, ProjectName, Role, Slug,
    TaskRequest, TaskShape,
};
use headwork_store::{
    EVENT_RELEASE_TRIGGERED, EventFilter, EventRecord, NewSession, NewTask, Store, TaskId,
};
use serde_json::{Value, json};

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaa";
const NEXT: &str = "cccccccccccccccccccc";
const OLD: &str = "bbbbbbbbbbbbbbbbbbbb";
const GATE: i64 = 5;

type OnSleep<'a> = Box<dyn FnMut(u32) + 'a>;

/// A clock that moves only when slept on and tells the test about each sleep.
struct FakeClock<'a> {
    now: Cell<u64>,
    sleeps: Cell<u32>,
    on_sleep: RefCell<OnSleep<'a>>,
}

impl std::fmt::Debug for FakeClock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeClock").finish_non_exhaustive()
    }
}

impl<'a> FakeClock<'a> {
    fn new(on_sleep: impl FnMut(u32) + 'a) -> Self {
        Self {
            now: Cell::new(1_000_000),
            sleeps: Cell::new(0),
            on_sleep: RefCell::new(Box::new(on_sleep)),
        }
    }
}

impl Clock for FakeClock<'_> {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }

    fn sleep(&self, duration: Duration) {
        self.now
            .set(self.now.get() + u64::try_from(duration.as_millis()).unwrap());
        self.sleeps.set(self.sleeps.get() + 1);
        (self.on_sleep.borrow_mut())(self.sleeps.get());
    }
}

struct World {
    home: Home,
    config: Config,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

/// A home with the projects `headwork` (the one released) and `other`.
fn world() -> World {
    let dir = common::tempdir();
    let mut text = "[machine]\n".to_owned();
    for (name, repo) in [("headwork", "acme/headwork"), ("other", "acme/other")] {
        let main = dir.path().join(name);
        std::fs::create_dir(&main).unwrap();
        write!(
            text,
            "\n[project.{name}]\nmain = \"{}\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
             worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\nallowed_repos = [\"{repo}\"]\n",
            main.display().to_string().replace('\\', "/")
        )
        .unwrap();
    }
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    home.open_store().unwrap().sync_projects(&config).unwrap();
    World {
        _dir: dir,
        home,
        config,
        host: FakeHost::new(),
    }
}

/// A GitHub with a green gate on `HEAD`, an older release, and dispatches that publish.
fn github() -> FakeWorkflows {
    let github = FakeWorkflows::at(HEAD);
    github.set_newest("v1", OLD);
    github.set_gate(HEAD, GATE, "success");
    github.will_publish("v2");
    github
}

const GO: ReleaseOptions = ReleaseOptions {
    dry_run: false,
    update: true,
};

impl World {
    /// Runs one release as the desk; the report and how often the update ran.
    fn run(
        &self,
        github: &FakeWorkflows,
        clock: &dyn Clock,
        opts: ReleaseOptions,
    ) -> (ReleaseReport, u32) {
        let env = ReleaseEnv {
            home: &self.home,
            config: &self.config,
            github,
            clock,
            host: Some(&self.host),
            by: Actor::Desk,
            task: None,
        };
        let mut updates = 0;
        let mut update = || {
            updates += 1;
            Ok(UpdateReport::UpToDate {
                installed: "v2".to_owned(),
                newest: Some("v2".to_owned()),
            })
        };
        let report = release(&env, opts, &mut |_| {}, &mut update).unwrap();
        (report, updates)
    }

    fn go(&self, github: &FakeWorkflows) -> (ReleaseReport, u32) {
        self.run(github, &FakeClock::new(|_| {}), GO)
    }

    fn events(&self) -> Vec<EventRecord> {
        self.home
            .open_store()
            .unwrap()
            .events(EventFilter {
                task: None,
                limit: 1000,
            })
            .unwrap()
    }

    fn event(&self, kind: &str) -> Option<Value> {
        self.events()
            .into_iter()
            .rfind(|event| event.kind == kind)
            .map(|event| event.data)
    }

    fn notices(&self) -> Vec<String> {
        self.host
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("notify "))
            .collect()
    }

    fn stands(&self) -> bool {
        self.home
            .open_store()
            .unwrap()
            .open_findings()
            .unwrap()
            .iter()
            .any(|finding| finding.rule == FindingId::ReleaseFailed.as_str())
    }
}

fn job(name: &str, conclusion: &str) -> Job {
    Job {
        name: name.to_owned(),
        conclusion: Some(conclusion.to_owned()),
        runner_name: Some("runner".to_owned()),
        ..Job::default()
    }
}

fn reason(report: &ReleaseReport) -> &str {
    let ReleaseReport::Refused { reason, .. } = report else {
        unreachable!("not refused: {report:?}")
    };
    reason
}

#[test]
fn a_green_commit_is_released_then_this_machine_updated() {
    let w = world();
    let github = github();
    github.set_notes(&["migrations/new-key.toml"]);
    let (report, updates) = w.go(&github);
    let ReleaseReport::Published {
        tag,
        commit,
        notes,
        update,
        ..
    } = &report
    else {
        unreachable!("published: {report:?}")
    };
    assert_eq!(tag.as_deref(), Some("v2"), "the new tag");
    assert_eq!(commit, HEAD, "the commit");
    assert_eq!(
        notes.as_deref(),
        Some(["migrations/new-key.toml".to_owned()].as_slice()),
        "its notes are listed"
    );
    assert!(update.is_some() && updates == 1, "one ordinary update");
    assert!(!report.failed(), "a success");
    assert_eq!(github.dispatches(), 1, "one dispatch");
    let triggered = w.event("release-triggered").unwrap();
    assert_eq!(triggered["by"], "desk", "who asked");
    assert_eq!(triggered["commit"], HEAD, "what");
    assert_eq!(triggered["run"], FIRST_FAKE_RUN, "the run");
    assert_eq!(w.event("release-published").unwrap()["tag"], "v2", "logged");
    assert!(w.notices().iter().any(|text| text.contains("v2")), "told");
}

#[test]
fn no_update_leaves_the_machine_alone() {
    let w = world();
    let github = github();
    let (report, updates) = w.run(
        &github,
        &FakeClock::new(|_| {}),
        ReleaseOptions {
            update: false,
            ..GO
        },
    );
    assert!(
        matches!(report, ReleaseReport::Published { update: None, .. }),
        "{report:?}"
    );
    assert_eq!((github.dispatches(), updates), (1, 0), "released only");
}

#[test]
fn a_failed_release_names_its_job_and_starts_no_update() {
    let w = world();
    let github = github();
    github.will_fail(vec![job("version", "success"), job("full-gate", "failure")]);
    let (report, updates) = w.go(&github);
    assert_eq!(updates, 0, "no update");
    assert!(report.failed(), "{report}");
    let logged = w.event("release-failed").unwrap();
    assert_eq!(logged["job"], "full-gate", "the job");
    assert!(
        logged["url"].as_str().unwrap().ends_with("9001"),
        "the run: {logged}"
    );
    assert!(
        w.notices().iter().any(|text| text.contains("full-gate")),
        "told"
    );
    assert!(w.stands(), "a finding stands");
    github.will_publish("v2");
    w.go(&github);
    assert!(!w.stands(), "until a release is out");
}

#[test]
fn a_dry_run_changes_nothing() {
    let w = world();
    let github = github();
    let before = w.events().len();
    for (state, want) in [
        ("success", "dispatch"),
        ("in_progress", "wait"),
        ("failure", "refuse"),
    ] {
        github.set_gate(HEAD, GATE, state);
        let clock = FakeClock::new(|_| {});
        let (report, updates) = w.run(
            &github,
            &clock,
            ReleaseOptions {
                dry_run: true,
                ..GO
            },
        );
        let ReleaseReport::Planned { would, .. } = &report else {
            unreachable!("planned: {report:?}")
        };
        assert_eq!(*would, want, "{state}");
        assert_eq!((clock.sleeps.get(), updates), (0, 0), "no wait, no update");
    }
    assert_eq!(github.dispatches(), 0, "no dispatch");
    assert_eq!(w.events().len(), before, "no event");
    assert!(w.notices().is_empty(), "no notice");
}

#[test]
fn a_running_gate_is_waited_for_and_a_moved_master_starts_over() {
    let w = world();
    let github = github();
    github.set_gate(HEAD, GATE, "in_progress");
    let clock = FakeClock::new(|sleeps| {
        if sleeps == 2 {
            github.set_head(NEXT);
            github.set_gate(NEXT, 6, "queued");
        }
        if sleeps == 4 {
            github.set_gate(NEXT, 6, "success");
        }
    });
    let (report, _) = w.run(&github, &clock, GO);
    assert!(
        matches!(&report, ReleaseReport::Published { commit, .. } if commit == NEXT),
        "the new commit: {report:?}"
    );
    assert_eq!(github.dispatches(), 1, "once");
}

#[test]
fn a_gate_that_never_ends_is_given_up_after_an_hour() {
    let w = world();
    let github = github();
    github.set_gate(HEAD, GATE, "in_progress");
    let clock = FakeClock::new(|_| {});
    let start = clock.now_ms();
    let (report, updates) = w.run(&github, &clock, GO);
    assert_eq!(reason(&report), "timed-out", "{report}");
    let waited = clock.now_ms() - start;
    assert!(
        (WAIT_LIMIT_MS..WAIT_LIMIT_MS + 60_000).contains(&waited),
        "{waited} ms"
    );
    assert_eq!((github.dispatches(), updates), (0, 0), "nothing went out");
    assert_eq!(
        w.event("release-refused").unwrap()["reason"],
        "timed-out",
        "logged"
    );
    assert_eq!(w.notices().len(), 1, "told");
    assert!(w.stands(), "someone has to look");
}

#[test]
fn a_refusal_dispatches_nothing_and_is_told() {
    type Setup = fn(&FakeWorkflows);
    let table: [(&str, Setup, bool); 5] = [
        ("gate-red", |g| g.set_gate(HEAD, GATE, "failure"), true),
        (
            "no-runner",
            |g| {
                g.set_gate(HEAD, GATE, "failure");
                g.set_jobs(
                    GATE,
                    vec![
                        Job {
                            runner_name: None,
                            created_at: Some(format_utc(0)),
                            completed_at: Some(format_utc(15 * 60_000)),
                            ..job("macos", "cancelled")
                        },
                        job("gate", "failure"),
                    ],
                );
            },
            true,
        ),
        ("nothing-new", |g| g.set_newest("v2", HEAD), false),
        (
            "release-running",
            |g| g.add_release_run(80, "in_progress", HEAD),
            false,
        ),
        ("not-dispatched", |g| g.refuse_dispatch(true), true),
    ];
    for (want, setup, stands) in table {
        let w = world();
        let github = github();
        setup(&github);
        let (report, updates) = w.go(&github);
        assert_eq!(reason(&report), want, "{report}");
        assert_eq!((github.dispatches(), updates), (0, 0), "{want}");
        assert_eq!(
            w.event("release-refused").unwrap()["reason"],
            want,
            "logged"
        );
        assert!(w.event("release-triggered").is_none(), "{want}");
        assert_eq!(w.notices().len(), 1, "{want}: told");
        assert_eq!(w.stands(), stands, "{want}: finding");
    }
}

#[test]
fn a_short_outage_is_waited_out_and_a_long_one_refuses() {
    let w = world();
    let github = github();
    github.set_down(true);
    let clock = FakeClock::new(|sleeps| {
        if sleeps == 2 {
            github.set_down(false);
        }
    });
    let (report, _) = w.run(&github, &clock, GO);
    assert!(
        matches!(report, ReleaseReport::Published { .. }),
        "{report:?}"
    );
    let dark = self::github();
    dark.set_down(true);
    let (report, _) = w.go(&dark);
    assert_eq!(reason(&report), "unreadable", "{report}");
}

#[test]
fn two_calls_at_once_dispatch_once() {
    let w = world();
    let github = github();
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                let env = ReleaseEnv {
                    home: &w.home,
                    config: &w.config,
                    github: &github,
                    clock: &FakeClock::new(|_| {}),
                    host: None,
                    by: Actor::User,
                    task: None,
                };
                let mut update = || {
                    Ok(UpdateReport::UpToDate {
                        installed: "v2".to_owned(),
                        newest: None,
                    })
                };
                release(&env, GO, &mut |_| {}, &mut update).unwrap();
            });
        }
    });
    assert_eq!(github.dispatches(), 1, "one release");

    let held = HomeLock::try_take(&w.home, LOCK_FILE).unwrap().unwrap();
    let github = self::github();
    let (report, _) = w.go(&github);
    drop(held);
    assert_eq!(reason(&report), "busy", "{report}");
    assert_eq!(github.dispatches(), 0, "the holder's release only");
}

#[test]
fn a_sandbox_home_never_reaches_github() {
    let w = world();
    let sandbox = Home::at(Some(w.home.root().join("target/headwork-dev/demo"))).unwrap();
    std::fs::create_dir_all(sandbox.root()).unwrap();
    let github = github();
    let env = ReleaseEnv {
        home: &sandbox,
        config: &w.config,
        github: &github,
        clock: &FakeClock::new(|_| {}),
        host: None,
        by: Actor::User,
        task: None,
    };
    let mut update = || unreachable!("no update");
    let refused = release(&env, GO, &mut |_| {}, &mut update);
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(github.dispatches(), 0, "nothing");
}

/// The tool, called as each session kind.
struct Sessions {
    world: World,
    store: Store,
    git: FakeGit,
}

impl Sessions {
    fn new() -> Self {
        let world = world();
        let store = world.home.open_store().unwrap();
        let mut sessions = Self {
            world,
            store,
            git: FakeGit::new(),
        };
        sessions.session("desk", Role::Desk, None);
        sessions.session("console", Role::Console, None);
        sessions
    }

    fn session(&mut self, id: &str, role: Role, task_id: Option<TaskId>) {
        let new = NewSession {
            id: id.to_owned(),
            task_id,
            role,
            rc_name: id.to_owned(),
            host: "zellij".to_owned(),
            host_workspace: None,
            host_surface: None,
        };
        self.store.record_session(&new, Actor::Hook).unwrap();
    }

    /// A worker session, named as its slug, on a new task.
    fn worker(
        &mut self,
        project: &str,
        slug: &str,
        kind: &str,
        shape: TaskShape<TaskId>,
    ) -> TaskId {
        let new = NewTask {
            request: TaskRequest {
                project: ProjectName::new(project).unwrap(),
                slug: Slug::new(slug).unwrap(),
                kind: kind.to_owned(),
                model: Some(Model::Haiku),
                effort: None,
                in_main: false,
                keep: false,
                close: CloseMode::Confirm,
                review: None,
                decision: None,
                merge: MergeMode::Ask,
            },
            brief_path: "brief.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        let id = self
            .store
            .create_task(&self.world.config, &new, Actor::User)
            .unwrap()
            .id;
        self.session(slug, Role::Worker, Some(id));
        id
    }

    fn request(&mut self, session: &str, role: Role, method: &str, params: &Value) -> Value {
        let env = Env {
            home: &self.world.home,
            config: &self.world.config,
            host: &self.world.host,
            exe: Path::new("S:/no-such/headwork.exe"),
            actor: Actor::User,
        };
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let identity = Identity::recorded(session, role);
        Server::new(&mut self.store, env, &self.git, identity)
            .handle(&message)
            .unwrap()["result"]
            .clone()
    }

    fn lists(&mut self, session: &str, role: Role) -> bool {
        self.request(session, role, "tools/list", &json!({}))["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "release")
    }

    /// Calls the tool: what it answered and the arguments of the command it started, when it got that far (the program
    /// does not exist, so the start itself fails).
    fn call(&mut self, session: &str, role: Role, args: &Value) -> (String, Option<Value>) {
        let mark = self.world.events().last().map_or(0, |event| event.id);
        let answer = self.request(
            session,
            role,
            "tools/call",
            &json!({ "name": "release", "arguments": args }),
        );
        let text = answer["content"][0]["text"].as_str().unwrap().to_owned();
        let started = self
            .world
            .events()
            .into_iter()
            .find(|event| event.id > mark && event.kind == "release-asked")
            .map(|event| event.data["args"].clone());
        (text, started)
    }

    fn log(&self, task: Option<TaskId>, session: &str, kind: &str, data: &Value) {
        self.store
            .append_event(Actor::Hook, task, Some(session), kind, data)
            .unwrap();
    }
}

#[test]
fn the_desk_and_the_console_release_on_the_users_words_only() {
    let mut s = Sessions::new();
    for (session, role) in [("desk", Role::Desk), ("console", Role::Console)] {
        assert!(s.lists(session, role), "{session} has the tool");
        let (text, started) = s.call(session, role, &json!({}));
        assert!(started.is_none(), "{session} without a prompt: {text}");
        s.log(None, session, "prompt", &json!({}));
        let (_, started) = s.call(session, role, &json!({}));
        assert_eq!(
            started,
            Some(json!(["release", "--by", session])),
            "{session} after a typed prompt"
        );
        let (_, started) = s.call(session, role, &json!({ "update": false }));
        assert_eq!(
            started,
            Some(json!(["release", "--by", session, "--no-update"])),
            "{session}: release only"
        );
        for other in [
            json!({ "notification": true }),
            json!({ "cross_session": true }),
        ] {
            s.log(None, session, "prompt", &other);
            let (text, started) = s.call(session, role, &json!({}));
            assert!(started.is_none(), "{session} after {other}");
            assert!(text.contains("let the user ask"), "{text}");
        }
    }
}

#[test]
fn a_worker_releases_once_for_each_allow_answer() {
    let mut s = Sessions::new();
    let task = s.worker("headwork", "sand", "code", TaskShape::Lead);
    let worker = |s: &mut Sessions| s.call("sand", Role::Worker, &json!({}));
    assert!(s.lists("sand", Role::Worker), "listed");
    s.log(Some(task), "sand", "prompt", &json!({}));
    let (text, started) = worker(&mut s);
    assert!(
        started.is_none() && text.contains("`Allow`") && text.contains(COMMAND),
        "a typed prompt is not the ask: {text}"
    );
    s.store
        .allow_user_only(task, "sand", "scripts/publish.sh", Actor::User)
        .unwrap();
    assert!(worker(&mut s).1.is_none(), "another command's answer");
    s.store
        .allow_user_only(task, "sand", COMMAND, Actor::User)
        .unwrap();
    let want = json!(["release", "--by", "worker", "--task", task.0.to_string()]);
    assert_eq!(worker(&mut s).1, Some(want.clone()), "allowed");
    s.log(Some(task), "sand", "release-refused", &json!({}));
    assert_eq!(
        worker(&mut s).1,
        Some(want.clone()),
        "a release refused before its dispatch leaves the answer"
    );
    let held = HomeLock::try_take(&s.world.home, LOCK_FILE)
        .unwrap()
        .unwrap();
    let (text, started) = worker(&mut s);
    assert!(
        started.is_none() && text.contains("already running"),
        "{text}"
    );
    drop(held);
    s.log(Some(task), "sand", EVENT_RELEASE_TRIGGERED, &json!({}));
    assert!(worker(&mut s).1.is_none(), "one answer, one release");
    s.store
        .allow_user_only(task, "sand", COMMAND, Actor::User)
        .unwrap();
    assert_eq!(worker(&mut s).1, Some(want), "a new answer, a new release");
}

#[test]
fn only_plain_tasks_of_the_released_project_have_the_tool() {
    let mut s = Sessions::new();
    let lead = s.worker("headwork", "lead", "code", TaskShape::Lead);
    let part = TaskShape::Part { parent: lead };
    for (project, slug, kind, shape) in [
        ("other", "elsewhere", "code", TaskShape::Lead),
        ("headwork", "lead-part", "code", part),
        ("headwork", "lead-review", "review", part),
        ("headwork", "explorer", "explore", TaskShape::Lead),
    ] {
        let task = s.worker(project, slug, kind, shape);
        s.store
            .allow_user_only(task, slug, COMMAND, Actor::User)
            .unwrap();
        assert!(!s.lists(slug, Role::Worker), "{slug} does not see it");
        let (text, started) = s.call(slug, Role::Worker, &json!({}));
        assert!(started.is_none(), "{slug}: {text}");
    }
}
