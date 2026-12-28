//! Spawn → park → resume against the fake host, a temporary home, a temporary git repo, and sleeper processes standing
//! in for `claude` and for long jobs.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use common::git;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use headwork::home::Home;
use headwork::ops::Env;
#[cfg(windows)]
use headwork::ops::jobs::start;
use headwork::ops::jobs::{Registration, register, stop};
use headwork::ops::launch::{StartMode, claude_command, first_prompt};
use headwork::ops::park::{ParkOptions, RecapSource, park};
use headwork::ops::recap::mechanical;
use headwork::ops::resume::{ResumeOptions, TaskOutcome, last_mode, resume};
use headwork::ops::spawn::{Outcome, SpawnRequest, pump, spawn_shaped};
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::host::{SurfaceState, TerminalHost, WorkspaceId};
use headwork_adapters::proc::is_alive;
use headwork_core::config::ParkPolicy;
use headwork_core::lifecycle::SessionFacts;
use headwork_core::{
    Actor, AskKind, Config, JobMove, JobState, MachineMode, Model, ParkCause, PermissionMode,
    ProjectName, RecapKind, Slug, TaskRequest, TaskShape, TaskState, Trigger,
};
#[cfg(windows)]
use headwork_store::JobRow;
use headwork_store::{EVENT_TOOL, EventFilter, NewAsk, NewRecap, NewTask, PrSeen, Store, Task};

const EXE: &str = "S:/bin/headwork.exe";
const SLEEPER_ROLE: &str = "HEADWORK_PARK_ROLE";

struct World {
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
    children: Vec<Child>,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

impl Drop for World {
    fn drop(&mut self) {
        for child in &mut self.children {
            drop(child.kill());
            drop(child.wait());
        }
    }
}

fn world() -> World {
    world_with("")
}

fn world_with(extra: &str) -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo_with_tracked_file(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\n\n[watch]\nexit_grace_s = 1\n{extra}"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n\nSay ready.\n").unwrap();
    World {
        dir,
        home,
        config,
        store,
        host: FakeHost::new(),
        brief,
        children: Vec::new(),
    }
}

macro_rules! env {
    ($w:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new(EXE),
            actor: Actor::User,
        }
    };
}

impl World {
    fn sleeper(&mut self) -> u32 {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "helper_sleeper",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(SLEEPER_ROLE, "sleeper")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        self.children.push(child);
        pid
    }

    fn working(&mut self, slug: &str) -> (Task, String, u32) {
        let request = SpawnRequest {
            holds: headwork_core::backlog::TaskHolds::default(),
            request: TaskRequest {
                project: ProjectName::new("demo").unwrap(),
                slug: Slug::new(slug).unwrap(),
                kind: "task".to_owned(),
                model: Some(Model::Haiku),
                effort: None,
                in_main: false,
                keep: false,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief: &self.brief,
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            epic: None,
        };
        let env = env!(self);
        let task = spawn_shaped(&mut self.store, &env, &request, TaskShape::Lead)
            .unwrap()
            .0;
        let pid = self.sleeper();
        let session = self.store.session_of(task.id).unwrap().unwrap();
        self.store
            .session_launched(&session.id, pid, pid, "job")
            .unwrap();
        self.store
            .transition(
                task.id,
                &Trigger::SessionStarted(SessionFacts {
                    session_matches: true,
                    launcher_alive: true,
                }),
                Actor::Hook,
            )
            .unwrap();
        (self.store.task(task.id).unwrap(), session.id, pid)
    }

    fn part(&mut self, lead: &Task, part: &str) -> (Task, String, u32) {
        let new = NewTask {
            loop_spec: None,
            request: TaskRequest {
                project: ProjectName::new("demo").unwrap(),
                slug: Slug::new(format!("{}-{part}", lead.slug())).unwrap(),
                kind: "task".to_owned(),
                model: Some(Model::Haiku),
                effort: None,
                in_main: false,
                keep: false,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: self.brief.display().to_string(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: TaskShape::Part { parent: lead.id },
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        let task = self
            .store
            .create_task(&self.config, &new, Actor::Worker)
            .unwrap();
        let env = env!(self);
        pump(&mut self.store, &env).unwrap();
        self.launched(task.id)
    }

    fn launched(&mut self, id: headwork_store::TaskId) -> (Task, String, u32) {
        let pid = self.sleeper();
        let session = self.store.session_of(id).unwrap().unwrap();
        self.store
            .session_launched(&session.id, pid, pid, "job")
            .unwrap();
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
        (self.store.task(id).unwrap(), session.id, pid)
    }

    fn crash(&mut self, task: &Task, pid: u32) {
        self.store
            .transition(
                task.id,
                &Trigger::ProcessLost {
                    machine: MachineMode::Normal,
                },
                Actor::Tick,
            )
            .unwrap();
        assert!(
            headwork_adapters::proc::kill_tree(pid).unwrap(),
            "the sleeper is ended"
        );
        common::wait_gone(pid);
    }

    fn state(&self, task: &Task) -> TaskState {
        self.store.task(task.id).unwrap().state
    }
}

fn dead(pid: u32) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if !is_alive(pid).unwrap() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

const fn quick(deadline_ms: u64) -> ParkOptions {
    ParkOptions {
        deadline: Duration::from_millis(deadline_ms),
        poll: Duration::from_millis(50),
    }
}

fn job(label: &str, policy: ParkPolicy, pid: u32, checkpoint: Option<&Path>) -> Registration {
    Registration {
        label: label.to_owned(),
        argv: vec![
            std::env::current_exe().unwrap().display().to_string(),
            "--exact".to_owned(),
            "helper_sleeper".to_owned(),
            "--ignored".to_owned(),
        ],
        cwd: None,
        pid: Some(pid),
        park_policy: Some(policy),
        checkpoint_path: checkpoint.map(|p| p.display().to_string()),
        restart: None,
        gate: None,
    }
}

fn claude_dir_with(w: &World, sessions: &[&str]) -> PathBuf {
    let dir = w.dir.path().join("claude");
    let projects = dir.join("projects").join("S--demo");
    std::fs::create_dir_all(&projects).unwrap();
    for id in sessions {
        std::fs::write(projects.join(format!("{id}.jsonl")), "{}\n").unwrap();
    }
    dir
}

#[test]
#[ignore = "a helper started by the park tests"]
fn helper_sleeper() {
    if std::env::var_os(SLEEPER_ROLE).is_some() {
        std::thread::sleep(Duration::from_secs(120));
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario from spawn to resume reads best in one piece"
)]
fn spawn_park_resume_round_trip() {
    let mut w = world();
    let (sand, sand_session, sand_pid) = w.working("sand");
    let (mist, mist_session, mist_pid) = w.working("mist");
    std::fs::write(
        w.dir.path().join("demo-sand").join("tracked.txt"),
        "changed\n",
    )
    .unwrap();
    w.store
        .open_ask(
            &NewAsk {
                task_id: Some(mist.id),
                session_id: Some(mist_session.clone()),
                kind: AskKind::Question,
                question: "Ship it?".to_owned(),
                options: vec!["Ship (Recommended)".to_owned(), "Hold".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    w.store
        .transition(mist.id, &Trigger::AskOpened, Actor::Hook)
        .unwrap();

    let checkpoint = w.dir.path().join("checkpoint.json");
    std::fs::write(&checkpoint, "{}").unwrap();
    let train_pid = w.sleeper();
    let render_pid = w.sleeper();
    let env = env!(w);
    let train = register(
        &mut w.store,
        &env,
        &sand,
        &sand_session,
        &job(
            "train",
            ParkPolicy::Checkpoint,
            train_pid,
            Some(&checkpoint),
        ),
    )
    .unwrap();
    let render = register(
        &mut w.store,
        &env,
        &sand,
        &sand_session,
        &job("render", ParkPolicy::Rerun, render_pid, None),
    )
    .unwrap();

    let home = w.home.clone();
    let writer_task = sand.id;
    let sand_session_id = sand_session.clone();
    let checkpoint_file = checkpoint;
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(&checkpoint_file, "{\"stage\":2}").unwrap();
        let mut store = home.open_store().unwrap();
        store
            .add_recap(
                &NewRecap {
                    task_id: Some(writer_task),
                    session_id: Some(&sand_session_id),
                    kind: RecapKind::Session,
                    body: "Rendering stage 2; next: compare the clips.",
                },
                Actor::Worker,
            )
            .unwrap();
    });
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(20_000)).unwrap();
    writer.join().unwrap();

    assert!(report.safe_to_restart, "{report:?}");
    assert_eq!(
        w.store.machine_mode().unwrap(),
        MachineMode::Parked,
        "machine"
    );
    assert_eq!(w.state(&sand), TaskState::Parked, "sand");
    assert_eq!(w.state(&mist), TaskState::Parked, "mist");
    let by_name = |name: &str| report.sessions.iter().find(|s| s.name == name).unwrap();
    assert_eq!(
        by_name("demo-sand").recap,
        RecapSource::Session,
        "own recap"
    );
    assert!(by_name("demo-sand").snapshot.is_some(), "dirty tree saved");
    assert_eq!(
        by_name("demo-mist").recap,
        RecapSource::Mechanical,
        "blocked session"
    );
    assert_eq!(
        by_name("demo-mist").open_question.as_deref(),
        Some("Ship it?")
    );
    let handoff = std::fs::read_to_string(w.home.handoff_path(&sand.name)).unwrap();
    assert!(
        handoff.contains("compare the clips") && handoff.contains("tracked.txt"),
        "{handoff}"
    );
    let mist_handoff = std::fs::read_to_string(w.home.handoff_path(&mist.name)).unwrap();
    assert!(
        mist_handoff.contains("ask this again after the resume: Ship it?"),
        "{mist_handoff}"
    );
    assert!(dead(sand_pid) && dead(mist_pid), "sessions ended");
    assert!(dead(train_pid) && dead(render_pid), "jobs stopped");
    assert_eq!(
        w.store.job(train.id).unwrap().unwrap().state,
        JobState::Parked,
        "train"
    );
    assert!(
        w.store
            .job(train.id)
            .unwrap()
            .unwrap()
            .note
            .unwrap()
            .contains("fresh checkpoint"),
        "stopped after the checkpoint, not at the deadline"
    );
    assert_eq!(
        w.store.job(render.id).unwrap().unwrap().state,
        JobState::Parked,
        "render"
    );
    let calls = w.host.calls();
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("send ") && c.contains("recap")),
        "{calls:?}"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("send ") && !c.ends_with(" /exit"))
            .count(),
        1,
        "blocked session not nudged"
    );
    assert!(
        w.store.waiting_questions(mist.id).unwrap().is_empty(),
        "ask superseded"
    );
    let refused = {
        let env = env!(w);
        spawn_shaped(
            &mut w.store,
            &env,
            &SpawnRequest {
                holds: headwork_core::backlog::TaskHolds::default(),
                request: TaskRequest {
                    project: ProjectName::new("demo").unwrap(),
                    slug: Slug::new("late").unwrap(),
                    kind: "task".to_owned(),
                    model: None,
                    effort: None,
                    in_main: false,
                    keep: false,
                    close: headwork_core::CloseMode::Confirm,
                    review: None,
                    decision: None,
                    merge: headwork_core::MergeMode::Ask,
                },
                brief: &w.brief,
                depends_on: None,
                permission_mode: PermissionMode::Auto,
                epic: None,
            },
            TaskShape::Lead,
        )
    };
    assert!(refused.is_err(), "no spawn while parked");

    let restored = w.host.add_restored_surface("demo");
    w.host.add_state(SurfaceState {
        surface: restored.clone(),
        state: "idle".to_owned(),
        session_id: Some(sand_session.clone()),
        blocked_reason: None,
    });
    let claude_dir = claude_dir_with(&w, &[&sand_session]);
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    std::fs::write(w.home.claude_json(), "{}").unwrap();
    let env = env!(w);
    let resumed = resume(&mut w.store, &env, &opts).unwrap();
    assert_eq!(
        w.store.machine_mode().unwrap(),
        MachineMode::Normal,
        "machine"
    );
    let main_key =
        headwork_adapters::trust::project_key(&w.dir.path().join("demo").display().to_string());
    assert!(
        headwork_adapters::trust::is_trusted(w.home.claude_json(), &main_key).unwrap(),
        "resume trusts the main checkout again before the panes open"
    );
    assert!(
        w.host
            .calls()
            .contains(&format!("close-surface {restored}")),
        "the pane the host restored by itself is closed first: {:?}",
        w.host.calls()
    );
    assert_eq!(w.state(&sand), TaskState::Spawning, "sand relaunching");
    let outcome = |name: &str| resumed.tasks.iter().find(|t| t.name == name).unwrap();
    assert!(
        matches!(outcome("demo-sand").outcome, TaskOutcome::Fresh { .. }),
        "{resumed:?}"
    );
    assert!(
        matches!(&outcome("demo-mist").outcome, TaskOutcome::Fresh { surface, .. } if !surface.is_empty()),
        "{resumed:?}"
    );
    assert!(
        outcome("demo-mist")
            .open_question
            .as_deref()
            .is_some_and(|q| q.starts_with("Ship it?")),
        "{resumed:?}"
    );
    let panes: Vec<String> = w
        .host
        .panes()
        .unwrap()
        .into_iter()
        .filter(|p| p.running)
        .map(|p| p.command)
        .collect();
    assert!(
        panes
            .iter()
            .any(|c| c.contains("--fresh") && c.contains(&format!("--task {}", sand.id))),
        "{panes:?}"
    );
    assert!(
        panes
            .iter()
            .any(|c| c.contains("--fresh") && c.contains(&format!("--task {}", mist.id))),
        "{panes:?}"
    );
    assert_eq!(resumed.jobs.len(), 2, "{resumed:?}");
    for id in [train.id, render.id] {
        let row = w.store.job(id).unwrap().unwrap();
        assert_eq!(row.state, JobState::Running, "restarted");
        assert!(
            row.pid
                .is_some_and(|pid| pid != train_pid && pid != render_pid),
            "a new process"
        );
    }
    let summary = std::fs::read_to_string(&resumed.summary).unwrap();
    assert!(
        summary.contains("demo-sand") && summary.contains("Ship it?") && summary.contains("train"),
        "{summary}"
    );
    let parks = w.store.current_park().unwrap().unwrap();
    assert!(
        parks.resumed_at.is_some() && parks.recap_path.is_some(),
        "park closed out"
    );

    let session = w.store.session_of(sand.id).unwrap().unwrap();
    assert_ne!(session.id, sand_session, "a new conversation");
    let task = w.store.task(sand.id).unwrap();
    let command = claude_command(
        &w.home,
        &w.config,
        &task,
        &session,
        &w.dir.path().join("demo-sand"),
        Path::new(EXE),
        StartMode::Fresh { crash: false },
    )
    .unwrap();
    let args: Vec<String> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args.first().map(String::as_str),
        Some("--session-id"),
        "{args:?}"
    );
    assert_eq!(args.get(1), Some(&session.id), "{args:?}");
    assert!(args.last().unwrap().contains("new session"), "{args:?}");
    assert!(args.last().unwrap().contains("handoffs"), "{args:?}");
    assert_ne!(
        mist_session,
        w.store.session_of(mist.id).unwrap().unwrap().id,
        "a new conversation"
    );
}

#[test]
fn the_deadline_forces_a_mechanical_recap_and_a_job_left_running_is_reported() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let checkpoint = w.dir.path().join("checkpoint.json");
    std::fs::write(&checkpoint, "{}").unwrap();
    let train_pid = w.sleeper();
    let publish_pid = w.sleeper();
    let env = env!(w);
    let train = register(
        &mut w.store,
        &env,
        &sand,
        &session,
        &job(
            "train",
            ParkPolicy::Checkpoint,
            train_pid,
            Some(&checkpoint),
        ),
    )
    .unwrap();
    let publish = register(
        &mut w.store,
        &env,
        &sand,
        &session,
        &job("publish", ParkPolicy::Finish, publish_pid, None),
    )
    .unwrap();
    let report = park(&mut w.store, &env, quick(400)).unwrap();
    assert!(!report.safe_to_restart, "a job is left running: {report:?}");
    assert_eq!(
        report.sessions[0].recap,
        RecapSource::Mechanical,
        "no recap in time"
    );
    assert_eq!(w.state(&sand), TaskState::Parked, "forced");
    let train = w.store.job(train.id).unwrap().unwrap();
    assert!(train.note.unwrap().contains("deadline"), "lost work noted");
    assert!(dead(train_pid), "stopped");
    let publish = w.store.job(publish.id).unwrap().unwrap();
    assert_eq!(publish.state, JobState::Running, "left running");
    assert!(is_alive(publish_pid).unwrap(), "still alive");
    assert!(
        report
            .jobs
            .iter()
            .any(|j| j.label == "publish" && j.left_running),
        "{report:?}"
    );
    let again = park(&mut w.store, &env, quick(100));
    assert!(again.is_err(), "already parked");
}

#[test]
fn a_crash_resumes_by_hand_but_waits_for_the_host_at_logon() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    w.store
        .transition(
            sand.id,
            &Trigger::ProcessLost {
                machine: MachineMode::Normal,
            },
            Actor::Tick,
        )
        .unwrap();
    assert!(headwork_adapters::proc::kill_tree(pid).unwrap());
    common::wait_gone(pid);
    let claude_dir = claude_dir_with(&w, &[&session]);
    let env = env!(w);
    let logon = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir.clone(),
    };
    let report = resume(&mut w.store, &env, &logon).unwrap();
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Skipped { .. }),
        "{report:?}"
    );
    assert_eq!(
        w.state(&sand),
        TaskState::Interrupted,
        "left until the user resumes by hand"
    );
    let by_hand = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let env = env!(w);
    let report = resume(&mut w.store, &env, &by_hand).unwrap();
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Fresh { .. }),
        "{report:?}"
    );
    assert!(
        std::fs::read_to_string(&report.summary)
            .unwrap()
            .contains("crash"),
        "the summary says it was a crash"
    );
    assert!(
        panes_of(&w)
            .iter()
            .any(|c| c.contains("--fresh") && c.contains("--crash")),
        "{:?}",
        panes_of(&w)
    );
    let handoff =
        std::fs::read_to_string(w.home.handoff_path(&w.store.task(sand.id).unwrap().name)).unwrap();
    assert!(
        handoff.contains("resumed after a crash") && handoff.contains("mechanical recap"),
        "a crash leaves no handoff, so resume writes one: {handoff}"
    );
}

fn panes_of(w: &World) -> Vec<String> {
    w.host
        .panes()
        .unwrap()
        .into_iter()
        .map(|p| p.command)
        .collect()
}

#[test]
fn resume_refuses_while_a_park_runs() {
    let mut w = world();
    w.working("sand");
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    let env = env!(w);
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: w.dir.path().join("claude"),
    };
    assert!(
        resume(&mut w.store, &env, &opts).is_err(),
        "a park is running"
    );
}

impl World {
    fn seen_in(&self, workspace: &str, session: &str) -> String {
        let surface = self.host.add_restored_surface(workspace);
        self.host.add_state(SurfaceState {
            surface: surface.clone(),
            state: "idle".to_owned(),
            session_id: Some(session.to_owned()),
            blocked_reason: None,
        });
        surface.to_string()
    }
}

impl World {
    /// A crashed task whose conversation the host runs again outside headwork in the surface returned, as a host may after a
    /// reboot with a plain `claude --resume <id>`.
    fn unmanaged_session(&mut self) -> (String, String) {
        let (task, id, pid) = self.working("sand");
        self.crash(&task, pid);
        let surface = self.seen_in("Workspace 1", &id);
        (id, surface)
    }

    fn events_of(&self, kind: &str) -> usize {
        self.store
            .events(EventFilter {
                task: None,
                limit: 500,
            })
            .unwrap()
            .iter()
            .filter(|event| event.kind == kind)
            .count()
    }
}

const LEADS: &str = "\n[leads]\nenabled = true\n";

fn workspace_of(w: &World, task: &Task) -> String {
    w.store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_workspace
        .unwrap()
}

#[test]
fn resume_brings_each_lead_back_before_its_parts_and_the_parts_become_tabs_again() {
    let mut w = world_with(LEADS);
    let (lead, lead_session, lead_pid) = w.working("plan");
    let (review, review_session, review_pid) = w.part(&lead, "review");
    let (render, render_session, render_pid) = w.part(&lead, "render");
    w.crash(&render, render_pid);
    w.crash(&review, review_pid);
    w.crash(&lead, lead_pid);
    let old = workspace_of(&w, &lead);
    w.host.close_workspace(&WorkspaceId(old.clone())).unwrap();
    let claude_dir = claude_dir_with(&w, &[&lead_session, &review_session, &render_session]);
    let env = env!(w);
    let report = resume(
        &mut w.store,
        &env,
        &ResumeOptions {
            logon: false,
            wait_for_host: Duration::ZERO,
            claude_dir,
        },
    )
    .unwrap();
    let order: Vec<&str> = report.tasks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        order,
        ["demo-plan", "demo-plan-review", "demo-plan-render"],
        "the lead first, then its parts in the order they were made: {report:?}"
    );
    assert!(
        report
            .tasks
            .iter()
            .all(|t| matches!(t.outcome, TaskOutcome::Fresh { .. })),
        "{report:?}"
    );
    let workspace = workspace_of(&w, &lead);
    assert_ne!(workspace, old, "the lead opened its workspace again");
    assert_eq!(workspace_of(&w, &review), workspace, "a tab of it");
    assert_eq!(workspace_of(&w, &render), workspace, "a tab of it");
    let created = w
        .host
        .calls()
        .iter()
        .filter(|c| c.starts_with("new-workspace "))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        created,
        ["new-workspace plan", "new-workspace plan"],
        "only the lead makes a workspace, at spawn and at resume"
    );
}

/// Crashes a lead, applies `damage` to its recorded workspace, resumes it, checks that it started, and returns the
/// workspace before and after.
fn resumed_after(damage: impl FnOnce(&FakeHost, &WorkspaceId)) -> (String, String) {
    let mut w = world_with(LEADS);
    let (lead, lead_session, lead_pid) = w.working("plan");
    w.crash(&lead, lead_pid);
    let old = workspace_of(&w, &lead);
    damage(&w.host, &WorkspaceId(old.clone()));
    let claude_dir = claude_dir_with(&w, &[&lead_session]);
    let env = env!(w);
    let report = resume(
        &mut w.store,
        &env,
        &ResumeOptions {
            logon: false,
            wait_for_host: Duration::ZERO,
            claude_dir,
        },
    )
    .unwrap();
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Fresh { .. }),
        "{report:?}"
    );
    let new = workspace_of(&w, &lead);
    (old, new)
}

#[test]
fn a_recorded_workspace_without_a_terminal_is_not_resumed_into() {
    let (old, new) = resumed_after(FakeHost::strand);
    assert_ne!(new, old, "a new workspace");
}

#[test]
fn a_recorded_workspace_whose_surfaces_cannot_be_listed_is_resumed_into() {
    let (old, new) = resumed_after(|host, workspace| {
        host.strand(workspace);
        host.fail_surfaces(workspace);
    });
    assert_eq!(new, old, "nothing is known, so nothing changes");
}

#[test]
fn a_part_whose_lead_does_not_come_back_waits_for_it() {
    let mut w = world_with(LEADS);
    let (lead, lead_session, lead_pid) = w.working("plan");
    let (review, review_session, review_pid) = w.part(&lead, "review");
    w.crash(&review, review_pid);
    w.crash(&lead, lead_pid);
    std::fs::remove_dir_all(w.dir.path().join("demo-plan")).unwrap();
    let claude_dir = claude_dir_with(&w, &[&lead_session, &review_session]);
    let env = env!(w);
    let report = resume(
        &mut w.store,
        &env,
        &ResumeOptions {
            logon: false,
            wait_for_host: Duration::ZERO,
            claude_dir,
        },
    )
    .unwrap();
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Failed { .. }),
        "the lead's folder is gone: {report:?}"
    );
    assert!(
        matches!(&report.tasks[1].outcome, TaskOutcome::Skipped { reason } if reason.contains("demo-plan")),
        "{report:?}"
    );
    assert_eq!(w.state(&review), TaskState::Interrupted, "it waits");
}

/// A transcript that switched from `auto` to `plan` by shift+tab, then quoted a mode inside a tool result.
const PLAN_TRANSCRIPT: &str = concat!(
    r#"{"type":"permission-mode","permissionMode":"auto","sessionId":"s"}"#,
    "
",
    r#"{"type":"user","message":{"role":"user","content":"go"},"permissionMode":"auto"}"#,
    "
",
    r#"{"type":"permission-mode","permissionMode":"plan","sessionId":"s"}"#,
    "
",
    r#"{"type":"assistant","message":{"content":"\"permissionMode\":\"default\""}}"#,
    "
",
);

fn transcript(claude_dir: &Path, session: &str, text: &str) {
    std::fs::write(
        claude_dir
            .join("projects")
            .join("S--demo")
            .join(format!("{session}.jsonl")),
        text,
    )
    .unwrap();
}

fn launch_args(w: &World, task: &Task, mode: StartMode) -> Vec<String> {
    let task = w.store.task(task.id).unwrap();
    let session = w.store.session_of(task.id).unwrap().unwrap();
    claude_command(
        &w.home,
        &w.config,
        &task,
        &session,
        &w.dir.path().join("demo-sand"),
        Path::new(EXE),
        mode,
    )
    .unwrap()
    .get_args()
    .map(|a| a.to_string_lossy().into_owned())
    .collect()
}

fn mode_flag(args: &[String]) -> Option<&str> {
    args.windows(2)
        .find(|pair| pair[0] == "--permission-mode")
        .map(|pair| pair[1].as_str())
}

#[test]
fn the_last_top_level_mode_of_a_transcript_counts() {
    let cases: &[(&str, Option<PermissionMode>)] = &[
        (PLAN_TRANSCRIPT, Some(PermissionMode::Plan)),
        ("", None),
        (
            "{}
", None,
        ),
        (
            "not json \"permissionMode\"
",
            None,
        ),
        (
            concat!(
                r#"{"type":"permission-mode","permissionMode":"auto"}"#,
                "
",
                r#"{"type":"permission-mode","permissionMode":"bypassPermissions"}"#,
                "
"
            ),
            None,
        ),
        (
            concat!(
                r#"{"type":"permission-mode","permissionMode":"plan"}"#,
                "
",
                r#"{"type":"user","permissionMode":"acceptEdits"}"#,
                "
"
            ),
            Some(PermissionMode::AcceptEdits),
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(last_mode(text), *expected, "{text}");
    }
}

#[test]
fn a_resumed_worker_starts_in_the_mode_its_transcript_last_records() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    w.crash(&sand, pid);
    assert_eq!(
        mode_flag(&launch_args(&w, &sand, StartMode::New)),
        Some("auto"),
        "spawned in the task's mode"
    );
    let claude_dir = claude_dir_with(&w, &[&session]);
    transcript(&claude_dir, &session, PLAN_TRANSCRIPT);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let report = resume(&mut w.store, &env, &opts).unwrap();
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Fresh { .. }),
        "{report:?}"
    );
    let row = w.store.session_of(sand.id).unwrap().unwrap();
    assert_ne!(row.id, session, "a new conversation");
    assert_eq!(row.permission_mode, Some(PermissionMode::Plan), "recorded");
    assert_eq!(
        mode_flag(&launch_args(&w, &sand, StartMode::Fresh { crash: true })),
        Some("plan"),
        "back in the mode it was left in"
    );
    assert_eq!(w.events_of("session-mode"), 1, "the change is logged");
}

#[test]
fn a_resumed_worker_keeps_the_name_its_task_started_with() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    assert_eq!(
        w.store.session_of(sand.id).unwrap().unwrap().rc_name,
        "sand",
        "a new spawn shows the slug"
    );
    rusqlite::Connection::open(w.home.root().join("state.db"))
        .unwrap()
        .execute(
            "UPDATE sessions SET rc_name = 'demo-sand' WHERE id = ?1",
            [&session],
        )
        .unwrap();
    w.crash(&sand, pid);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[]),
    };
    resume(&mut w.store, &env, &opts).unwrap();
    let row = w.store.session_of(sand.id).unwrap().unwrap();
    assert_ne!(row.id, session, "a new conversation");
    assert_eq!(row.rc_name, "demo-sand", "the old name carries over");
}

#[test]
fn a_worker_whose_transcript_is_gone_comes_back_in_the_mode_its_hooks_reported() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    w.store
        .set_session_mode(&session, PermissionMode::AcceptEdits, Actor::Hook)
        .unwrap();
    w.crash(&sand, pid);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[]),
    };
    let report = resume(&mut w.store, &env, &opts).unwrap();
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Fresh { .. }),
        "{report:?}"
    );
    let row = w.store.session_of(sand.id).unwrap().unwrap();
    assert_ne!(row.id, session, "a new conversation");
    assert_eq!(
        mode_flag(&launch_args(&w, &sand, StartMode::Fresh { crash: true })),
        Some("acceptEdits"),
        "the new conversation keeps the mode"
    );
}

fn record_reused(store: &mut Store, session: &str, launcher: u32, claude: u32) {
    let earlier = |pid: u32| {
        headwork_adapters::proc::identify(pid).map(|now| headwork_core::process::ProcessIdentity {
            started: now.started - 3600,
            ..now
        })
    };
    let (launcher_identity, claude_identity) = (earlier(launcher), earlier(claude));
    store
        .session_launched_identified(
            session,
            headwork_store::Launched {
                pid: launcher,
                identity: launcher_identity.as_ref(),
            },
            headwork_store::Launched {
                pid: claude,
                identity: claude_identity.as_ref(),
            },
            "job",
        )
        .unwrap();
}

#[test]
fn park_leaves_a_program_that_took_a_sessions_pid_over_alone() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    record_reused(&mut w.store, &session, pid, pid);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    assert_eq!(w.state(&sand), TaskState::Parked, "parked");
    assert!(
        is_alive(pid).unwrap(),
        "the program holding the pid runs on"
    );
    let reused = w
        .store
        .events(EventFilter {
            task: Some(sand.id),
            limit: 200,
        })
        .unwrap()
        .iter()
        .filter(|e| e.kind == "pid-reused")
        .count();
    assert!(reused >= 1, "logged");
}

#[test]
fn park_leaves_a_pane_alone_that_the_host_numbered_again_for_another_task() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let (row, _) = w.store.session(&session).unwrap().unwrap();
    w.host.reset_numbering("elsewhere");
    let (rock, _, _) = w.working("rock");
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE sessions SET host_workspace = ?1, host_surface = ?2 WHERE id = ?3",
            rusqlite::params![row.host_workspace, row.host_surface, session],
        )
        .unwrap();
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    let skipped = |task: &Task| {
        w.store
            .events(EventFilter {
                task: Some(task.id),
                limit: 300,
            })
            .unwrap()
            .iter()
            .filter(|event| event.kind == "stale-place-skipped")
            .count()
    };
    assert_eq!(skipped(&sand), 1, "sand's recorded surface is rock's now");
    assert_eq!(skipped(&rock), 0, "rock's own surface is closed as always");
}

fn plain_task(w: &mut World, slug: &str) -> Task {
    let new = NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "task".to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: w.brief.display().to_string(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    w.store.create_task(&w.config, &new, Actor::User).unwrap()
}

fn add_recap(w: &mut World, task: &Task, kind: RecapKind, body: &str) {
    w.store
        .add_recap(
            &NewRecap {
                task_id: Some(task.id),
                session_id: None,
                kind,
                body,
            },
            Actor::Worker,
        )
        .unwrap();
}

fn resume_by_hand(w: &mut World, sessions: &[&str]) {
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(w, sessions),
    };
    let env = env!(w);
    resume(&mut w.store, &env, &opts).unwrap();
}

#[test]
fn a_resume_keeps_a_handoff_a_park_wrote() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    let path = w.home.handoff_path(&sand.name);
    std::fs::write(&path, "KEPT AS WRITTEN\n").unwrap();
    resume_by_hand(&mut w, &[&session]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "KEPT AS WRITTEN\n");
}

#[test]
fn a_resume_builds_a_missing_handoff_from_the_sessions_own_recap_and_the_facts() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    let path = w.home.handoff_path(&sand.name);
    std::fs::remove_file(&path).unwrap();
    add_recap(
        &mut w,
        &sand,
        RecapKind::Session,
        "Rendering stage 3; next: compare.",
    );
    resume_by_hand(&mut w, &[&session]);
    let handoff = std::fs::read_to_string(&path).unwrap();
    let own = handoff.find("# Your own recap").unwrap();
    let body = handoff.find("Rendering stage 3; next: compare.").unwrap();
    let facts = handoff.find("resumed with no recap on file").unwrap();
    assert!(own < body && body < facts, "{handoff}");
    assert!(
        handoff.contains("- branch: ") && handoff.contains("- last report: "),
        "{handoff}"
    );
}

#[test]
fn after_a_crash_the_handoff_holds_the_session_recap_even_when_an_interrupted_one_is_newer() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    add_recap(
        &mut w,
        &sand,
        RecapKind::Session,
        "SESSION BODY: next is the render.",
    );
    add_recap(
        &mut w,
        &sand,
        RecapKind::Interrupted,
        "INTERRUPTED BODY mechanical",
    );
    w.crash(&sand, pid);
    resume_by_hand(&mut w, &[&session]);
    let handoff = std::fs::read_to_string(w.home.handoff_path(&sand.name)).unwrap();
    assert!(handoff.contains("# Your own recap"), "{handoff}");
    assert!(
        handoff.contains("SESSION BODY: next is the render."),
        "{handoff}"
    );
    assert!(handoff.contains("resumed after a crash"), "{handoff}");
}

#[test]
fn the_mechanical_recap_lists_prs_parts_and_jobs_and_leaves_tool_events_out_of_the_log() {
    let mut w = world_with(LEADS);
    let (lead, session, _) = w.working("lead");
    let (part, _, _) = w.part(&lead, "p");
    w.store
        .record_pr(
            lead.id,
            &PrSeen {
                repo: "o/r",
                number: 7,
                url: "https://github.com/o/r/pull/7",
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
    let checkpoint = w.dir.path().join("cp.json");
    std::fs::write(&checkpoint, "{}").unwrap();
    let pid = w.sleeper();
    let mut registration = job("train", ParkPolicy::Checkpoint, pid, Some(&checkpoint));
    registration.restart = Some(false);
    registration.cwd = Some("S:/work/dir".to_owned());
    let env = env!(w);
    register(&mut w.store, &env, &lead, &session, &registration).unwrap();
    w.store
        .append_event(
            Actor::Hook,
            Some(lead.id),
            None,
            "marker-event",
            &serde_json::json!({}),
        )
        .unwrap();
    w.store
        .append_event(
            Actor::Hook,
            Some(lead.id),
            None,
            "long-event",
            &serde_json::json!({ "note": "y".repeat(400) }),
        )
        .unwrap();
    for _ in 0..60 {
        w.store
            .append_event(
                Actor::Hook,
                Some(lead.id),
                None,
                EVENT_TOOL,
                &serde_json::json!({ "tool": "Bash" }),
            )
            .unwrap();
    }
    let lead = w.store.task(lead.id).unwrap();
    let text = mechanical(&w.store, &env, &lead, "testing").unwrap();
    assert!(text.starts_with("# Recap of demo-lead (testing)"), "{text}");
    assert!(
        text.contains("- pull request https://github.com/o/r/pull/7 (open)"),
        "{text}"
    );
    assert!(text.contains(&format!("- part {} (", part.name)), "{text}");
    assert!(text.contains("- job `train` (checkpoint, "), "{text}");
    assert!(text.contains("restart no)"), "{text}");
    assert!(text.contains("--exact helper_sleeper --ignored`"), "{text}");
    assert!(text.contains("long-event"), "{text}");
    assert!(text.contains(&format!("{}...", "y".repeat(100))), "{text}");
    assert!(!text.contains(&"y".repeat(200)), "{text}");
    assert!(
        text.contains(&format!(", checkpoint {}", checkpoint.display())),
        "{text}"
    );
    assert!(text.contains(" in S:/work/dir"), "{text}");
    assert!(
        text.contains("marker-event"),
        "the limit counts events returned, not tool events: {text}"
    );
    assert!(!text.contains(EVENT_TOOL), "{text}");
}

#[test]
fn fresh_prompts_tell_the_session_to_ask_its_open_question_again() {
    let mut w = world();
    let task = plain_task(&mut w, "sand");
    for crash in [false, true] {
        let prompt = first_prompt(&w.home, &task, StartMode::Fresh { crash });
        assert!(
            prompt.contains("ask it again with AskUserQuestion"),
            "{prompt}"
        );
        assert!(
            prompt.contains("as a new session so your context is fresh"),
            "{prompt}"
        );
        let cause = if crash { "crash" } else { "restart" };
        assert!(prompt.contains(&format!("after a {cause}")), "{prompt}");
        assert!(prompt.contains("handoffs"), "{prompt}");
    }
}

#[test]
fn a_gated_job_takes_a_free_slot_for_its_pid_and_reads_as_waiting_while_its_waiter_file_lives() {
    use headwork::ops::jobs::{claim_gate, statuses};
    use headwork_core::gate::{GateClass, Owner};

    let mut w = world();
    let slots = w.dir.path().join("slots");
    w.config.gates.dir = Some(slots.display().to_string().replace('\\', "/"));
    let (sand, session, _) = w.working("sand");
    let pid = w.sleeper();
    let mut registration = job("train", ParkPolicy::Rerun, pid, None);
    registration.gate = Some(GateClass::Gpu);
    let env = env!(w);
    let row = register(&mut w.store, &env, &sand, &session, &registration).unwrap();
    assert_eq!(row.gate, Some(GateClass::Gpu), "stored as the gate");
    assert!(row.heavy, "the older flag still reads true");

    assert_eq!(claim_gate(&env, &sand, &row), None, "a free slot is taken");
    let owner = std::fs::read_to_string(slots.join("gpu").join("slot-1").join("owner")).unwrap();
    assert!(
        owner.contains(&format!("pid={pid}")) && owner.contains("native=1"),
        "{owner}"
    );
    assert_eq!(
        claim_gate(&env, &sand, &row),
        None,
        "the pid holds one already"
    );
    assert!(!slots.join("gpu").join("slot-2").exists(), "no second slot");

    let waiting = Owner {
        pid,
        native: true,
        class: Some(GateClass::Gpu),
        task: "demo-sand".to_owned(),
        command: "train".to_owned(),
        epoch: Some(headwork_adapters::gate::epoch_now()),
        ..Owner::default()
    };
    let listed = statuses(&w.home, &w.config, vec![row.clone()]);
    assert_eq!(listed[0].waiting_for, None, "no waiter file yet");
    std::fs::write(
        slots.join("gpu").join(format!("wait-{pid}")),
        waiting.render(),
    )
    .unwrap();
    let listed = statuses(&w.home, &w.config, vec![row]);
    assert_eq!(listed[0].waiting_for, Some(GateClass::Gpu), "waiter file");
    let json = serde_json::to_value(&listed[0]).unwrap();
    assert_eq!(json["gate"], "gpu", "{json}");
    assert_eq!(json["waiting_for"], "gpu", "{json}");
}

#[test]
fn a_job_over_a_full_gate_gets_a_warning() {
    use headwork::ops::jobs::claim_gate;
    use headwork_core::gate::GateClass;

    let mut w = world();
    let slots = w.dir.path().join("slots");
    w.config.gates.dir = Some(slots.display().to_string().replace('\\', "/"));
    let (sand, session, _) = w.working("sand");
    let pids: Vec<u32> = (0..4).map(|_| w.sleeper()).collect();
    let env = env!(w);
    for (label, pid) in ["a", "b", "c"].into_iter().zip(&pids) {
        let mut registration = job(label, ParkPolicy::Rerun, *pid, None);
        registration.gate = Some(GateClass::Cpu);
        let row = register(&mut w.store, &env, &sand, &session, &registration).unwrap();
        assert_eq!(claim_gate(&env, &sand, &row), None, "{label}");
    }
    let mut registration = job("d", ParkPolicy::Rerun, pids[3], None);
    registration.gate = Some(GateClass::Cpu);
    let row = register(&mut w.store, &env, &sand, &session, &registration).unwrap();
    let warning = claim_gate(&env, &sand, &row).unwrap();
    assert!(warning.contains("runs over the cpu gate"), "{warning}");
}

#[test]
fn the_board_line_and_status_show_gate_holders_and_waiting_tasks() {
    use headwork::ops::gate::{board_line, waiting_tasks};
    use headwork::ops::status::status_waiting;
    use headwork_core::gate::{GateClass, Owner};

    let mut w = world_with(LEADS);
    let slots = w.dir.path().join("slots");
    w.config.gates.dir = Some(slots.display().to_string().replace('\\', "/"));
    assert_eq!(
        board_line(&w.home, &w.config.gates),
        None,
        "no folder, no line"
    );
    assert!(!slots.exists(), "reading never creates it");

    let (lead, _, _) = w.working("plan");
    let (part, _, _) = w.part(&lead, "render");
    let (other, _, _) = w.working("other");
    let owner = |task: &Task, command: &str| Owner {
        pid: std::process::id(),
        native: true,
        class: Some(GateClass::Cpu),
        task: task.name.to_string(),
        task_id: Some(task.id.0),
        worktree: "S:/Code/demo".to_owned(),
        command: command.to_owned(),
        started: "2026-11-26 10:00:00".to_owned(),
        epoch: None,
    };
    let write_aged = |path: &Path, owner: &Owner, age_s: u64| {
        std::fs::write(path, owner.render()).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(age_s))
            .unwrap();
    };
    let slot = slots.join("cpu").join("slot-1");
    std::fs::create_dir_all(&slot).unwrap();
    write_aged(&slot.join("owner"), &owner(&other, "cargo test"), 240);
    write_aged(
        &slots
            .join("cpu")
            .join(format!("wait-{}", std::process::id())),
        &owner(&part, "bash scripts/check.sh"),
        30,
    );

    let line = board_line(&w.home, &w.config.gates).unwrap();
    assert_eq!(
        line,
        "Gates: cpu 1/3 (demo-other cargo test 4m) \u{b7} 1 waiting \u{b7} gpu 0/2\n"
    );
    let waiting = waiting_tasks(&w.home, &w.config.gates);
    assert_eq!(waiting, vec![(part.id.0, GateClass::Cpu)]);
    let lines = status_waiting(
        &w.store,
        false,
        &headwork_core::usage::UsageConfig::default(),
        &waiting,
    )
    .unwrap();
    let find = |name: &str| lines.iter().find(|line| line.task == name).unwrap();
    assert!(
        find("demo-plan").line.ends_with("waiting for cpu"),
        "a lead rolls up its part: {}",
        find("demo-plan").line
    );
    assert_eq!(find("demo-plan").waiting_for, Some(GateClass::Cpu));
    assert!(
        !find("demo-other").line.contains("waiting for"),
        "{}",
        find("demo-other").line
    );
}

#[test]
fn a_gated_job_whose_pid_already_waits_takes_no_slot() {
    use headwork::ops::jobs::claim_gate;
    use headwork_core::gate::{GateClass, Owner};

    let mut w = world();
    let slots = w.dir.path().join("slots");
    w.config.gates.dir = Some(slots.display().to_string().replace('\\', "/"));
    let (sand, session, _) = w.working("sand");
    let pid = w.sleeper();
    let mut registration = job("render", ParkPolicy::Rerun, pid, None);
    registration.gate = Some(GateClass::Cpu);
    let env = env!(w);
    let row = register(&mut w.store, &env, &sand, &session, &registration).unwrap();
    let waiting = Owner {
        pid,
        native: true,
        class: Some(GateClass::Cpu),
        command: "render".to_owned(),
        epoch: Some(headwork_adapters::gate::epoch_now()),
        ..Owner::default()
    };
    std::fs::create_dir_all(slots.join("cpu")).unwrap();
    std::fs::write(
        slots.join("cpu").join(format!("wait-{pid}")),
        waiting.render(),
    )
    .unwrap();
    assert_eq!(
        claim_gate(&env, &sand, &row),
        None,
        "its gate takes a slot in turn"
    );
    assert!(!slots.join("cpu").join("slot-1").exists(), "no slot taken");
}

impl World {
    fn session_events_of(&self, session: &str, kind: &str) -> usize {
        self.store
            .events(EventFilter {
                task: None,
                limit: 500,
            })
            .unwrap()
            .iter()
            .filter(|event| event.kind == kind && event.session_id.as_deref() == Some(session))
            .count()
    }

    fn surface_of(&self, task: &Task) -> String {
        self.store
            .session_of(task.id)
            .unwrap()
            .unwrap()
            .host_surface
            .unwrap()
    }
}

#[test]
fn park_climbs_the_exit_ladder_for_every_worker_in_one_pass_before_it_closes_their_panes() {
    let mut w = world();
    w.config.watch.exit_grace_s = 3;
    let (sand, sand_session, sand_pid) = w.working("sand");
    let (mist, mist_session, mist_pid) = w.working("mist");
    let (sand_surface, mist_surface) = (w.surface_of(&sand), w.surface_of(&mist));
    let env = env!(w);
    let start = Instant::now();
    let report = park(&mut w.store, &env, quick(200)).unwrap();
    let took = start.elapsed();
    assert!(report.safe_to_restart, "{report:?}");
    let calls = w.host.calls();
    let ladder_starts = calls.iter().position(|c| c.ends_with(" Escape")).unwrap();
    let rest = calls.get(ladder_starts..).unwrap();
    let ladder = [
        "Escape",
        "Ctrl('u')",
        "/exit",
        "Enter",
        "Escape",
        "Ctrl('u')",
        "/exit",
        "Enter",
        "Ctrl('c')",
        "Ctrl('c')",
    ];
    for surface in [&sand_surface, &mist_surface] {
        let typed: Vec<&str> = rest
            .iter()
            .filter_map(|c| {
                c.strip_prefix(&format!("send-key {surface} "))
                    .or_else(|| c.strip_prefix(&format!("send {surface} ")))
            })
            .collect();
        assert_eq!(typed, ladder, "{surface}: the outside ladder: {calls:?}");
    }
    let at = |call: &str| rest.iter().position(|c| c == call).unwrap();
    assert!(
        at(&format!("send-key {mist_surface} Escape")) < at(&format!("send {sand_surface} /exit")),
        "each input goes into every pane before the next: {calls:?}"
    );
    let last_ctrl_c = rest
        .iter()
        .rposition(|c| c.ends_with(" Ctrl('c')"))
        .unwrap();
    let first_end = rest
        .iter()
        .position(|c| c.starts_with("close-") || c.starts_with("kill "))
        .unwrap();
    assert!(
        last_ctrl_c < first_end,
        "panes close and programs end only after the ladder: {calls:?}"
    );
    for session in [&sand_session, &mist_session] {
        assert_eq!(
            w.session_events_of(session, "exit-asked"),
            3,
            "{session}: every step"
        );
    }
    assert!(
        dead(sand_pid) && dead(mist_pid),
        "both ended after the ladder"
    );
    assert!(
        took < Duration::from_secs(18),
        "one ladder of three 3 s graces for both, not one each: {took:?}"
    );
}

fn restored_pane_closed(w: &World) -> Vec<serde_json::Value> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "restored-pane-closed")
        .map(|event| event.data)
        .collect()
}

fn typed_into(w: &World, surface: &str) -> Vec<String> {
    w.host
        .calls()
        .into_iter()
        .filter_map(|call| {
            call.strip_prefix(&format!("send-key {surface} "))
                .or_else(|| call.strip_prefix(&format!("send {surface} ")))
                .map(str::to_owned)
        })
        .collect()
}

fn resume_restored(w: &mut World, session: &str) {
    let claude_dir = claude_dir_with(w, &[session]);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    resume(&mut w.store, &env, &opts).unwrap();
}

#[test]
fn a_restored_pane_whose_session_leaves_on_exit_is_closed_after_one_step() {
    let mut w = world();
    let (session, surface) = w.unmanaged_session();
    w.host
        .leave_on_exit(&headwork_adapters::host::SurfaceId(surface.clone()));
    resume_restored(&mut w, &session);
    assert_eq!(
        typed_into(&w, &surface),
        ["Escape", "Ctrl('u')", "/exit", "Enter"],
        "one step: the host stopped showing the session after /exit"
    );
    let closed = restored_pane_closed(&w);
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert_eq!(closed[0]["exited"], true, "{closed:?}");
    assert!(
        w.host.calls().contains(&format!("close-surface {surface}")),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn a_restored_pane_whose_host_stops_answering_gets_the_whole_ladder_then_closes() {
    let mut w = world();
    let (session, surface) = w.unmanaged_session();
    w.host.fail_states_once_typed();
    resume_restored(&mut w, &session);
    assert_eq!(
        typed_into(&w, &surface),
        [
            "Escape",
            "Ctrl('u')",
            "/exit",
            "Enter",
            "Escape",
            "Ctrl('u')",
            "/exit",
            "Enter",
            "Ctrl('c')",
            "Ctrl('c')"
        ],
        "a host that does not answer counts as still showing the session"
    );
    let closed = restored_pane_closed(&w);
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert_eq!(closed[0]["exited"], false, "{closed:?}");
    let calls = w.host.calls();
    let last_key = calls
        .iter()
        .rposition(|c| c == &format!("send-key {surface} Ctrl('c')"))
        .unwrap();
    let close = calls
        .iter()
        .position(|c| c == &format!("close-surface {surface}"))
        .unwrap();
    assert!(
        last_key < close,
        "the pane closes after the ladder: {calls:?}"
    );
}

#[test]
fn the_kanban_board_rolls_a_lead_with_an_asking_part_into_needs_you_and_shows_its_gate_wait() {
    use headwork::ops::kanban::kanban;
    use headwork_core::TaskStatus;
    use headwork_core::gate::GateClass;
    use headwork_core::kanban::Options;

    let mut w = world_with(LEADS);
    let (lead, _, _) = w.working("plan");
    let (part, part_session, _) = w.part(&lead, "render");
    w.store
        .open_ask(
            &NewAsk {
                task_id: Some(part.id),
                session_id: Some(part_session),
                kind: AskKind::Question,
                question: "Ship it?".to_owned(),
                options: vec!["Ship".to_owned(), "Hold".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    w.store
        .transition(part.id, &Trigger::AskOpened, Actor::Hook)
        .unwrap();
    let board = kanban(
        &w.store,
        &headwork_core::usage::UsageConfig::default(),
        &[(part.id.0, GateClass::Cpu)],
        &Options::default(),
    )
    .unwrap();
    let card = board
        .unlinked
        .iter()
        .find(|task| task.name == "demo-plan")
        .unwrap();
    assert_eq!(
        card.status,
        TaskStatus::NeedsYou,
        "the asking part lifts the lead"
    );
    assert_eq!(card.parts, 1, "one part counted");
    assert_eq!(
        card.asking_parts,
        vec!["demo-plan-render".to_owned()],
        "who asks"
    );
    assert_eq!(
        card.waiting_for.as_deref(),
        Some("cpu"),
        "the gate wait of the part"
    );
}

#[test]
fn the_kanban_board_joins_an_item_to_its_linked_lead_by_task_id() {
    use headwork::ops::kanban::kanban;
    use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, Target};
    use headwork_core::kanban::Options;
    use headwork_store::BacklogMove;

    let mut w = world_with(LEADS);
    let (lead, _, _) = w.working("plan");
    let (other, _, _) = w.working("other");
    let draft = BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: "the planned work".to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let item = w.store.add_backlog_item(&draft, Actor::User).unwrap();
    w.store
        .move_backlog_item(
            item.id,
            &BacklogMove {
                link: Some(lead.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(headwork_core::backlog::MoveVia::Spawn)
            },
        )
        .unwrap();
    let board = kanban(
        &w.store,
        &headwork_core::usage::UsageConfig::default(),
        &[],
        &Options::default(),
    )
    .unwrap();
    let working = board
        .columns
        .iter()
        .find(|column| column.key == "in_progress")
        .unwrap();
    let card = working
        .cards
        .iter()
        .find(|card| card.item.id == item.id)
        .unwrap();
    let task = card.task.as_ref().unwrap();
    assert_eq!(task.id, lead.id.0, "joined by the linked task id");
    assert_eq!(task.name, "demo-plan", "the lead, not another task");
    assert_eq!(task.project, "demo", "project");
    assert!(task.prs.is_empty() && !task.silent, "plain facts");
    let unlinked: Vec<&str> = board
        .unlinked
        .iter()
        .map(|task| task.name.as_str())
        .collect();
    assert_eq!(
        unlinked,
        vec![other.name.to_string().as_str()],
        "only the other task has no item"
    );
}

fn kanban_draft(text: &str) -> headwork_core::backlog::BacklogDraft {
    let mut draft =
        headwork_core::backlog::BacklogDraft::from_line("demo", &format!("For you: {text}"));
    draft.status = headwork_core::backlog::BacklogStatus::Backlog;
    draft
}

fn epic_child_with_tokens(w: &mut World, epic: i64, slug: &str, input: u64) -> (i64, u64) {
    use headwork_core::UsageRole;
    use headwork_core::backlog::{BacklogActor, Target};
    use headwork_core::usage::{Tokens, UsageLine};
    use headwork_store::{BacklogMove, FileMark, ItemShape, UsageBatch, UsageTag};

    let (task, session, _) = w.working(slug);
    let child = w
        .store
        .add_backlog_item_shaped(
            &kanban_draft(slug),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                parent: Some(epic),
                ..ItemShape::default()
            },
        )
        .unwrap();
    w.store
        .move_backlog_item(
            child.id,
            &BacklogMove {
                link: Some(task.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            },
        )
        .unwrap();
    let line = UsageLine {
        message_id: format!("m-{slug}"),
        at: "2026-11-28T10:00:00Z".to_owned(),
        model: "claude-opus-5-5".to_owned(),
        effort: None,
        speed: None,
        service_tier: None,
        cwd: None,
        tokens: Tokens {
            input,
            output: 7,
            ..Tokens::default()
        },
    };
    w.store
        .record_usage(&UsageBatch {
            path: &format!("{slug}.jsonl"),
            session_id: &session,
            agent_id: None,
            agent_meta: None,
            tag: UsageTag {
                task: Some(task.id),
                role: UsageRole::Worker,
            },
            dir: "S:/Code/x",
            lines: std::slice::from_ref(&line),
            mark: FileMark {
                read_to: 1,
                size: 1,
                mtime_ms: 1,
            },
        })
        .unwrap();
    (child.id, line.tokens.total())
}

#[test]
fn the_kanban_epic_lane_sums_the_tokens_of_its_children_tasks() {
    use headwork::ops::kanban::kanban;
    use headwork_core::backlog::{BacklogActor, ItemKind};
    use headwork_core::kanban::{Options, epic_lane_key};
    use headwork_store::ItemShape;

    let mut w = world();
    let epic = w
        .store
        .add_backlog_item_shaped(
            &kanban_draft("the epic"),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                kind: Some(ItemKind::Epic),
                ..ItemShape::default()
            },
        )
        .unwrap();
    let children = [
        epic_child_with_tokens(&mut w, epic.id, "one", 100),
        epic_child_with_tokens(&mut w, epic.id, "two", 250),
    ];
    let board = kanban(
        &w.store,
        &headwork_core::usage::UsageConfig::default(),
        &[],
        &Options::default(),
    )
    .unwrap();
    let key = epic_lane_key(epic.id);
    let lane = board.lanes.iter().find(|lane| lane.key == key).unwrap();
    assert_eq!(
        lane.epic.as_ref().unwrap().tokens,
        children.iter().map(|(_, total)| total).sum::<u64>(),
        "the sum of both tasks"
    );
    let cards: Vec<_> = board
        .columns
        .iter()
        .flat_map(|column| column.cards.iter())
        .collect();
    for (id, _) in &children {
        let card = cards.iter().find(|card| card.item.id == *id).unwrap();
        assert_eq!(card.lane, key, "a child sits in its epic's lane");
    }
}

fn agent_draft(text: &str) -> headwork_core::backlog::BacklogDraft {
    let mut draft = headwork_core::backlog::BacklogDraft::from_line("demo", text);
    draft.status = headwork_core::backlog::BacklogStatus::Backlog;
    draft
}

fn resume_report(w: &mut World, sessions: &[&str]) -> headwork::ops::resume::ResumeReport {
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(w, sessions),
    };
    let env = env!(w);
    resume(&mut w.store, &env, &opts).unwrap()
}

fn backlog_item(w: &mut World, text: &str, brief: Option<&str>) -> i64 {
    use headwork_core::backlog::BacklogActor;
    use headwork_store::{ItemPlan, ItemShape};
    w.store
        .add_backlog_item_shaped(
            &agent_draft(text),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                plan: ItemPlan {
                    brief: brief.map(str::to_owned),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        )
        .unwrap()
        .id
}

fn link_item(w: &mut World, item: i64, task: &Task) {
    use headwork_core::backlog::{BacklogActor, Target};
    use headwork_store::BacklogMove;
    w.store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(task.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(headwork_core::backlog::MoveVia::Spawn)
            },
        )
        .unwrap();
}

fn item_status(w: &World, item: i64) -> headwork_core::backlog::BacklogStatus {
    w.store.backlog_item(item).unwrap().draft.status
}

fn event_data(w: &World, kind: &str) -> Vec<serde_json::Value> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 2000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .map(|event| event.data)
        .collect()
}

#[test]
fn a_lost_item_with_a_brief_is_respawned_once_with_the_old_handoff() {
    let mut w = world();
    let item = backlog_item(&mut w, "Sand the floor", Some("Goal: sand the floor."));
    let (sand, session, _) = w.working("sand");
    link_item(&mut w, item, &sand);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    std::fs::remove_dir_all(w.dir.path().join("demo-sand")).unwrap();
    std::fs::write(w.home.handoff_path(&sand.name), "HANDOFF OF THE OLD TASK\n").unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Failed { .. }),
        "{report:?}"
    );
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    let linked = w.store.backlog_item(item).unwrap();
    assert_eq!(
        linked.draft.status,
        headwork_core::backlog::BacklogStatus::InProgress
    );
    let new = linked.task.unwrap();
    assert_eq!(new.name, "demo-sand-2");
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 1);
    let events = event_data(&w, "backlog-respawned");
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["item"], serde_json::json!(item));
    assert_eq!(events[0]["old_task"], serde_json::json!(sand.id.0));
    let brief_path = w
        .store
        .task(headwork_store::TaskId(new.id))
        .unwrap()
        .brief_path;
    let brief = std::fs::read_to_string(brief_path).unwrap();
    assert!(brief.contains("Goal: sand the floor."), "{brief}");
    assert!(brief.contains("## Before the restart"), "{brief}");
    assert!(brief.contains("HANDOFF OF THE OLD TASK"), "{brief}");
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("## Backlog"), "{summary}");
    assert!(
        summary.contains("respawned as demo-sand-2 after demo-sand"),
        "{summary}"
    );
}

#[test]
fn a_respawn_keeps_the_old_task_s_model_over_the_flag_table_s() {
    use headwork_store::{BacklogEdit, ItemPlan};
    let mut w = world();
    let item = backlog_item(&mut w, "Sand the floor", Some("Goal: sand the floor."));
    w.store
        .edit_backlog_item_for(
            item,
            &BacklogEdit {
                plan: ItemPlan {
                    review: Some(3),
                    ..ItemPlan::default()
                },
                ..BacklogEdit::default()
            },
            Actor::User,
            None,
        )
        .unwrap();
    let (sand, session, _) = w.working("sand");
    assert_eq!(sand.model, Model::Haiku, "the old task's model");
    link_item(&mut w, item, &sand);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    std::fs::remove_dir_all(w.dir.path().join("demo-sand")).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    let new = w.store.backlog_item(item).unwrap().task.unwrap();
    let new = w.store.task(headwork_store::TaskId(new.id)).unwrap();
    assert_eq!(
        new.model,
        Model::Haiku,
        "the old task's model beats the table's Opus at level 3"
    );
    assert_eq!(
        new.effort,
        Some(headwork_core::Effort::High),
        "the table still fills the effort the plan leaves out"
    );
}

fn respawned_merge(user_chose_ask: bool) -> headwork_core::MergeMode {
    let mut w = world();
    let item = backlog_item(&mut w, "Sand the floor", Some("Goal: sand the floor."));
    let (sand, session, _) = w.working("sand");
    assert_eq!(
        sand.merge,
        headwork_core::MergeMode::Ask,
        "the old task's defaulted ask"
    );
    if user_chose_ask {
        w.store
            .set_task_merge(
                sand.id,
                headwork_core::MergeMode::Ask,
                headwork_core::DecidedBy::User,
                Actor::User,
            )
            .unwrap();
    }
    link_item(&mut w, item, &sand);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    std::fs::remove_dir_all(w.dir.path().join("demo-sand")).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    let new = w.store.backlog_item(item).unwrap().task.unwrap();
    w.store.task(headwork_store::TaskId(new.id)).unwrap().merge
}

#[test]
fn a_respawn_recomputes_a_defaulted_ask_from_the_table() {
    assert_eq!(respawned_merge(false), headwork_core::MergeMode::Auto);
}

#[test]
fn a_respawn_keeps_a_merge_ask_the_user_chose() {
    assert_eq!(respawned_merge(true), headwork_core::MergeMode::Ask);
}

#[test]
fn an_item_whose_lost_task_was_its_analyzer_stays_blocked_and_is_listed_to_re_analyze() {
    use headwork_core::backlog::{BacklogActor, Target};
    use headwork_store::BacklogMove;
    let mut w = world();
    let item = backlog_item(&mut w, "Weigh the idea", Some("Goal: weigh the idea."));
    let (analyzer, session, _) = w.working("idea");
    w.store
        .move_backlog_item(
            item,
            &BacklogMove {
                link: Some(analyzer.id),
                ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                    .with_via(headwork_core::backlog::MoveVia::Analyze)
            },
        )
        .unwrap();
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    std::fs::remove_dir_all(w.dir.path().join("demo-idea")).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert_eq!(report.backlog.blocked.len(), 1, "{:?}", report.backlog);
    assert_eq!(
        report.backlog.blocked[0].why,
        headwork_core::backlog::NotRespawned::Reanalyze
    );
    assert_eq!(
        item_status(&w, item).block().map(|block| block.reason),
        Some(headwork_core::backlog::BlockReason::TaskLost)
    );
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 0);
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("re-analyze it"), "{summary}");
}

#[test]
fn a_plain_item_without_a_brief_stays_blocked_and_is_listed_as_needing_a_respawn() {
    let mut w = world();
    let item = backlog_item(&mut w, "Paint the wall", None);
    let (task, session, _) = w.working("paint");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    std::fs::remove_dir_all(w.dir.path().join("demo-paint")).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert_eq!(report.backlog.blocked.len(), 1, "{:?}", report.backlog);
    assert_eq!(
        report.backlog.blocked[0].why,
        headwork_core::backlog::NotRespawned::Needed
    );
    let status = item_status(&w, item);
    assert_eq!(
        status.block().map(|block| block.reason),
        Some(headwork_core::backlog::BlockReason::TaskLost)
    );
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("needs a respawn"), "{summary}");
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 0);
}

#[test]
fn an_item_already_respawned_once_is_listed_as_spent_and_not_respawned_again() {
    let mut w = world();
    let item = backlog_item(&mut w, "Plane the door", Some("Goal: plane."));
    let (task, session, _) = w.working("plane");
    link_item(&mut w, item, &task);
    w.store
        .count_respawn(item, None, task.id, Actor::User)
        .unwrap();
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    std::fs::remove_dir_all(w.dir.path().join("demo-plane")).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert_eq!(
        report.backlog.blocked[0].why,
        headwork_core::backlog::NotRespawned::Spent
    );
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 1);
}

#[test]
fn a_parked_task_whose_item_ended_while_parked_is_dropped_not_restored() {
    use headwork_core::backlog::{BacklogActor, Target};
    use headwork_store::BacklogMove;
    let mut w = world();
    let item = backlog_item(&mut w, "Wax the car", None);
    let (task, session, _) = w.working("wax");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    w.store
        .move_backlog_item(
            item,
            &BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true),
        )
        .unwrap();
    assert_eq!(
        item_status(&w, item),
        headwork_core::backlog::BacklogStatus::Done
    );
    let report = resume_report(&mut w, &[&session]);
    assert!(
        matches!(&report.tasks[0].outcome, TaskOutcome::Dropped { reason } if reason.contains("ended while parked")),
        "{report:?}"
    );
    assert!(
        matches!(
            w.state(&task),
            TaskState::Dropped | TaskState::Closing | TaskState::Closed
        ),
        "{:?}",
        w.state(&task)
    );
    assert!(
        !panes_of(&w).iter().any(|pane| pane.contains("demo-wax")),
        "no pane was opened for it: {:?}",
        panes_of(&w)
    );
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("Dropped"), "{summary}");
    assert_eq!(report.backlog.dropped.len(), 1);
}

#[test]
fn an_item_whose_task_comes_back_is_listed_as_back_in_progress() {
    let mut w = world();
    let item = backlog_item(&mut w, "Oil the hinge", None);
    let (task, session, _) = w.working("oil");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(report.backlog.back.len(), 1, "{:?}", report.backlog);
    assert_eq!(report.backlog.back[0].task, "demo-oil");
    assert_eq!(
        report.backlog.back[0].outcome.as_deref(),
        Some("new session")
    );
    assert_eq!(
        item_status(&w, item),
        headwork_core::backlog::BacklogStatus::InProgress
    );
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("Back in progress"), "{summary}");
}

#[test]
fn a_child_whose_dependency_finished_during_the_park_is_started_by_the_runner_at_resume() {
    use headwork_core::backlog::{BacklogActor, ItemKind, Target};
    use headwork_store::{BacklogMove, ItemPlan, ItemShape};
    let mut w = world_with("\n[epics]\nmax_parallel = 2\n");
    let epic = w
        .store
        .add_backlog_item_shaped(
            &agent_draft("Floor epic"),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                kind: Some(ItemKind::Epic),
                ..ItemShape::default()
            },
        )
        .unwrap()
        .id;
    let child = |w: &mut World, text: &str, after: Vec<i64>| {
        w.store
            .add_backlog_item_shaped(
                &agent_draft(text),
                Actor::User,
                BacklogActor::User,
                None,
                &ItemShape {
                    parent: Some(epic),
                    after,
                    plan: ItemPlan {
                        brief: Some(format!("Goal: {text}")),
                        task_kind: Some("code".to_owned()),
                        ..ItemPlan::default()
                    },
                    ..ItemShape::default()
                },
            )
            .unwrap()
            .id
    };
    let first = child(&mut w, "First board", Vec::new());
    let second = child(&mut w, "Second board", vec![first]);
    w.store
        .move_backlog_item(
            epic,
            &BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                .with_via(headwork_core::backlog::MoveVia::Spawn),
        )
        .unwrap();
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    w.store
        .move_backlog_item(
            first,
            &BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true),
        )
        .unwrap();
    let report = resume_report(&mut w, &[]);
    assert_eq!(
        report.backlog.started,
        vec![format!("demo-e{epic}-{second}-second-board")],
        "{:?}",
        report.backlog
    );
    assert_eq!(report.queue_started, 1);
    assert_eq!(
        item_status(&w, second),
        headwork_core::backlog::BacklogStatus::InProgress
    );
}

fn failed_task(w: &mut World, slug: &str) -> Task {
    let task = spawned_task(w, slug);
    w.store
        .transition(task.id, &Trigger::LaunchFailed, Actor::Tick)
        .unwrap();
    assert_eq!(
        w.state(&task),
        TaskState::Failed,
        "the launch failure fails it"
    );
    w.store.task(task.id).unwrap()
}

fn spawned_task(w: &mut World, slug: &str) -> Task {
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "task".to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief: &w.brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    let env = env!(w);
    spawn_shaped(&mut w.store, &env, &request, TaskShape::Lead)
        .unwrap()
        .0
}

fn lose_worktree(w: &World, slug: &str) {
    std::fs::remove_dir_all(w.dir.path().join(format!("demo-{slug}"))).unwrap();
}

fn task_count(w: &World) -> usize {
    w.store.board(true).unwrap().tasks.len()
}

fn epic_in_progress(w: &mut World, text: &str) -> i64 {
    use headwork_core::backlog::{BacklogActor, ItemKind, Target};
    use headwork_store::{BacklogMove, ItemShape};
    let epic = w
        .store
        .add_backlog_item_shaped(
            &agent_draft(text),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                kind: Some(ItemKind::Epic),
                ..ItemShape::default()
            },
        )
        .unwrap()
        .id;
    w.store
        .move_backlog_item(
            epic,
            &BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                .with_via(headwork_core::backlog::MoveVia::Spawn),
        )
        .unwrap();
    epic
}

fn epic_child(w: &mut World, epic: i64, text: &str) -> i64 {
    use headwork_core::backlog::BacklogActor;
    use headwork_store::{ItemPlan, ItemShape};
    w.store
        .add_backlog_item_shaped(
            &agent_draft(text),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                parent: Some(epic),
                plan: ItemPlan {
                    brief: Some(format!("Goal: {text}")),
                    task_kind: Some("code".to_owned()),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        )
        .unwrap()
        .id
}

fn event_ids(w: &World, kind: &str, item: i64, to: &str) -> Vec<i64> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 2000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.kind == kind
                && event.data["item"] == serde_json::json!(item)
                && event.data["to"] == to
        })
        .map(|event| event.id)
        .collect()
}

#[test]
fn a_respawn_refused_before_any_task_exists_is_listed_as_failed_and_counts_nothing() {
    use headwork_core::backlog::BacklogActor;
    use headwork_store::{ItemPlan, ItemShape};
    let mut w = world();
    let item = w
        .store
        .add_backlog_item_shaped(
            &agent_draft("Stain the fence"),
            Actor::User,
            BacklogActor::User,
            None,
            &ItemShape {
                plan: ItemPlan {
                    brief: Some("Goal: stain.".to_owned()),
                    model: Some("no-such-model".to_owned()),
                    ..ItemPlan::default()
                },
                ..ItemShape::default()
            },
        )
        .unwrap()
        .id;
    let (task, session, _) = w.working("stain");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    lose_worktree(&w, "stain");
    let before = task_count(&w);
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert!(
        matches!(
            report.backlog.blocked.first().map(|entry| &entry.why),
            Some(headwork_core::backlog::NotRespawned::Failed(_))
        ),
        "{:?}",
        report.backlog
    );
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 0);
    assert_eq!(task_count(&w), before);
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("respawn failed"), "{summary}");
}

#[test]
fn a_respawn_whose_task_fails_to_start_is_counted_and_not_respawned_again() {
    let mut w = world();
    let item = backlog_item(&mut w, "Tar the roof", Some("Goal: tar."));
    let (task, session, _) = w.working("tar");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    lose_worktree(&w, "tar");
    let main = w.dir.path().join("demo");
    git(&main, &["checkout", "-q", "-b", "tar-2"]);
    git(
        &main,
        &["commit", "-q", "--allow-empty", "-m", "in the way"],
    );
    git(&main, &["checkout", "-q", "master"]);
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(
        w.store.backlog_respawns(item).unwrap(),
        1,
        "{:?}",
        report.backlog
    );
    let newest = w.store.blocked_task(item).unwrap().unwrap();
    assert_eq!(
        w.store.task(newest).unwrap().state,
        TaskState::Failed,
        "the end of the failed task blocked its item: {:?}",
        report.backlog
    );
    assert!(
        report.backlog.blocked.iter().any(|entry| entry.item == item
            && matches!(entry.why, headwork_core::backlog::NotRespawned::Failed(_))),
        "listed as failed: {:?}",
        report.backlog
    );
    let second = resume_report(&mut w, &[]);
    assert!(second.backlog.respawned.is_empty(), "{:?}", second.backlog);
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 1, "once");
}

#[test]
fn a_lost_epic_child_is_respawned_once_under_the_runners_name_and_linked() {
    let mut w = world();
    let epic = epic_in_progress(&mut w, "Fence epic");
    let child = epic_child(&mut w, epic, "Kid board");
    let (task, session, _) = w.working("kid");
    link_item(&mut w, child, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    lose_worktree(&w, "kid");
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    let linked = w.store.backlog_item(child).unwrap();
    assert_eq!(
        linked.draft.status,
        headwork_core::backlog::BacklogStatus::InProgress
    );
    assert_eq!(
        linked.task.unwrap().name,
        format!("demo-e{epic}-{child}-kid-board")
    );
    assert_eq!(w.store.backlog_respawns(child).unwrap(), 1);
}

#[test]
fn an_item_linked_to_a_task_that_is_over_is_blocked_then_respawned_and_an_unlinked_one_is_left() {
    use headwork_core::backlog::{BacklogActor, Target};
    use headwork_store::BacklogMove;
    let mut w = world();
    let item = backlog_item(&mut w, "Grout the tiles", Some("Goal: grout."));
    let over = failed_task(&mut w, "grout");
    link_item(&mut w, item, &over);
    let by_hand = backlog_item(&mut w, "Started by hand", Some("Goal: by hand."));
    w.store
        .move_backlog_item(
            by_hand,
            &BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                .with_via(headwork_core::backlog::MoveVia::Spawn),
        )
        .unwrap();
    let report = resume_report(&mut w, &[]);
    assert_eq!(event_ids(&w, "backlog-moved", item, "blocked").len(), 1);
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    assert_eq!(report.backlog.respawned[0].item, item);
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 1);
    assert!(w.store.backlog_item(item).unwrap().task.is_some());
    assert_eq!(
        item_status(&w, by_hand),
        headwork_core::backlog::BacklogStatus::InProgress
    );
    assert!(w.store.backlog_item(by_hand).unwrap().task.is_none());
    assert_eq!(w.store.backlog_respawns(by_hand).unwrap(), 0);
}

#[test]
fn a_child_the_epic_runner_already_re_planned_is_not_respawned_and_is_listed_as_re_planned() {
    let mut w = world();
    let epic = epic_in_progress(&mut w, "Roof epic");
    let child = epic_child(&mut w, epic, "Shingle row");
    let replan = epic_child(&mut w, epic, "Re-plan the roof");
    let task = spawned_task(&mut w, "shingle");
    let session = String::new();
    link_item(&mut w, child, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    w.store
        .transition(task.id, &Trigger::LaunchFailed, Actor::Tick)
        .unwrap();
    let event = event_ids(&w, "backlog-moved", child, "blocked")
        .into_iter()
        .max()
        .unwrap();
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        "INSERT INTO epic_replans (epic_id, child_id, cause_item, cause_event, reason, created_at)
         VALUES (?1, ?2, ?3, ?4, 'test', '2026-11-28T00:00:00Z')",
        rusqlite::params![epic, replan, child, event],
    )
    .unwrap();
    drop(db);
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert!(
        report
            .backlog
            .blocked
            .iter()
            .any(|entry| entry.item == child
                && entry.why == headwork_core::backlog::NotRespawned::Replanned),
        "{:?}",
        report.backlog
    );
    assert_eq!(w.store.backlog_respawns(child).unwrap(), 0);
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(
        summary.contains("re-planned by the epic runner"),
        "{summary}"
    );
}

#[test]
fn a_resume_that_found_the_machine_already_resuming_still_respawns_an_item_lost_during_the_park() {
    let mut w = world();
    let item = backlog_item(&mut w, "Hang the door", Some("Goal: hang."));
    let (task, session, _) = w.working("hang");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    lose_worktree(&w, "hang");
    w.store
        .set_machine_mode(MachineMode::Resuming, Actor::User)
        .unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 1);
}

#[test]
fn an_item_whose_task_was_dropped_while_parked_is_not_respawned_and_is_listed_so() {
    let mut w = world();
    let item = backlog_item(&mut w, "Sweep the yard", Some("Goal: sweep."));
    let (task, session, _) = w.working("sweep");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    w.store.drop_task(task.id, Actor::User).unwrap();
    let before = task_count(&w);
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert!(
        report.backlog.blocked.iter().any(|entry| entry.item == item
            && entry.why == headwork_core::backlog::NotRespawned::Dropped),
        "{:?}",
        report.backlog
    );
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 0);
    assert_eq!(task_count(&w), before);
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(
        summary.contains("its task was dropped on purpose; not respawned"),
        "{summary}"
    );
}

#[test]
fn a_respawn_whose_brief_cannot_be_written_makes_no_task_and_is_listed_as_failed() {
    let mut w = world();
    let item = backlog_item(&mut w, "Nail the board", Some("Goal: nail."));
    let (task, session, _) = w.working("nail");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    lose_worktree(&w, "nail");
    let briefs = w.home.root().join("briefs");
    std::fs::create_dir_all(briefs.join("demo-nail-2.md")).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert!(
        matches!(
            report.backlog.blocked.first().map(|entry| &entry.why),
            Some(headwork_core::backlog::NotRespawned::Failed(_))
        ),
        "{:?}",
        report.backlog
    );
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 0, "no respawn");
    assert!(w.store.find_task("demo/nail-2").unwrap().is_none());
}

#[test]
fn an_item_whose_task_was_dropped_and_closed_while_parked_is_not_respawned_either() {
    use headwork_core::lifecycle::{CleanupFacts, WorktreeEnd};
    let mut w = world();
    let item = backlog_item(&mut w, "Rake the leaves", Some("Goal: rake."));
    let (task, session, _) = w.working("rake");
    link_item(&mut w, item, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    w.store.drop_task(task.id, Actor::User).unwrap();
    w.store
        .transition(task.id, &Trigger::BeginClosing, Actor::Tick)
        .unwrap();
    w.store
        .transition(
            task.id,
            &Trigger::Cleaned(CleanupFacts {
                pane_gone: true,
                processes_gone: true,
                worktree: WorktreeEnd::Removed,
            }),
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        w.state(&task),
        TaskState::Closed,
        "the drop ran to its close"
    );
    let report = resume_report(&mut w, &[&session]);
    assert!(report.backlog.respawned.is_empty(), "{:?}", report.backlog);
    assert!(
        report.backlog.blocked.iter().any(|entry| entry.item == item
            && entry.why == headwork_core::backlog::NotRespawned::Dropped),
        "{:?}",
        report.backlog
    );
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 0);
}

#[test]
fn a_logon_resume_with_nothing_parked_does_nothing_and_a_second_one_too() {
    let mut w = world();
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[]),
    };
    let report = resume(&mut w.store, &env, &opts).unwrap();
    assert!(report.is_nothing_parked(), "{report:?}");
    assert_eq!(w.store.machine_mode().unwrap(), MachineMode::Normal);
    assert!(
        w.store.current_park().unwrap().is_none(),
        "no park row is made"
    );
    let again = resume(&mut w.store, &env, &opts).unwrap();
    assert!(again.is_nothing_parked(), "safe to run twice: {again:?}");
}

#[test]
fn a_park_with_no_tasks_is_resumed_once_at_logon_and_the_second_logon_does_nothing() {
    let mut w = world();
    let env = env!(w);
    park(&mut w.store, &env, quick(1_000)).unwrap();
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[]),
    };
    let first = resume(&mut w.store, &env, &opts).unwrap();
    assert!(
        !first.is_nothing_parked(),
        "an unresumed park is resumed: {first:?}"
    );
    assert!(first.park.is_some(), "{first:?}");
    let second = resume(&mut w.store, &env, &opts).unwrap();
    assert!(second.is_nothing_parked(), "no resume twice: {second:?}");
}

#[test]
fn a_logon_resume_brings_a_parked_task_back_once() {
    let mut w = world();
    let (sand, sand_session, _pid) = w.working("sand");
    w.store
        .add_recap(
            &NewRecap {
                task_id: Some(sand.id),
                session_id: Some(&sand_session),
                kind: RecapKind::Session,
                body: "Next: compare the clips.",
            },
            Actor::Worker,
        )
        .unwrap();
    let env = env!(w);
    park(&mut w.store, &env, quick(5_000)).unwrap();
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[&sand_session]),
    };
    let first = resume(&mut w.store, &env, &opts).unwrap();
    assert!(
        first
            .tasks
            .iter()
            .any(|t| matches!(t.outcome, TaskOutcome::Fresh { .. })),
        "the parked task comes back: {first:?}"
    );
    let second = resume(&mut w.store, &env, &opts).unwrap();
    assert!(second.is_nothing_parked(), "safe to run twice: {second:?}");
}

fn logon_options(w: &World, sessions: &[&str]) -> ResumeOptions {
    ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(w, sessions),
    }
}

#[test]
fn a_logon_resume_acts_on_an_unresumed_park_even_when_the_machine_mode_is_normal() {
    let mut w = world();
    let env = env!(w);
    park(&mut w.store, &env, quick(1_000)).unwrap();
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();
    assert!(
        w.store
            .current_park()
            .unwrap()
            .is_some_and(|park| park.resumed_at.is_none())
    );
    let opts = logon_options(&w, &[]);
    let report = resume(&mut w.store, &env, &opts).unwrap();
    assert!(!report.is_nothing_parked(), "{report:?}");
}

#[test]
fn a_logon_resume_acts_on_an_interrupted_task_with_no_park_and_a_normal_machine() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    w.store
        .transition(
            sand.id,
            &Trigger::ProcessLost {
                machine: MachineMode::Normal,
            },
            Actor::Tick,
        )
        .unwrap();
    assert!(headwork_adapters::proc::kill_tree(pid).unwrap());
    common::wait_gone(pid);
    assert!(w.store.current_park().unwrap().is_none());
    let env = env!(w);
    let opts = logon_options(&w, &[&session]);
    let report = resume(&mut w.store, &env, &opts).unwrap();
    assert!(!report.is_nothing_parked(), "{report:?}");
    assert_eq!(report.tasks.len(), 1, "{report:?}");
}

#[test]
fn a_logon_resume_acts_when_the_machine_is_parked_even_with_no_park_row_and_no_tasks() {
    let mut w = world();
    w.store
        .set_machine_mode(MachineMode::Parked, Actor::User)
        .unwrap();
    assert!(w.store.current_park().unwrap().is_none());
    let env = env!(w);
    let opts = logon_options(&w, &[]);
    let report = resume(&mut w.store, &env, &opts).unwrap();
    assert!(!report.is_nothing_parked(), "{report:?}");
    assert_eq!(w.store.machine_mode().unwrap(), MachineMode::Normal);
}

struct FakeScheduler {
    calls: std::cell::RefCell<Vec<String>>,
}

impl headwork::ops::schedule::Scheduler for FakeScheduler {
    fn schtasks(&self, args: &[String]) -> anyhow::Result<(bool, String)> {
        self.calls.borrow_mut().push(args.join(" "));
        Ok((true, String::new()))
    }
}

struct FakeProcesses {
    seen: Vec<headwork_core::restart::Seen>,
    stubborn: Vec<u32>,
    killed: std::cell::RefCell<Vec<u32>>,
}

impl headwork::ops::restart::Processes for FakeProcesses {
    fn seen(&self) -> Vec<headwork_core::restart::Seen> {
        self.seen.clone()
    }

    fn kill(&self, pid: u32) -> Result<bool, String> {
        self.killed.borrow_mut().push(pid);
        if self.stubborn.contains(&pid) {
            Err("access denied".to_owned())
        } else {
            Ok(true)
        }
    }

    fn alive(&self, pid: u32) -> Result<bool, String> {
        Ok(self.stubborn.contains(&pid) || !self.killed.borrow().contains(&pid))
    }
}

fn process(
    pid: u32,
    image: &str,
    args: &[&str],
    cwd: Option<&Path>,
) -> headwork_core::restart::Seen {
    headwork_core::restart::Seen {
        pid,
        parent: None,
        image: image.to_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: cwd.map(|c| c.display().to_string()),
    }
}

const fn restart_options() -> headwork::ops::restart::RestartOptions {
    let mut options =
        headwork::ops::restart::RestartOptions::new(Duration::from_millis(300), Duration::ZERO);
    options.settle = Duration::from_millis(200);
    options.poll = Duration::from_millis(20);
    options
}

#[test]
fn restart_parks_ends_the_daemons_names_holders_starts_the_tick_and_resumes() {
    let mut w = world();
    let (sand, _, _) = w.working("sand");
    let folder = w.dir.path().join("demo-sand");
    let processes = FakeProcesses {
        seen: vec![
            process(9001, "headwork.exe", &["headwork", "tick"], None),
            process(9002, "headwork.exe", &["headwork", "tick", "--loop"], None),
            process(9003, "bash.exe", &["bash"], Some(&folder.join("crates"))),
            process(9004, "headwork.exe", &["headwork", "mcp"], None),
        ],
        stubborn: vec![9002],
        killed: std::cell::RefCell::new(Vec::new()),
    };
    let scheduler = FakeScheduler {
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let git = headwork_adapters::git::FakeGit::new();
    let env = env!(w);
    let tools = headwork::ops::restart::Tools {
        git: &git,
        scheduler: &scheduler,
        processes: &processes,
    };
    let report =
        headwork::ops::restart::restart(&mut w.store, &env, tools, &restart_options()).unwrap();

    assert!(report.park.safe_to_restart, "{report:?}");
    assert_eq!(*processes.killed.borrow(), vec![9001, 9002], "{report:?}");
    let stopped: Vec<(u32, bool)> = report
        .stopped
        .iter()
        .map(|s| (s.daemon.pid, s.gone))
        .collect();
    assert_eq!(stopped, vec![(9001, true), (9002, false)], "{report:?}");
    assert!(report.stopped[1].error.is_some(), "the failed kill is kept");
    assert!(
        report.problems.iter().any(|p| p.contains("tick 9002")),
        "{report:?}"
    );
    let holders: Vec<u32> = report.holders.iter().map(|h| h.pid).collect();
    assert_eq!(holders, vec![9003], "{report:?}");
    assert!(report.resume.is_some(), "resumed despite the problem");
    assert!(!report.succeeded(), "a daemon is still running");
    assert_ne!(w.state(&sand), TaskState::Parked, "brought back");
    if cfg!(windows) {
        let calls = scheduler.calls.borrow().clone();
        let verbs: Vec<&str> = calls.iter().map(|c| c.split(' ').next().unwrap()).collect();
        assert_eq!(verbs, vec!["/End", "/Query", "/Run"], "{calls:?}");
        assert!(
            report.tick_started && report.scheduler_run_ended,
            "{report:?}"
        );
    }
}

#[test]
fn restart_stops_before_ending_anything_when_the_park_is_not_safe() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let publish_pid = w.sleeper();
    let env = env!(w);
    register(
        &mut w.store,
        &env,
        &sand,
        &session,
        &job("publish", ParkPolicy::Finish, publish_pid, None),
    )
    .unwrap();
    let processes = FakeProcesses {
        seen: vec![process(9001, "headwork.exe", &["headwork", "tick"], None)],
        stubborn: Vec::new(),
        killed: std::cell::RefCell::new(Vec::new()),
    };
    let scheduler = FakeScheduler {
        calls: std::cell::RefCell::new(Vec::new()),
    };
    let git = headwork_adapters::git::FakeGit::new();
    let tools = headwork::ops::restart::Tools {
        git: &git,
        scheduler: &scheduler,
        processes: &processes,
    };
    let report =
        headwork::ops::restart::restart(&mut w.store, &env, tools, &restart_options()).unwrap();

    assert!(!report.park.safe_to_restart, "{report:?}");
    assert!(report.resume.is_none() && !report.succeeded(), "{report:?}");
    assert!(processes.killed.borrow().is_empty(), "nothing ended");
    assert!(scheduler.calls.borrow().is_empty(), "scheduler untouched");
    assert_eq!(
        w.store.machine_mode().unwrap(),
        MachineMode::Parked,
        "left parked for `headwork resume`"
    );
}

#[test]
fn the_detached_restart_has_no_surface_variables_and_runs_here() {
    let w = world();
    let env = env!(w);
    let command = headwork::ops::restart::detached_command(&env, &restart_options());
    let args: Vec<String> = command
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(&args[..2], ["restart", "--here"], "{args:?}");
    assert!(args.contains(&"--home".to_owned()), "{args:?}");
    for var in headwork::ops::resume::SURFACE_VARS {
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == var && value.is_none()),
            "{var} is removed"
        );
    }
}

#[test]
fn a_restart_detaches_from_a_pane_but_runs_inline_elsewhere() {
    assert!(headwork::ops::restart::would_end_itself(true), "in a pane");
    assert!(!headwork::ops::restart::would_end_itself(false), "no pane");
}

#[test]
fn a_detached_restart_appends_to_the_log_and_records_the_event() {
    let w = world();
    let exe = std::env::current_exe().unwrap();
    let log = w.home.root().join("restart.log");
    std::fs::write(&log, "earlier run\n").unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: &exe,
        actor: Actor::User,
    };
    let pid = headwork::ops::restart::start_detached(&w.store, &env, &restart_options()).unwrap();
    assert!(pid > 0);
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .starts_with("earlier run"),
        "the log is appended to"
    );
    assert_eq!(w.events_of("detached"), 1, "the detached event");
}

fn notices(w: &World, prefix: &str) -> Vec<String> {
    w.host
        .calls()
        .into_iter()
        .filter_map(|call| call.strip_prefix("notify ").map(str::to_owned))
        .filter(|text| text.starts_with(prefix))
        .collect()
}

#[test]
fn a_park_and_resume_notify_and_leave_the_summary() {
    let mut w = world();
    let (sand, session, _pid) = w.working("sand");
    w.store
        .add_recap(
            &NewRecap {
                task_id: Some(sand.id),
                session_id: Some(&session),
                kind: RecapKind::Session,
                body: "Next: compare the clips.",
            },
            Actor::Worker,
        )
        .unwrap();
    let env = env!(w);
    let parked = park(&mut w.store, &env, quick(5_000)).unwrap();
    assert!(parked.safe_to_restart, "{parked:?}");
    assert_eq!(w.store.machine_mode().unwrap(), MachineMode::Parked);
    let parked_notices = notices(&w, "headwork park");
    assert_eq!(parked_notices.len(), 1, "{parked_notices:?}");
    assert!(
        parked_notices[0].contains(&format!("park {}", parked.park))
            && parked_notices[0].contains("safe to restart"),
        "{parked_notices:?}"
    );
    assert!(
        notices(&w, "headwork resumed").is_empty(),
        "no resume notice yet"
    );

    let resumed = resume_report(&mut w, &[&session]);
    assert_eq!(resumed.park, Some(parked.park));
    assert!(
        resumed
            .tasks
            .iter()
            .any(|task| matches!(task.outcome, TaskOutcome::Fresh { .. })),
        "the worker comes back: {resumed:?}"
    );
    let summary = w.home.recaps_dir().join(format!("park-{}.md", parked.park));
    assert_eq!(
        resumed.summary,
        summary.display().to_string().replace('\\', "/"),
        "the summary sits in recaps"
    );
    assert!(summary.is_file(), "{}", summary.display());
    let written = std::fs::read_to_string(&summary).unwrap();
    let resumed_notices = notices(&w, "headwork resumed");
    assert_eq!(resumed_notices.len(), 1, "{resumed_notices:?}");
    assert!(
        resumed_notices[0].contains("1 session(s)")
            && resumed_notices[0].contains(&format!("park-{}.md", parked.park)),
        "{resumed_notices:?}"
    );
    assert_eq!(w.store.machine_mode().unwrap(), MachineMode::Normal);

    assert!(
        written.contains("sand"),
        "the summary names the resumed task: {written}"
    );
}

#[test]
fn a_second_park_while_another_process_holds_the_park_lock_is_refused_and_leaves_the_machine_alone()
{
    let mut w = world();
    let record = w.store.begin_park(60, Actor::User).unwrap();
    let lock = headwork::ops::park_lock::acquire(w.home.root(), Duration::ZERO)
        .unwrap()
        .unwrap();
    let env = env!(w);
    let error = park(&mut w.store, &env, quick(400)).unwrap_err();
    assert!(
        error
            .downcast_ref::<headwork::ops::refusal::Refusal>()
            .is_some(),
        "a typed refusal: {error:#}"
    );
    assert!(
        format!("{error:#}").contains("a park is already running"),
        "{error:#}"
    );
    assert_eq!(
        w.store.machine_mode().unwrap(),
        MachineMode::Parking,
        "the running park's record is untouched"
    );
    assert!(
        w.store
            .park(record.id)
            .unwrap()
            .unwrap()
            .finished_at
            .is_none(),
        "the park was not finished by the refused run"
    );
    drop(lock);
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(400)).unwrap();
    assert_eq!(report.park, record.id, "a free lock carries the park on");
    assert!(
        !headwork::ops::park_lock::held(w.home.root()).unwrap(),
        "the park released the lock when it returned"
    );
}

#[test]
fn a_parked_notice_the_host_refuses_is_logged_and_the_park_still_finishes() {
    let mut w = world();
    w.host.fail_notify();
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(200)).unwrap();
    assert!(report.safe_to_restart, "{report:?}");
    assert_eq!(w.store.machine_mode().unwrap(), MachineMode::Parked);
    let failed = w
        .store
        .events(EventFilter {
            task: None,
            limit: 1000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "park-notify-failed")
        .count();
    assert_eq!(failed, 1, "the refused notice is an event");
}

#[test]
fn park_leaves_the_console_running_and_its_pane_untouched() {
    let mut w = world();
    let pid = w.sleeper();
    w.store
        .record_session(
            &headwork_store::NewSession {
                id: "console-1".to_owned(),
                task_id: None,
                role: headwork_core::Role::Console,
                rc_name: "console".to_owned(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    w.store
        .set_session_place(
            "console-1",
            &headwork_store::Place {
                workspace: "ws-console",
                surface: "surf-console",
                pane: None,
                kind: None,
            },
            Actor::User,
        )
        .unwrap();
    w.store
        .session_launched("console-1", pid, pid, "job")
        .unwrap();
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(400)).unwrap();
    assert!(report.safe_to_restart, "{report:?}");
    assert!(
        w.host
            .calls()
            .iter()
            .all(|call| !call.contains("surf-console") && !call.contains("ws-console")),
        "{:?}",
        w.host.calls()
    );
    assert!(is_alive(pid).unwrap(), "the console's launcher still runs");
    let row = w.store.live_console_sessions().unwrap().remove(0);
    assert_eq!(row.id, "console-1", "the row stays live");
    assert!(report.sessions.is_empty(), "{report:?}");
}

#[test]
fn a_resume_under_a_dispatch_pause_restores_parked_tasks_and_leaves_interrupted_ones_and_the_queue()
{
    let mut w = world();
    let (sand, sand_session, _pid) = w.working("sand");
    let (mist, mist_session, mist_pid) = w.working("mist");
    w.store
        .transition(
            mist.id,
            &Trigger::ProcessLost {
                machine: MachineMode::Normal,
            },
            Actor::Tick,
        )
        .unwrap();
    assert!(headwork_adapters::proc::kill_tree(mist_pid).unwrap());
    common::wait_gone(mist_pid);
    w.store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    let env = env!(w);
    park(&mut w.store, &env, quick(400)).unwrap();
    assert_eq!(w.state(&sand), TaskState::Parked);
    assert_eq!(w.state(&mist), TaskState::Interrupted);
    let claude_dir = claude_dir_with(&w, &[&sand_session, &mist_session]);
    std::fs::write(w.home.claude_json(), "{}").unwrap();
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let env = env!(w);
    let report = resume(&mut w.store, &env, &opts).unwrap();
    let outcome = |name: &str| {
        &report
            .tasks
            .iter()
            .find(|task| task.name == name)
            .unwrap()
            .outcome
    };
    assert!(
        matches!(outcome("demo-sand"), TaskOutcome::Fresh { .. }),
        "{report:?}"
    );
    assert!(
        matches!(outcome("demo-mist"), TaskOutcome::Skipped { reason } if reason.contains("dispatch is paused")),
        "{report:?}"
    );
    assert_eq!(w.state(&mist), TaskState::Interrupted, "stays stopped");
    assert_eq!(report.queue_started, 0);
    assert!(
        report
            .left_by_pause
            .as_deref()
            .is_some_and(|left| left.contains("dispatch is paused")),
        "{report:?}"
    );
    assert!(matches!(
        w.store.dispatch().unwrap(),
        headwork_store::Dispatch::Paused { .. }
    ));
}

#[test]
fn a_resume_by_hand_under_a_pause_brings_an_interrupted_task_back_only_with_the_override() {
    let mut w = world();
    let (sand, session, pid) = w.working("sand");
    w.store
        .transition(
            sand.id,
            &Trigger::ProcessLost {
                machine: MachineMode::Normal,
            },
            Actor::Tick,
        )
        .unwrap();
    assert!(headwork_adapters::proc::kill_tree(pid).unwrap());
    common::wait_gone(pid);
    w.store.pause_dispatch(None, Actor::User).unwrap();
    let claude_dir = claude_dir_with(&w, &[&session]);
    let by_hand = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let env = env!(w);
    let refused = resume(&mut w.store, &env, &by_hand).unwrap();
    assert!(
        matches!(&refused.tasks[0].outcome, TaskOutcome::Skipped { reason } if reason.contains("--despite-pause")),
        "{refused:?}"
    );
    assert_eq!(w.state(&sand), TaskState::Interrupted);
    w.store.allow_despite_pause();
    let env = env!(w);
    let allowed = resume(&mut w.store, &env, &by_hand).unwrap();
    assert!(
        matches!(allowed.tasks[0].outcome, TaskOutcome::Fresh { .. }),
        "{allowed:?}"
    );
    assert!(matches!(
        w.store.dispatch().unwrap(),
        headwork_store::Dispatch::Paused { .. }
    ));
}

#[test]
fn the_mechanical_recap_carries_the_answers_the_user_gave_so_a_fresh_session_does_not_ask_again() {
    let mut w = world();
    let task = plain_task(&mut w, "sand");
    let ask = w
        .store
        .open_ask(
            &NewAsk {
                task_id: Some(task.id),
                session_id: None,
                kind: AskKind::Question,
                question: "Close the task or keep it open?".to_owned(),
                options: vec![
                    "Keep open, resume in 4 h (Recommended)".to_owned(),
                    "Close".to_owned(),
                ],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    w.store
        .open_ask(
            &NewAsk {
                task_id: Some(task.id),
                session_id: None,
                kind: AskKind::Question,
                question: "Which seed?".to_owned(),
                options: vec!["1".to_owned(), "2".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    w.store
        .answer_ask(ask, "Keep open, resume in 4 h (Recommended)", Actor::User)
        .unwrap();
    let env = env!(w);
    let text = mechanical(&w.store, &env, &w.store.task(task.id).unwrap(), "crash").unwrap();
    assert!(
        text.contains(
            "- the user already decided, do not ask again: Close the task or keep it open? -> Keep open, resume in 4 h (Recommended)"
        ),
        "{text}"
    );
    assert!(!text.contains("do not ask again: Which seed?"), "{text}");
    assert!(
        text.contains("open question to the user: Which seed?"),
        "{text}"
    );
}

fn respawned_keep(planned: bool) -> bool {
    let mut w = world();
    let item = backlog_item(&mut w, "Sand the floor", Some("Goal: sand the floor."));
    if planned {
        let keep = headwork_store::BacklogEdit {
            plan: headwork_store::ItemPlan {
                keep: Some(true),
                ..headwork_store::ItemPlan::default()
            },
            ..headwork_store::BacklogEdit::default()
        };
        w.store
            .edit_backlog_item_for(item, &keep, Actor::User, None)
            .unwrap();
    }
    let (sand, session, _) = w.working("sand");
    if !planned {
        w.store
            .set_task_close(
                sand.id,
                headwork_core::CloseMode::Confirm,
                headwork_core::DecidedBy::User,
                Actor::User,
            )
            .unwrap();
        w.store
            .set_task_keep(sand.id, "tab", Actor::User, 0)
            .unwrap();
    }
    link_item(&mut w, item, &sand);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    std::fs::remove_dir_all(w.dir.path().join("demo-sand")).unwrap();
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    let new = w.store.backlog_item(item).unwrap().task.unwrap();
    w.store.task(headwork_store::TaskId(new.id)).unwrap().keep
}

#[test]
fn a_respawn_of_an_item_planned_with_keep_is_a_standing_session() {
    assert!(respawned_keep(true));
}

#[test]
fn a_respawn_keeps_the_keep_set_on_the_live_task() {
    assert!(respawned_keep(false));
}

#[test]
fn a_lost_epic_child_keeps_the_keep_set_on_its_live_task() {
    let mut w = world();
    let epic = epic_in_progress(&mut w, "Fence epic");
    let child = epic_child(&mut w, epic, "Kid board");
    let (task, session, _) = w.working("kid");
    w.store
        .set_task_close(
            task.id,
            headwork_core::CloseMode::Confirm,
            headwork_core::DecidedBy::User,
            Actor::User,
        )
        .unwrap();
    w.store
        .set_task_keep(task.id, "tab", Actor::User, 0)
        .unwrap();
    link_item(&mut w, child, &task);
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    lose_worktree(&w, "kid");
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(report.backlog.respawned.len(), 1, "{:?}", report.backlog);
    let new = w.store.backlog_item(child).unwrap().task.unwrap();
    assert!(w.store.task(headwork_store::TaskId(new.id)).unwrap().keep);
}

fn stop_job(w: &mut World, id: i64, cause: ParkCause) {
    let row = w.store.job(id).unwrap().unwrap();
    stop(
        &mut w.store,
        &row,
        cause,
        "stopped by its session",
        Actor::Worker,
    )
    .unwrap();
}

fn rerun_job(w: &mut World, task: &Task, session: &str, label: &str) -> i64 {
    let pid = w.sleeper();
    let env = env!(w);
    register(
        &mut w.store,
        &env,
        task,
        session,
        &job(label, ParkPolicy::Rerun, pid, None),
    )
    .unwrap()
    .id
}

fn park_and_resume(w: &mut World, session: &str) -> headwork::ops::resume::ResumeReport {
    let env = env!(w);
    park(&mut w.store, &env, quick(400)).unwrap();
    std::fs::write(w.home.claude_json(), "{}").unwrap();
    resume_report(w, &[session])
}

#[test]
fn a_resume_leaves_a_job_stopped_on_purpose_and_starts_one_a_park_or_a_loss_parked() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let held = rerun_job(&mut w, &sand, &session, "held");
    let parked = rerun_job(&mut w, &sand, &session, "parked");
    let lost = rerun_job(&mut w, &sand, &session, "lost");
    let mut lost_process = w.children.pop().unwrap();
    lost_process.kill().unwrap();
    lost_process.wait().unwrap();
    stop_job(&mut w, held, ParkCause::Stopped);
    w.store
        .set_job_state(
            lost,
            JobMove::Parked(ParkCause::Lost),
            Some("lost: the host was lost"),
            Actor::Tick,
        )
        .unwrap();
    let env = env!(w);
    let text = mechanical(&w.store, &env, &w.store.task(sand.id).unwrap(), "testing").unwrap();
    assert!(
        text.contains(&format!(
            "- job `held` (rerun, id {held}, stopped on purpose, waiting for a start by hand)"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "do not start it without the user's go, then use `job_start` with `id` {held}"
        )),
        "{text}"
    );
    let report = park_and_resume(&mut w, &session);
    let started: Vec<&str> = report.jobs.iter().map(|job| job.label.as_str()).collect();
    assert_eq!(started, ["parked", "lost"], "{report:?}");
    let stopped: Vec<(i64, &str)> = report
        .stopped
        .iter()
        .map(|job| (job.id, job.label.as_str()))
        .collect();
    assert_eq!(stopped, [(held, "held")], "{report:?}");
    let row = w.store.job(held).unwrap().unwrap();
    assert_eq!(
        (row.state, row.park_cause),
        (JobState::Parked, Some(ParkCause::Stopped))
    );
    for id in [parked, lost] {
        let row = w.store.job(id).unwrap().unwrap();
        assert_eq!((row.state, row.park_cause), (JobState::Running, None));
    }
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(
        summary.contains(&format!(
            "- held (job {held}): stopped on purpose, waiting for a start by hand"
        )),
        "{summary}"
    );
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["stopped"][0]["id"], held, "{json}");
}

#[test]
fn a_resume_with_only_a_stopped_job_still_lists_it() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let held = rerun_job(&mut w, &sand, &session, "held");
    stop_job(&mut w, held, ParkCause::Stopped);
    let report = park_and_resume(&mut w, &session);
    assert!(report.jobs.is_empty(), "{report:?}");
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(
        summary.contains("none were restarted")
            && summary.contains(&format!("(job {held}): stopped")),
        "{summary}"
    );
}

#[test]
fn a_stopped_job_started_by_id_keeps_its_row_and_is_restarted_by_a_later_resume() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let held = rerun_job(&mut w, &sand, &session, "held");
    stop_job(&mut w, held, ParkCause::Stopped);
    let before = w.store.job(held).unwrap().unwrap();
    let env = env!(w);
    let row = headwork::ops::jobs::start_parked(&mut w.store, &env, held).unwrap();
    assert_eq!(
        (row.id, row.state, row.park_cause),
        (held, JobState::Running, None)
    );
    assert_eq!((row.argv, row.log_path), (before.argv, before.log_path));
    let again = headwork::ops::jobs::start_parked(&mut w.store, &env, held).unwrap_err();
    assert!(again.to_string().contains("is running"), "{again:#}");
    w.store
        .set_job_state(held, JobMove::Running, None, Actor::User)
        .unwrap();
    w.store
        .set_job_state(
            held,
            JobMove::Parked(ParkCause::Park),
            Some("park"),
            Actor::User,
        )
        .unwrap();
    let report = park_and_resume(&mut w, &session);
    assert!(report.stopped.is_empty(), "{report:?}");
    assert_eq!(report.jobs.len(), 1, "{report:?}");
    assert_eq!(w.store.job(held).unwrap().unwrap().state, JobState::Running);
}

#[test]
fn a_start_by_id_that_fails_leaves_the_job_parked_with_its_cause() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let env = env!(w);
    let id = register(
        &mut w.store,
        &env,
        &sand,
        &session,
        &Registration {
            argv: vec!["no-such-program-headwork".to_owned()],
            pid: None,
            ..job("broken", ParkPolicy::Rerun, 1, None)
        },
    )
    .unwrap()
    .id;
    w.store
        .set_job_state(
            id,
            JobMove::Parked(ParkCause::Stopped),
            Some("stopped by its session"),
            Actor::Worker,
        )
        .unwrap();
    headwork::ops::jobs::start_parked(&mut w.store, &env, id).unwrap_err();
    let row = w.store.job(id).unwrap().unwrap();
    assert_eq!(
        (row.state, row.park_cause),
        (JobState::Parked, Some(ParkCause::Stopped))
    );
}

#[test]
fn a_job_headwork_parked_then_stopped_by_its_session_is_left_by_a_resume() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let id = rerun_job(&mut w, &sand, &session, "train");
    stop_job(&mut w, id, ParkCause::Park);
    stop_job(&mut w, id, ParkCause::Stopped);
    let report = park_and_resume(&mut w, &session);
    assert!(report.jobs.is_empty(), "{report:?}");
    assert_eq!(report.stopped.len(), 1, "{report:?}");
    assert_eq!(w.store.job(id).unwrap().unwrap().state, JobState::Parked);
}

fn queued_task(w: &mut World, slug: &str) -> Task {
    let new = NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "task".to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: w.brief.display().to_string(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    w.store.create_task(&w.config, &new, Actor::User).unwrap()
}

#[test]
fn a_queued_task_whose_session_may_not_be_opened_stays_queued() {
    let mut w = world();
    let task = queued_task(&mut w, "sand");
    w.host.refuse_opening("demo");
    let env = env!(w);
    let pumped = pump(&mut w.store, &env).unwrap();
    assert!(
        matches!(&pumped[0].outcome, Outcome::Waiting { reason } if reason.contains("administrator")),
        "{pumped:?}"
    );
    assert_eq!(w.state(&task), TaskState::Queued);
}

#[test]
fn a_resume_whose_session_may_not_be_opened_leaves_the_task_as_it_is() {
    for parked in [true, false] {
        let mut w = world();
        let (task, session, pid) = w.working("sand");
        if parked {
            let env = env!(w);
            park(&mut w.store, &env, quick(200)).unwrap();
        } else {
            w.crash(&task, pid);
        }
        let before = w.state(&task);
        w.host
            .close_workspace(&WorkspaceId(workspace_of(&w, &task)))
            .unwrap();
        w.host.refuse_opening("demo");
        let claude_dir = claude_dir_with(&w, &[&session]);
        let env = env!(w);
        let report = resume(
            &mut w.store,
            &env,
            &ResumeOptions {
                logon: false,
                wait_for_host: Duration::ZERO,
                claude_dir,
            },
        )
        .unwrap();
        assert!(
            matches!(&report.tasks[0].outcome, TaskOutcome::Skipped { reason } if reason.contains("administrator")),
            "{report:?}"
        );
        assert_eq!(w.state(&task), before, "parked: {parked}");
    }
}

#[test]
fn a_resume_into_its_open_recorded_workspace_asks_for_no_new_session() {
    let mut w = world();
    let (task, session, pid) = w.working("sand");
    w.crash(&task, pid);
    let workspace = workspace_of(&w, &task);
    w.host.refuse_opening("demo");
    let report = resume_report(&mut w, &[&session]);
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Fresh { .. }),
        "{report:?}"
    );
    assert_eq!(workspace_of(&w, &task), workspace);
}

fn hide_workspace(w: &World, workspace: String) {
    w.host.hide(
        &WorkspaceId(workspace.clone()),
        headwork_adapters::host::UnreachableSession {
            listed: "0123456789ab".to_owned(),
            cached_name: Some(workspace),
            shares_name: false,
            command: "zellij delete-session --force 0123456789ab".to_owned(),
        },
    );
}

#[test]
fn a_resume_of_a_task_whose_recorded_workspace_is_hidden_leaves_it_parked() {
    let mut w = world();
    let (task, session, _) = w.working("sand");
    let env = env!(w);
    park(&mut w.store, &env, quick(200)).unwrap();
    hide_workspace(&w, workspace_of(&w, &task));
    let sessions = w.store.sessions_of_task(task.id).unwrap();
    let claude_dir = claude_dir_with(&w, &[&session]);
    let env = env!(w);
    let report = resume(
        &mut w.store,
        &env,
        &ResumeOptions {
            logon: false,
            wait_for_host: Duration::ZERO,
            claude_dir,
        },
    )
    .unwrap();
    assert!(
        matches!(&report.tasks[0].outcome, TaskOutcome::Skipped { reason } if reason.contains("administrator")),
        "{report:?}"
    );
    assert_eq!(w.state(&task), TaskState::Parked);
    assert_eq!(
        format!("{:?}", w.store.sessions_of_task(task.id).unwrap()),
        format!("{sessions:?}"),
        "no session is ended or recorded"
    );
}

#[test]
fn a_queued_task_whose_recorded_workspace_is_hidden_stays_queued() {
    let mut w = world();
    let task = queued_task(&mut w, "sand");
    w.store
        .record_session(
            &headwork_store::NewSession {
                id: "earlier".to_owned(),
                task_id: Some(task.id),
                role: headwork_core::Role::Worker,
                rc_name: task.name.to_string(),
                host: "zellij".to_owned(),
                host_workspace: Some("ws-earlier".to_owned()),
                host_surface: None,
            },
            Actor::User,
        )
        .unwrap();
    hide_workspace(&w, "ws-earlier".to_owned());
    let env = env!(w);
    let pumped = pump(&mut w.store, &env).unwrap();
    assert!(
        matches!(&pumped[0].outcome, Outcome::Waiting { reason } if reason.contains("administrator")),
        "{pumped:?}"
    );
    assert_eq!(w.state(&task), TaskState::Queued);
    assert_eq!(w.store.sessions_of_task(task.id).unwrap().len(), 1);
}

#[test]
fn park_goes_on_when_the_pane_of_one_session_is_hidden() {
    let mut w = world_with("\n[layout]\nmode = \"workspaces\"\n");
    let (sand, _, _) = w.working("sand");
    let (mist, _, _) = w.working("mist");
    let workspace = workspace_of(&w, &sand);
    assert_ne!(workspace, workspace_of(&w, &mist), "one hidden, one not");
    w.host.hide(
        &WorkspaceId(workspace.clone()),
        headwork_adapters::host::UnreachableSession {
            listed: "0123456789ab".to_owned(),
            cached_name: Some(workspace),
            shares_name: false,
            command: "zellij delete-session --force 0123456789ab".to_owned(),
        },
    );
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(200)).unwrap();
    let problem = |task: &Task| {
        report
            .sessions
            .iter()
            .find(|session| session.name == task.name.to_string())
            .unwrap()
            .problem
            .clone()
    };
    assert!(
        problem(&sand).is_some_and(|problem| problem.contains("administrator console")),
        "{report:?}"
    );
    assert_eq!(problem(&mist), None, "{report:?}");
    assert_eq!(w.state(&sand), TaskState::Parked);
    assert_eq!(w.state(&mist), TaskState::Parked);
}

#[test]
fn a_restored_pane_in_a_session_that_stops_reading_mid_ladder_counts_as_still_shown() {
    let mut w = world();
    let (session, surface) = w.unmanaged_session();
    let (workspace, _) = w
        .host
        .ensure_workspace("Workspace 1", Path::new("."))
        .unwrap();
    w.host.fail_listing_once_typed(&workspace, "timed out");
    resume_restored(&mut w, &session);
    let closed = restored_pane_closed(&w);
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert_eq!(closed[0]["exited"], false, "{closed:?}");
    assert_eq!(closed[0]["surface"], surface, "{closed:?}");
}

#[test]
fn a_resume_with_an_unread_session_records_that_its_panes_went_unchecked() {
    let mut w = world();
    let (session, _) = w.unmanaged_session();
    let (other, _) = w
        .host
        .ensure_workspace("elsewhere", Path::new("."))
        .unwrap();
    w.host.fail_listing(&other, "timed out");
    resume_restored(&mut w, &session);
    let unchecked: Vec<serde_json::Value> = w
        .store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "restored-panes-unchecked")
        .map(|event| event.data)
        .collect();
    assert_eq!(unchecked.len(), 1, "{unchecked:?}");
    assert_eq!(unchecked[0]["sessions"][0]["session"], other.as_str());
    assert_eq!(unchecked[0]["sessions"][0]["reason"], "timed out");
}

fn launch_argv_of(w: &World, task: &Task, session: &str) -> String {
    let wanted = format!("launch --task {} --session {session} ", task.id);
    let mut found: Vec<String> = panes_of(w)
        .into_iter()
        .filter(|command| command.contains(&wanted))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "one launcher pane for {}: {found:?}",
        task.name
    );
    found.remove(0)
}

fn assert_launch_refused(w: &World, task: &Task, opened_for: &str, newest: &str) {
    let state = w.state(task);
    let error =
        headwork::ops::launch::launch(&w.home, task.id, opened_for, StartMode::New).unwrap_err();
    assert!(format!("{error:#}").contains("was given up"), "{error:#}");
    let events = w
        .store
        .events(EventFilter {
            task: Some(task.id),
            limit: 100,
        })
        .unwrap();
    let refused: Vec<_> = events
        .iter()
        .filter(|event| event.kind == "late-launch-refused")
        .collect();
    assert_eq!(refused.len(), 1, "{events:?}");
    assert_eq!(refused[0].data["newest_session"], newest, "{events:?}");
    assert!(
        events
            .iter()
            .all(|event| event.kind != "build" && event.kind != "launch-error"),
        "nothing was started: {events:?}"
    );
    let row = w.store.session_of(task.id).unwrap().unwrap();
    assert_eq!((row.launcher_pid, row.claude_pid), (None, None), "{row:?}");
    assert_eq!(w.state(task), state, "the refusal moves nothing");
}

fn spawned(w: &mut World, slug: &str) -> (Task, String) {
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: "task".to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main: false,
            keep: false,
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief: &w.brief,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    let env = env!(w);
    let task = spawn_shaped(&mut w.store, &env, &request, TaskShape::Lead)
        .unwrap()
        .0;
    let session = w.store.session_of(task.id).unwrap().unwrap().id;
    (task, session)
}

#[test]
fn a_launcher_of_a_superseded_session_is_refused_and_starts_nothing() {
    let mut w = world();
    let (task, first) = spawned(&mut w, "late");
    w.store
        .record_session(
            &headwork_store::NewSession {
                id: "the-second-start".to_owned(),
                task_id: Some(task.id),
                role: headwork_core::Role::Worker,
                rc_name: task.name.to_string(),
                host: "zellij".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Tick,
        )
        .unwrap();
    assert_launch_refused(&w, &task, &first, "the-second-start");
}

#[test]
fn a_launcher_of_a_failed_task_is_refused_and_starts_nothing() {
    let mut w = world();
    let (task, session) = spawned(&mut w, "given-up");
    w.store
        .transition(task.id, &Trigger::SpawnTimedOut, Actor::Tick)
        .unwrap();
    assert_eq!(w.state(&task), TaskState::Failed);
    assert_launch_refused(&w, &task, &session, &session);
}

#[test]
fn a_queue_start_without_a_recap_passes_no_fresh_and_a_resume_names_the_newest_session_fresh() {
    let mut w = world();
    let (task, first, _) = w.working("argv");
    let start = launch_argv_of(&w, &task, &first);
    assert!(
        start.contains(&format!(
            "launch --task {} --session {first} --home ",
            task.id
        )),
        "{start}"
    );
    assert!(!start.contains("--fresh"), "{start}");
    park_and_resume(&mut w, &first);
    let newest = w.store.session_of(task.id).unwrap().unwrap().id;
    assert_ne!(newest, first, "a resume opens a new session");
    let resumed = launch_argv_of(&w, &task, &newest);
    assert!(
        resumed.contains(&format!(
            "launch --task {} --session {newest} --fresh --home ",
            task.id
        )),
        "{resumed}"
    );
}

/// A script that runs itself again and leaves a grandchild no parent link reaches, writing a heartbeat.
#[cfg(windows)]
const SCRIPT: &str = r#"#!/usr/bin/env bash
if [ -z "${COPIED:-}" ]; then
    COPIED=1 exec bash "$0" "$1"
fi
( bash -c 'for i in $(seq 600); do echo beat >> "$0"; sleep 0.2; done' "$1" & )
sleep 120
"#;

#[cfg(windows)]
const HEADWORK: &str = std::env!("CARGO_BIN_EXE_headwork");

#[cfg(windows)]
macro_rules! built {
    ($w:expr) => {
        Env {
            exe: Path::new(HEADWORK),
            ..env!($w)
        }
    };
}

#[cfg(windows)]
fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A job that runs `script`, saved in the test folder, through `line`, with the heartbeat file as its argument.
#[cfg(windows)]
fn script_job(w: &World, script: &str, line: &str) -> anyhow::Result<Registration> {
    let path = w.dir.path().join("worker.sh");
    std::fs::write(&path, script)?;
    let line = format!(
        "{line} '{}' '{}'",
        slashed(&path),
        slashed(&w.dir.path().join("beats.txt")),
    );
    Ok(Registration {
        label: "dummy".to_owned(),
        argv: vec!["bash".to_owned(), "-c".to_owned(), line],
        cwd: Some(slashed(w.dir.path())),
        pid: None,
        park_policy: Some(ParkPolicy::Rerun),
        checkpoint_path: None,
        restart: Some(true),
        gate: None,
    })
}

/// The dummy job: the script run through `headwork gate run`, started by the built program.
#[cfg(windows)]
fn start_dummy(w: &mut World, task: &Task, session: &str) -> anyhow::Result<JobRow> {
    let line = format!(
        "HEADWORK_HOME='{}' HEADWORK_GATE_OFF=1 '{}' gate run cpu -- bash",
        slashed(w.home.root()),
        slashed(Path::new(HEADWORK)),
    );
    let registration = script_job(w, SCRIPT, &line)?;
    start(&mut w.store, &built!(w), task, session, &registration)
}

#[cfg(windows)]
fn beat_bytes(w: &World) -> u64 {
    std::fs::metadata(w.dir.path().join("beats.txt")).map_or(0, |meta| meta.len())
}

#[cfg(windows)]
fn beating(w: &World) -> bool {
    let before = beat_bytes(w);
    std::thread::sleep(Duration::from_millis(1500));
    beat_bytes(w) > before
}

#[cfg(windows)]
fn wait_for_beats(w: &World) {
    let before = beat_bytes(w);
    let limit = Instant::now() + Duration::from_secs(60);
    while beat_bytes(w) <= before {
        assert!(Instant::now() < limit, "the job's grandchild never wrote");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[cfg(windows)]
fn park_ends_an_orphaned_grandchild_and_resume_runs_one_copy() {
    let mut w = world();
    let (task, session, _) = w.working("train");
    let job = start_dummy(&mut w, &task, &session).unwrap();
    wait_for_beats(&w);

    let report = park(&mut w.store, &built!(w), quick(500)).unwrap();
    assert!(
        report.jobs.iter().all(|job| !job.left_running),
        "{report:?}"
    );
    assert!(!beating(&w), "the park ended the grandchild");
    assert_eq!(
        w.store.job(job.id).unwrap().unwrap().state,
        JobState::Parked
    );

    let options = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[]),
    };
    resume(&mut w.store, &built!(w), &options).unwrap();
    wait_for_beats(&w);
    assert_eq!(
        w.store.job(job.id).unwrap().unwrap().state,
        JobState::Running
    );

    park(&mut w.store, &built!(w), quick(500)).unwrap();
    assert!(!beating(&w), "nothing is left");
}

#[test]
#[cfg(windows)]
fn no_second_copy_starts_while_the_first_one_lives() {
    let mut w = world();
    let (task, session, _) = w.working("train");
    let job = start_dummy(&mut w, &task, &session).unwrap();
    wait_for_beats(&w);

    let second = start_dummy(&mut w, &task, &session);
    let pid = job.pid.unwrap();
    let identity = headwork_adapters::proc::identify(pid).unwrap();
    headwork_adapters::proc::kill_one(pid, &identity).unwrap();
    assert!(dead(pid), "the job's own process is gone");
    let orphaned = beating(&w);

    let refused = second.unwrap_err().to_string();
    assert!(refused.contains("still run"), "{refused}");
    assert!(
        !orphaned,
        "everything the job started ends with its own process"
    );

    let again = start_dummy(&mut w, &task, &session).unwrap();
    wait_for_beats(&w);
    stop(
        &mut w.store,
        &again,
        ParkCause::Stopped,
        "test",
        Actor::User,
    )
    .unwrap();
    assert!(!beating(&w), "the stop ended the grandchild");
}

/// Leaves, on its first run only, a process named like a Zellij server, which no stop ends.
#[cfg(windows)]
const STUBBORN: &str = r"#!/usr/bin/env bash
if [ ! -f survivor.started ]; then
    touch survivor.started
    HEADWORK_PARK_ROLE=sleeper ./zellij.exe --exact helper_sleeper --ignored --test-threads=1 --skip --server &
fi
sleep 120
";

#[cfg(windows)]
fn start_stubborn(w: &mut World, task: &Task, session: &str) -> JobRow {
    std::fs::copy(
        std::env::current_exe().unwrap(),
        w.dir.path().join("zellij.exe"),
    )
    .unwrap();
    let registration = script_job(w, STUBBORN, "bash").unwrap();
    start(&mut w.store, &built!(w), task, session, &registration).unwrap()
}

/// Ends the process a stop named as still running, as the user would by hand.
#[cfg(windows)]
fn end_survivor(left: &str) {
    let pid = left
        .split("zellij.exe ")
        .nth(1)
        .and_then(|rest| rest.split([',', '.']).next())
        .unwrap();
    let ended = Command::new("taskkill")
        .args(["/F", "/PID", pid.trim()])
        .output()
        .unwrap();
    assert!(ended.status.success(), "{ended:?}");
}

#[cfg(windows)]
fn wait_for_survivor(w: &World) {
    let flag = w.dir.path().join("survivor.started");
    let limit = Instant::now() + Duration::from_secs(60);
    while !flag.exists() {
        assert!(Instant::now() < limit, "the survivor never started");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_secs(1));
}

#[cfg(windows)]
fn settle_within(w: &mut World, job: i64) -> (JobState, Option<ParkCause>) {
    let limit = Instant::now() + Duration::from_secs(30);
    loop {
        headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
        let row = w.store.job(job).unwrap().unwrap();
        if row.state != JobState::Stopping || Instant::now() >= limit {
            return (row.state, row.park_cause);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
#[cfg(windows)]
fn a_park_names_what_would_not_go_and_the_job_starts_again_once_it_is_gone() {
    let mut w = world();
    let (task, session, _) = w.working("train");
    let job = start_stubborn(&mut w, &task, &session);
    wait_for_survivor(&w);

    let report = park(&mut w.store, &built!(w), quick(500)).unwrap();
    assert!(!report.safe_to_restart, "{report:?}");
    let left = report.jobs.iter().find(|job| job.left_running).unwrap();
    assert!(left.outcome.contains("zellij.exe"), "{left:?}");
    assert_eq!(
        w.store.job(job.id).unwrap().unwrap().state,
        JobState::Stopping
    );
    assert!(
        headwork::ops::jobs::has_running_job(&w.store, task.id).unwrap(),
        "the job still counts as running"
    );

    end_survivor(&left.outcome);
    assert_eq!(
        settle_within(&mut w, job.id),
        (JobState::Parked, Some(ParkCause::Lost)),
        "a resume or the tick starts it again"
    );
}

#[test]
#[cfg(windows)]
fn a_job_stop_that_gives_up_holds_the_job_once_it_is_gone() {
    let mut w = world();
    let (task, session, _) = w.working("train");
    let job = start_stubborn(&mut w, &task, &session);
    wait_for_survivor(&w);

    let left = stop(&mut w.store, &job, ParkCause::Stopped, "test", Actor::User)
        .unwrap()
        .unwrap();
    end_survivor(&left);
    assert_eq!(
        settle_within(&mut w, job.id),
        (JobState::Parked, Some(ParkCause::Stopped))
    );
}

#[test]
fn a_resume_leaves_a_job_parked_while_a_copy_of_it_lives() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let first = rerun_job(&mut w, &sand, &session, "copy");
    let second = rerun_job(&mut w, &sand, &session, "copy");
    w.store
        .set_job_state(
            second,
            JobMove::Parked(ParkCause::Lost),
            Some("lost: the host was lost"),
            Actor::Tick,
        )
        .unwrap();
    let started = headwork::ops::jobs::restart_lost(
        &mut w.store,
        Path::new("bash"),
        Path::new("no-headwork"),
        Actor::Tick,
    )
    .unwrap();
    assert!(started[0].1.contains("still run"), "{started:?}");
    let row = w.store.job(second).unwrap().unwrap();
    assert_eq!(
        (row.state, row.park_cause),
        (JobState::Parked, Some(ParkCause::Park)),
        "no longer lost, so the tick says it once; the live one is job {first}"
    );
    assert!(row.note.unwrap().contains("still run"));
}

#[test]
#[cfg(windows)]
fn a_held_job_that_ends_takes_what_it_left_in_the_background() {
    let mut w = world();
    let (task, session, _) = w.working("train");
    let script = r#"#!/usr/bin/env bash
( bash -c 'for i in $(seq 600); do echo beat >> "$0"; sleep 0.2; done' "$1" & )
sleep 3
"#;
    let registration = script_job(&w, script, "bash").unwrap();
    let job = start(&mut w.store, &built!(w), &task, &session, &registration).unwrap();
    wait_for_beats(&w);
    assert!(dead(job.pid.unwrap()), "the holder leaves with its command");
    assert!(!beating(&w), "nothing is left in the background");
}

/// Runs `headwork job start` of the built program over the test's home, so a gated job gets its gate there.
#[cfg(windows)]
fn start_by_command(w: &World, job: i64) -> std::process::Output {
    let main = slashed(&w.dir.path().join("demo"));
    std::fs::write(
        w.home.root().join("config.toml"),
        format!(
            "[machine]\n\n[project.demo]\nmain = \"{main}\"\nworktree_new = \"builtin\"\n\
             worktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n"
        ),
    )
    .unwrap();
    Command::new(HEADWORK)
        .args(["job", "start", &job.to_string()])
        .env(headwork::home::HOME_VAR, w.home.root())
        .env("HEADWORK_GATE_DIR", w.dir.path().join("slots"))
        .env_remove("HEADWORK_GATE_HELD")
        .env_remove("HEADWORK_GATE_OFF")
        .env_remove("CI")
        .output()
        .unwrap()
}

#[test]
#[cfg(windows)]
fn a_gated_job_runs_through_the_gate_inside_its_holder() {
    let mut w = world();
    let (task, session, _) = w.working("train");
    let script = "#!/usr/bin/env bash\necho \"held=$HEADWORK_GATE_HELD\" > \"$1\"\n";
    let mut registration = script_job(&w, script, "bash").unwrap();
    registration.argv = vec![
        "bash".to_owned(),
        slashed(&w.dir.path().join("worker.sh")),
        slashed(&w.dir.path().join("beats.txt")),
    ];
    registration.gate = Some(headwork_core::gate::GateClass::Cpu);
    let job = register(&mut w.store, &built!(w), &task, &session, &registration).unwrap();
    stop(&mut w.store, &job, ParkCause::Stopped, "test", Actor::User).unwrap();
    let started = start_by_command(&w, job.id);
    assert!(started.status.success(), "{started:?}");
    let written = w.dir.path().join("beats.txt");
    let limit = Instant::now() + Duration::from_secs(60);
    while std::fs::read_to_string(&written).map_or(true, |text| !text.ends_with('\n')) {
        assert!(Instant::now() < limit, "the gated job never ran");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        std::fs::read_to_string(&written).unwrap().trim(),
        "held=cpu"
    );
}

#[test]
fn a_job_a_stop_gave_up_on_lives_while_a_process_it_named_does() {
    let mut w = world();
    let (sand, session, _) = w.working("sand");
    let job = rerun_job(&mut w, &sand, &session, "train");
    let mut root = w.children.pop().unwrap();
    root.kill().unwrap();
    root.wait().unwrap();
    let survivor = w.sleeper();
    let image = headwork_adapters::proc::identify(survivor).unwrap().image;
    let note = format!("still running after a park's stop: {image} {survivor}");
    w.store
        .set_job_state(job, JobMove::Stopping, Some(&note), Actor::User)
        .unwrap();

    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    let row = w.store.job(job).unwrap().unwrap();
    assert_eq!(row.state, JobState::Stopping, "the survivor lives");
    assert!(headwork::ops::jobs::has_running_job(&w.store, sand.id).unwrap());
    assert!(
        headwork::ops::jobs::blocker(&w.store, &row)
            .unwrap()
            .is_some(),
        "no second copy"
    );
    let left = stop(&mut w.store, &row, ParkCause::Park, "again", Actor::User).unwrap();
    assert!(left.is_some(), "a stop does not record it over");

    let mut child = w.children.pop().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    let row = w.store.job(job).unwrap().unwrap();
    assert_eq!(
        (row.state, row.park_cause),
        (JobState::Parked, Some(ParkCause::Lost))
    );
}
